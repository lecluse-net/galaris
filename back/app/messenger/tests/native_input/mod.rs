use super::*;
use crate::{
    app::messenger::{
        native_reply::{Reply, ReplySource, publish_reply},
        native_room,
    },
    core::settings::Settings,
};

#[test]
fn work_controls_preserve_visible_text_and_require_the_same_effort_on_retry() {
    assert_eq!(
        visible_message_text("  @WORK\t @Effort Préparer la liste pour ami@work.example \n"),
        "Préparer la liste pour ami@work.example"
    );
    assert_eq!(
        visible_message_text("@workbench reste visible"),
        "@workbench reste visible"
    );
    let selected = WorkInput {
        requested: false,
        reasoning_effort_override: Some("xhigh"),
    };
    let mut metadata = json!({"language":"fr"});
    selected.write_to(&mut metadata);
    assert_eq!(
        metadata,
        json!({"language":"fr","work_requested":true,"work_reasoning_effort":"xhigh"})
    );
    assert!(selected.matches(&metadata));
    let other_effort = WorkInput {
        reasoning_effort_override: Some("high"),
        ..selected
    };
    assert!(!other_effort.matches(&metadata));
    assert!(!WorkInput::default().matches(&metadata));

    let requested = WorkInput {
        requested: true,
        reasoning_effort_override: None,
    };
    assert!(requested.matches(&json!({"task_requested":true})));
    assert!(!requested.matches(&json!({"work_requested":false,"task_requested":true})));
}

