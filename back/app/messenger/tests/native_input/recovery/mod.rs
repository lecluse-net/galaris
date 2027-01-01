use super::*;
use crate::app::conversation::deep_text_admission as deep;
use crate::core::settings::Settings;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_internal_admission_recovery() -> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let mut db = pool.begin().await?;
    crate::subscribe_response_events();
    let key = Encryption::from_master_key(settings.encryption_master_key.as_deref(), false)
        .expect("disposable test key");
    let target = super::super::tests::fixture(&mut db).await?;
    let code = format!("recovery-{}", Uuid::new_v4().simple());
    // The test transaction restores the catalogue entry on rollback.
    sqlx::query("UPDATE llm_providers SET catalog_code=NULL WHERE catalog_code='anthropic-api'")
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "WITH provider AS (
            INSERT INTO public.llm_providers(name,base_url,catalog_code,api_key)
            VALUES($1,'https://synthetic.invalid/v1','anthropic-api',$3) RETURNING id
        ), model AS (
            INSERT INTO public.llms(llm_provider_id,code,llm_name,label)
            SELECT id,$1,'synthetic-model','Synthetic Chat' FROM provider RETURNING id
        ), profile AS (
            INSERT INTO public.llm_profiles(code,label,created_at,updated_at,text_low_llm_id,text_standard_llm_id)
            SELECT $1,'Synthetic Chat',now(),now(),id,id FROM model RETURNING id
        ) UPDATE public.agents SET profile_id=profile.id,agent_driver='internal'
          FROM profile WHERE agents.id=$2",
    )
    .bind(&code)
    .bind(target.agent_id)
    .bind(key.encrypt("synthetic-recovery-provider"))
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "UPDATE public.params SET value='[\"internal\"]' WHERE name='MESSENGER_ENABLED_CHANNELS'",
    )
    .execute(&mut *db)
    .await?;
    let input = TextInput {
        client_id: Uuid::new_v4(),
        text: "Synthetic interrupted native message",
        format: None,
        expected_deep: Some(false),
        reply: None,
        language: "fr",
        resource_uris: &[],
        displayed_repository: None,
        project_task_id: None,
        context_hash: None,
        context_service: None,
    };
    let id = insert_with_work(&mut db, &target, &input, None, None, None)
        .await?
        .unwrap();
    // Simulate the former journal commit before the dispatch signal.
    sqlx::query(
        "UPDATE public.messenger_messages SET status='received',created_by=NULL,
                metadata=metadata-'native_topic' WHERE id=$1",
    )
    .bind(id)
    .execute(&mut *db)
    .await?;
    assert!(!recover(&mut db, &pool, id, None).await?);
    let denied: (String, String) =
        sqlx::query_as("SELECT status,last_error FROM public.messenger_messages WHERE id=$1")
            .bind(id)
            .fetch_one(&mut *db)
            .await?;
    assert_eq!(denied, ("failed".into(), "AdmissionDenied".into()));
    sqlx::query(
        "WITH role AS (INSERT INTO public.roles(code) VALUES($1) RETURNING id),
        assignment AS (INSERT INTO public.assignments(user_id,role_id,is_default)
                       SELECT $2,id,true FROM role)
        INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT role.id,p.id FROM role CROSS JOIN public.privileges p WHERE p.code='CHAT_SEND'",
    )
    .bind(code)
    .bind(target.requester)
    .execute(&mut *db)
    .await?;
    for (column, value) in [
        ("recipient_id", json!("agent:0")),
        ("work_requested", json!(true)),
        ("chat_expected_deep", json!(true)),
    ] {
        let mut modified = db.begin().await?;
        sqlx::query("UPDATE public.messenger_messages SET metadata=metadata || $2 WHERE id=$1")
            .bind(id)
            .bind(json!({(column):value}))
            .execute(&mut *modified)
            .await?;
        assert!(!recover(&mut modified, &pool, id, Some(&key)).await?);
        modified.rollback().await?;
    }
    let mut old = db.begin().await?;
    sqlx::query(
        "UPDATE public.messenger_messages SET created_at=now()-interval '2 hours',
            metadata=metadata || '{\"inbound_admission\":{\"disposition\":\"dream_only\"}}'
         WHERE id=$1",
    )
    .bind(id)
    .execute(&mut *old)
    .await?;
    assert!(recover(&mut old, &pool, id, Some(&key)).await?);
    let archived: bool = sqlx::query_scalar(
        "SELECT status='admitted' AND last_error IS NULL AND
        metadata#>>'{inbound_admission,disposition}'='dream_only' AND NOT EXISTS
        (SELECT FROM public.conversation_round_messages WHERE message_id=$1)
        FROM public.messenger_messages WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&mut *old)
    .await?;
    assert!(archived);
    old.rollback().await?;
    sqlx::query(
        "UPDATE public.messenger_messages SET created_at=now()-interval '2 hours' WHERE id=$1",
    )
    .bind(id)
    .execute(&mut *db)
    .await?;
    // Both a leading command and a confirmed Deep composer must enqueue
    // exactly one Deep request, even if the journal receipt is lost.
    for (enabled, text) in [
        (false, " @DeEp\r\nSynthetic deep request"),
        (true, "Synthetic deep request"),
    ] {
        let mut branch = db.begin().await?;
        if enabled {
            sqlx::query(
                "INSERT INTO public.deep_room_modes(room_id,enabled) VALUES($1,true)
                         ON CONFLICT(room_id) DO UPDATE SET enabled=true",
            )
            .bind(target.room_id)
            .execute(&mut *branch)
            .await?;
        }
        sqlx::query(
            "UPDATE public.messenger_messages SET text=$2,
            metadata=metadata || jsonb_build_object('chat_expected_deep',$3::bool) WHERE id=$1",
        )
        .bind(id)
        .bind(text)
        .bind(enabled)
        .execute(&mut *branch)
        .await?;
        // Recovery must remain retryable without a key, without falling
        // back to a normal reply or leaving a partially admitted session.
        assert!(!recover(&mut branch, &pool, id, None).await?);
        let deferred: bool = sqlx::query_scalar(
            "SELECT status='failed' AND last_error='UnsupportedAdmission'
             AND NOT EXISTS (SELECT FROM deep_submissions WHERE message_id=$1)
             AND NOT EXISTS (SELECT FROM conversation_round_messages WHERE message_id=$1)
             FROM messenger_messages WHERE id=$1",
        )
        .bind(id)
        .fetch_one(&mut *branch)
        .await?;
        assert!(deferred);
        assert!(recover(&mut branch, &pool, id, Some(&key)).await?);
        sqlx::query("UPDATE public.messenger_messages SET status='failed' WHERE id=$1")
            .bind(id)
            .execute(&mut *branch)
            .await?;
        assert!(recover(&mut branch, &pool, id, Some(&key)).await?);
        let requests: Vec<(Uuid, Value)> = sqlx::query_as(
            "SELECT i.id,i.request FROM public.deep_submissions d
             JOIN public.deep_sessions s ON s.id=d.session_id
             JOIN public.llm_inferences i ON i.request->>'run_id'=d.id::text
             WHERE d.message_id=$1 AND s.room_id=$2 AND s.requester_user_id=$3 AND s.agent_id=$4
             AND i.request->>'purpose'='conversation.deep' AND s.driver_code='claude_embedded'",
        )
        .bind(id)
        .bind(target.room_id)
        .bind(target.requester)
        .bind(target.agent_id)
        .fetch_all(&mut *branch)
        .await?;
        assert_eq!(requests.len(), 1);
        let (run, input) = requests.into_iter().next().unwrap();
        let request = crate::app::inference::store::hydrate_input(run, input)
            .await
            .unwrap();
        assert_eq!(request["prompt"], "Synthetic deep request");
        assert!(deep::mode_enabled(&mut branch, target.room_id).await?);
        branch.rollback().await?;
    }
    let mut toggle = db.begin().await?;
    sqlx::query("UPDATE public.messenger_messages SET text='@deep' WHERE id=$1")
        .bind(id)
        .execute(&mut *toggle)
        .await?;
    let mut delayed = toggle.begin().await?;
    let newer = insert_with_work(
        &mut delayed,
        &target,
        &TextInput {
            client_id: Uuid::new_v4(),
            text: "@deep",
            expected_deep: Some(true),
            ..input
        },
        None,
        None,
        None,
    )
    .await?
    .unwrap();
    deep::toggle(&mut delayed, &target, newer, false, "fr", None)
        .await
        .unwrap();
    // The later toggle still owns the mode after the visible message is removed.
    sqlx::query("UPDATE public.messenger_messages SET deleted_at=now() WHERE id=$1")
        .bind(newer)
        .execute(&mut *delayed)
        .await?;
    assert!(!recover(&mut delayed, &pool, id, Some(&key)).await?);
    assert!(!deep::mode_enabled(&mut delayed, target.room_id).await?);
    delayed.rollback().await?;
    assert!(recover(&mut toggle, &pool, id, Some(&key)).await?);
    assert!(!recover(&mut toggle, &pool, id, Some(&key)).await?);
    assert!(deep::mode_enabled(&mut toggle, target.room_id).await?);
    let state: String = sqlx::query_scalar(
        "SELECT state FROM public.deep_submissions WHERE message_id=$1 AND session_id IS NULL",
    )
    .bind(id)
    .fetch_one(&mut *toggle)
    .await?;
    assert_eq!(state, "toggle");
    toggle.rollback().await?;
    assert!(recover(&mut db, &pool, id, None).await?);
    assert!(!recover(&mut db, &pool, id, None).await?);
    // A prior admission with only the final journal update missing must not
    // invoke the scheduler a second time.
    sqlx::query("UPDATE public.messenger_messages SET status='received' WHERE id=$1")
        .bind(id)
        .execute(&mut *db)
        .await?;
    assert!(recover(&mut db, &pool, id, None).await?);
    let rounds: Vec<(String, Uuid, Value)> = sqlx::query_as(
        "SELECT r.language,i.id,i.request FROM public.messenger_messages m
         JOIN public.conversation_round_messages l ON l.message_id=m.id AND l.role='input'
         JOIN public.conversation_rounds r ON r.id=l.round_id
         JOIN public.llm_inferences i ON i.request->>'run_id'=r.id::text
         WHERE m.id=$1 AND m.status='admitted' AND m.last_error IS NULL",
    )
    .bind(id)
    .fetch_all(&mut *db)
    .await?;
    assert_eq!(rounds.len(), 1);
    let (language, run, stored) = rounds.into_iter().next().unwrap();
    assert_eq!(language, "fr");
    let request = crate::app::inference::store::hydrate_input(run, stored)
        .await
        .unwrap();
    assert_eq!(request["prompt"], input.text);
    db.rollback().await?;
    Ok(())
}