pub(crate) async fn fixture(db: &mut Tx<'_>) -> Result<Target, Box<dyn std::error::Error>> {
    let unique = Uuid::new_v4().simple().to_string();
    let (agent, requester): (i32, i32) = sqlx::query_as(
        "WITH owner AS (
           INSERT INTO public.users (email, hashed_password, is_active)
           VALUES ($1,'synthetic',true) RETURNING id
         ), title AS (INSERT INTO public.titles (label, gender) VALUES ('Fixture','N') RETURNING id)
         INSERT INTO public.agents (code,user_id,title_id,first_name,last_name)
         SELECT $2,owner.id,title.id,'Fixture','Work' FROM owner CROSS JOIN title
         RETURNING id,user_id",
    ).bind(format!("work-receipt-{unique}@example.invalid")).bind(format!("work-receipt-{unique}"))
     .fetch_one(&mut **db).await?;
    sqlx::query(
        "INSERT INTO public.services (code,label,description,connection_schema) VALUES ('chat','Chat','','{}')
         ON CONFLICT (code) DO NOTHING",
    ).execute(&mut **db).await?;
    sqlx::query(
        "INSERT INTO public.connections (service_id,agent_id,active)
         SELECT id,$1,true FROM public.services WHERE code='chat'",
    ).bind(agent).execute(&mut **db).await?;
    let direct = native_room::lock_connection(db, agent).await?.unwrap();
    let room = direct.create(db, requester, None, None, true).await?.unwrap();
    let target = lock_target(db, room, requester).await?.unwrap();
    Ok(target)
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_history_limits_only_the_model_context()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let mut db = pool.begin().await?;
    let target = fixture(&mut db).await?;
    sqlx::query("UPDATE public.users SET display_name='Alex Lee' WHERE id=$1")
        .bind(target.requester).execute(&mut *db).await?;
    let long = "界".repeat(8_001);
    let mut ids = Vec::new();
    for index in 0..26 {
        let label = format!("Message {index}");
        let input = TextInput {
            client_id: Uuid::new_v4(),
            text: if index == 24 { &long } else { &label },
            format: None,
            expected_deep: None,
            reply: None,
            language: "en",
            resource_uris: &[],
            displayed_repository: None,
            project_task_id: None,
            context_hash: None,
            context_service: None,
        };
        ids.push(insert(&mut db, &target, &input, None).await?.unwrap());
    }
    sqlx::query("UPDATE messenger_messages SET created_at='2024-07-15 10:34:56+00',
        metadata=metadata || '{\"sender_display_name\":\"Synthetic Alex\"}'::jsonb WHERE id=ANY($1)")
        .bind(&ids).execute(&mut *db).await?;
    let context = history(&mut db, &target, ids[25], crate::app::inference::facade::strip_history_headers).await?;
    assert_eq!(context.len(), 24);
    for (index, message) in context[..23].iter().enumerate() {
        assert_eq!(message.role, PromptRole::User);
        assert!(message.content.starts_with("[2024-07-"));
        assert!(message.content.ends_with(&format!(" | Alex Lee (user:{}) | human] Message {}", target.requester, index + 1)));
        assert!(!message.content.contains("Synthetic Alex"));
    }
    assert_eq!(context[23].content.split_once(" | human] ").unwrap().1, "界".repeat(8_000));
    let contact = crate::app::contact::observe_messenger(
        &mut db, target.agent_id, "mail", "alex@example.org", "Directory Alex", None,
    ).await.unwrap();
    sqlx::query("UPDATE messenger_messages SET contact_memory_item_id=$1 WHERE id=$2")
        .bind(contact).bind(ids[1]).execute(&mut *db).await?;
    let attributed = history(&mut db, &target, ids[25], crate::app::inference::facade::strip_history_headers).await?;
    assert!(attributed[0].content.ends_with(&format!(
        " | Alex Lee (user:{}; contact:{contact}) | human] Message 1", target.requester
    )));
    assert!(!attributed[0].content.contains("example.invalid"));
    assert!(crate::app::contact::reference::labels(&mut db, -1, &[contact]).await?.is_empty());
    mark_voice_input(&mut db, ids[1], Uuid::new_v4()).await.unwrap();
    let call = context::turn(&mut db, &target, ids[1], true, context::Audience::Internal).await?;
    assert!(call.contains(&format!("user=Alex Lee (user:{})", target.requester)));
    let external = context::turn(&mut db, &target, ids[1], true, context::Audience::External).await?;
    assert!(!external.contains("Alex Lee") && !external.contains("user:"));
    assert!(call.contains("## Call context\n\ndatetime=2024-07-"));
    assert!(call.contains(&format!("sender={contact}; continuity=two-way live audio call")));
    for (messages, chars) in [(2, 3), (25, 8_001)] {
        for (name, value) in [
            ("MESSENGER_SESSION_MAX_MESSAGES", messages),
            ("MESSENGER_SESSION_MAX_CHARS_PER_MESSAGE", chars),
        ] {
            sqlx::query("UPDATE public.params SET value=$2 WHERE name=$1")
                .bind(name)
                .bind(value.to_string())
                .execute(&mut *db)
                .await?;
        }
        let updated = history(&mut db, &target, ids[25], crate::app::inference::facade::strip_history_headers).await?;
        assert_eq!(updated.len(), messages);
        assert_eq!(updated.last().unwrap().content.split_once(" | human] ").unwrap().1, "界".repeat(chars));
    }
    let stored: Vec<String> = sqlx::query_scalar(
        "SELECT text FROM public.messenger_messages WHERE id=ANY($1) ORDER BY journal_position",
    )
    .bind(&ids)
    .fetch_all(&mut *db)
    .await?;
    assert_eq!(stored.len(), 26);
    assert_eq!(stored[24], long);
    db.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_room_creation_shares_current_identities_with_membership_readers()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let mut setup = pool.begin().await?;
    let target = fixture(&mut setup).await?;
    setup.commit().await?;

    // A human activity opens a second room while Chat is still delivering
    // the launch receipt to the first one.
    let mut creator = pool.begin().await?;
    let direct = native_room::lock_connection(&mut creator, target.agent_id)
        .await?
        .unwrap();
    let room = direct
        .create(&mut creator, target.requester, None, None, true)
        .await?
        .unwrap();
    assert_ne!(target.room_id, room);
    let identities = [target.sender_id, target.agent_identity];
    let mut reader = pool.begin().await?;
    let mutable = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.messenger_users WHERE id=ANY($1) FOR NO KEY UPDATE SKIP LOCKED",
    )
    .bind(&identities[..])
    .fetch_all(&mut *reader)
    .await?;
    assert!(
        mutable.is_empty(),
        "both identities must remain protected from edits"
    );
    let visible = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.messenger_users WHERE id=ANY($1) FOR SHARE NOWAIT",
    )
    .bind(&identities[..])
    .fetch_all(&mut *reader)
    .await?;
    assert_eq!(visible.len(), identities.len());
    let existing = lock_target(&mut reader, target.room_id, target.requester)
        .await?
        .unwrap();
    assert_eq!([existing.sender_id, existing.agent_identity], identities);
    reader.rollback().await?;
    creator.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_message_controls_and_receipt_replay_survive_the_rename()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let mut db = pool.begin().await?;
    let target = fixture(&mut db).await?;
    let room = target.room_id;
    let agent = target.agent_id;
    let input = TextInput {
        client_id: Uuid::new_v4(),
        text: "@work Write a synthetic summary.",
        format: None,
        expected_deep: None,
        reply: None,
        language: "en",
        resource_uris: &[],
        displayed_repository: None,
        project_task_id: None,
        context_hash: None,
        context_service: None,
    };
    let controls = WorkInput {
        requested: true,
        reasoning_effort_override: Some("medium"),
    };
    let message = insert_with_work(&mut db, &target, &input, None, Some(controls), None).await?.unwrap();
    let stored = existing(&mut db, &target, input.client_id).await?.unwrap();
    assert_eq!(stored.id, message);
    assert!(stored.matches(&target, &input, controls));
    let another_context = TextInput { project_task_id: Some(42), ..input };
    assert!(!stored.matches(&target, &another_context, controls));
    let different_controls = WorkInput {
        reasoning_effort_override: Some("high"),
        ..controls
    };
    assert!(!stored.matches(&target, &input, different_controls));
    assert_eq!(stored.receipt(&target).text, "Write a synthetic summary.");
    assert!(insert_with_work(&mut db, &target, &input, None, Some(controls), None).await?.is_none());

    let (round_id, link_id, work_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let reply = || Reply {
        room_id: room,
        agent_id: agent,
        anchor_id: message,
        text: "Synthetic summary ready.",
        source: ReplySource::Work {
            link_id,
            round_id,
            work_id,
            attempt_count: 2,
        },
    };
    let delivery = publish_reply(&mut db, reply()).await?;
    let metadata: Value = sqlx::query_scalar("SELECT metadata FROM public.messenger_messages WHERE id=$1")
        .bind(delivery).fetch_one(&mut *db).await?;
    assert_eq!(metadata["work_id"], json!(work_id));
    assert_eq!(metadata["conversation_work_link_id"], json!(link_id));
    assert_eq!(metadata["work_attempt_count"], json!(2));
    assert!(metadata.get("task_id").is_none());

    // Keep an already-issued receipt through the legacy → partially migrated change.
    sqlx::query(
        "UPDATE public.messenger_messages
         SET metadata=metadata-'conversation_work_link_id'-'work_attempt_count' || $2 WHERE id=$1",
    ).bind(delivery).bind(json!({"conversation_task_link_id":link_id,"task_attempt_count":2}))
     .execute(&mut *db).await?;
    assert_eq!(publish_reply(&mut db, reply()).await?, delivery);
    let mut conflicting = reply();
    conflicting.source = ReplySource::Work {
        link_id,
        round_id,
        work_id: Uuid::new_v4(),
        attempt_count: 2,
    };
    assert!(matches!(publish_reply(&mut db, conflicting).await, Err(InferenceError::Forbidden)));
    db.rollback().await?;
    Ok(())
}
