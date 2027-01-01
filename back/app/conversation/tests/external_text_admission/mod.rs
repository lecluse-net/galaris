use std::error::Error;

use chrono::Utc;

use super::*;
use crate::{
    app::messenger::{
        external_delivery::{DeliveryError, resolve_anchor},
        external_ingress::{ObservedText, RoomKind, bind_polling_identity, push::ReceivedFile, record_poll},
    },
    core::settings::Settings,
};

async fn account(db: &mut Tx<'_>) -> Result<Scope, sqlx::Error> {
    crate::subscribe_response_events();
    let suffix = Uuid::new_v4().simple().to_string();
    let agent_id = sqlx::query_scalar(
        "WITH owner AS (
           INSERT INTO public.users(email,hashed_password,is_active)
           VALUES($1,'synthetic',true) RETURNING id
         ), title AS (
           INSERT INTO public.titles(label,gender) VALUES('Synthetic','N') RETURNING id
         )
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $2,owner.id,title.id,'Synthetic','Conversation' FROM owner CROSS JOIN title
         RETURNING id",
    )
    .bind(format!("external-round-{suffix}@example.test"))
    .bind(format!("external-round-{suffix}"))
    .fetch_one(&mut **db)
    .await?;
    let service_id = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema,messenger_config)
         VALUES($1,'Synthetic Telegram','','{}','{\"service\":\"telegram\"}') RETURNING id",
    )
    .bind(format!("external-round-{suffix}"))
    .fetch_one(&mut **db)
    .await?;
    let connection_id = sqlx::query_scalar(
        "INSERT INTO public.connections(agent_id,service_id,active) VALUES($1,$2,true) RETURNING id",
    )
    .bind(agent_id)
    .bind(service_id)
    .fetch_one(&mut **db)
    .await?;
    Ok(Scope {
        agent_id,
        service_id,
        connection_id,
        protocol: "telegram",
    })
}

pub(in crate::app::conversation) async fn receive(
    db: &mut Tx<'_>,
    scope: Scope,
    previous: Option<i64>,
    position: i64,
    sender: &str,
) -> Result<Uuid, IngressError> {
    receive_files(db, scope, previous, position, sender, &[]).await
}

async fn receive_files(
    db: &mut Tx<'_>,
    scope: Scope,
    previous: Option<i64>,
    position: i64,
    sender: &str,
    files: &[ReceivedFile],
) -> Result<Uuid, IngressError> {
    let remote_id = format!("{sender}:{position}");
    let receipt = record_poll(
        db,
        scope,
        previous,
        position,
        Some((ObservedText {
            remote_id: &remote_id,
            room_id: sender,
            room_label: "Synthetic Room",
            room_kind: RoomKind::Direct,
            sender_id: sender,
            sender_label: "Synthetic Sender",
            sender_profile: &serde_json::Value::Null,
            recipient_id: "507",
            recipient_label: "Synthetic Bot",
            text: "A synthetic Telegram message.",
            reply_to: None,
            observed_at: Utc::now(),
        }, files)),
    )
    .await?;
    Ok(receipt.message.expect("the observation was journaled"))
}

#[tokio::test]
#[ignore = "requires synchronized disposable Rust integration PostgreSQL"]
async fn postgres_external_telegram_round_keeps_consent_scope_and_freezes_exact_inputs()
-> Result<(), Box<dyn Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let mut db = pool.begin().await?;
    sqlx::query(
        "UPDATE public.params SET value='[\"internal\",\"telegram\"]'
         WHERE name='MESSENGER_ENABLED_CHANNELS'",
    )
    .execute(&mut *db)
    .await?;
    let scope = account(&mut db).await?;
    let other = account(&mut db).await?;
    bind_polling_identity(&mut db, scope, "507").await?;
    bind_polling_identity(&mut db, other, "507").await?;
    let first = receive(&mut db, scope, None, 1, "72").await?;
    let second = receive(&mut db, scope, Some(1), 2, "72").await?;
    let media = receive_files(&mut db, scope, Some(2), 3, "72", &[ReceivedFile {
        id: "synthetic-audio".into(),
        name: "audio.ogg".into(),
        mime: "audio/ogg".into(),
        url: None,
        size: None,
        kind: "audio",
    }]).await?;
    let before = sqlx::query_as(
        "SELECT created_at-interval '1 microsecond',id FROM messenger_messages WHERE id=$1",
    ).bind(first).fetch_one(&mut *db).await?;
    let candidates = crate::app::conversation::execution::external_text::candidates(
        &mut db, Some(before),
    ).await?;
    assert!(candidates.iter().any(|row| row.source == second));
    assert!(candidates.iter().any(|row| row.source == media));
    assert!(matches!(
        admit_observed_text(&mut db, other, first).await,
        Err(IngressError::Revoked)
    ));
    let Admission::AwaitingConsent { round, decision } =
        admit_observed_text(&mut db, scope, first).await?
    else {
        panic!("one new canonical observation must await contact consent");
    };
    for source in [first, second, media, first] {
        assert_eq!(
            admit_observed_text(&mut db, scope, source).await?,
            Admission::AwaitingConsent { round, decision }
        );
        assert!(matches!(
            resolve_anchor(&mut db, scope, source).await,
            Err(DeliveryError::Revoked)
        ));
    }
    let waiting = sqlx::query_as::<_, (String, bool, Option<i32>, i32)>(
        "SELECT status,contact_authorization_pending,requester_user_id,attempt_count
         FROM public.conversation_rounds WHERE id=$1",
    )
    .bind(round)
    .fetch_one(&mut *db)
    .await?;
    assert_eq!(waiting, ("PAUSED".into(), true, None, 0));
    sqlx::query(
        "UPDATE public.messenger_messages SET created_at=created_at-interval '2 hours'
         WHERE id=ANY($1)",
    )
    .bind(vec![first, second])
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "UPDATE public.conversation_rounds SET created_at=created_at-interval '2 hours' WHERE id=$1",
    )
    .bind(round)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "UPDATE public.permission_decisions SET allowed=true,answered_at=clock_timestamp()
         WHERE id=$1",
    )
    .bind(decision)
    .execute(&mut *db)
    .await?;
    assert_eq!(
        admit_observed_text(&mut db, scope, first).await?,
        Admission::Frozen { round }
    );
    assert_eq!(
        admit_observed_text(&mut db, scope, media).await?,
        Admission::AlreadyLinked { round }
    );
    assert_eq!(
        admit_observed_text(&mut db, scope, second).await?,
        Admission::AlreadyLinked { round }
    );
    let frozen = sqlx::query_as::<_, (String, bool, Option<i32>, i32)>(
        "SELECT status,contact_authorization_pending,requester_user_id,attempt_count
         FROM public.conversation_rounds WHERE id=$1",
    )
    .bind(round)
    .fetch_one(&mut *db)
    .await?;
    assert_eq!(frozen, ("FROZEN".into(), false, None, 0));
    let sources = sqlx::query_as::<_, (Uuid, String, Option<i32>, i32)>(
        "SELECT m.id,m.status,m.requester_user_id,l.sequence
         FROM public.conversation_round_messages l
         JOIN public.messenger_messages m ON m.id=l.message_id
         WHERE l.round_id=$1 AND l.role='input' ORDER BY l.sequence",
    )
    .bind(round)
    .fetch_all(&mut *db)
    .await?;
    assert_eq!(
        sources,
        [
            (first, "admitted".into(), None, 1),
            (second, "admitted".into(), None, 2),
            (media, "admitted".into(), None, 3)
        ]
    );
    let anchor = resolve_anchor(&mut db, scope, second).await?;
    assert_eq!(
        (anchor.room_id(), anchor.remote_id(), anchor.bot_id()),
        ("72", "72:2", "507")
    );

    let refused = receive(&mut db, scope, Some(3), 4, "73").await?;
    let Admission::AwaitingConsent {
        round: denied,
        decision,
    } = admit_observed_text(&mut db, scope, refused).await?
    else {
        panic!("a second contact must have its own decision");
    };
    sqlx::query(
        "UPDATE public.permission_decisions SET allowed=false,answered_at=clock_timestamp()
         WHERE id=$1",
    )
    .bind(decision)
    .execute(&mut *db)
    .await?;
    assert_eq!(
        admit_observed_text(&mut db, scope, refused).await?,
        Admission::Refused {
            round: Some(denied)
        }
    );
    let terminal = sqlx::query_as::<_, (String, String, Option<Uuid>)>(
        "SELECT status,delivery_state,lease_token FROM public.conversation_rounds WHERE id=$1",
    )
    .bind(denied)
    .fetch_one(&mut *db)
    .await?;
    assert_eq!(terminal, ("CANCELLED".into(), "SKIPPED".into(), None));
    assert!(matches!(
        resolve_anchor(&mut db, scope, refused).await,
        Err(DeliveryError::Revoked)
    ));
    let attempts = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM public.conversation_round_attempts WHERE round_id=ANY($1)",
    )
    .bind(vec![round, denied])
    .fetch_one(&mut *db)
    .await?;
    assert_eq!(attempts, 0);

    // The polling policy already accepted this update. A durable backlog
    // must not silently turn it into a history-only message.
    let delayed = receive(&mut db, scope, Some(4), 5, "72").await?;
    sqlx::query(
        "UPDATE messenger_messages SET created_at=created_at-interval '2 hours' WHERE id=$1",
    )
    .bind(delayed)
    .execute(&mut *db)
    .await?;
    assert_eq!(
        admit_observed_text(&mut db, scope, delayed).await?,
        Admission::Frozen { round }
    );
    assert!(resolve_anchor(&mut db, scope, delayed).await.is_ok());
    let busy = receive(&mut db, scope, Some(5), 6, "72").await?;
    sqlx::query("UPDATE conversation_rounds SET attempt_count=1 WHERE id=$1")
        .bind(round)
        .execute(&mut *db)
        .await?;
    assert_eq!(
        admit_observed_text(&mut db, scope, busy).await?,
        Admission::Deferred
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT metadata ? 'rust_deferred_input' FROM messenger_messages WHERE id=$1"
        )
        .bind(busy)
        .fetch_one(&mut *db)
        .await?
    );
    sqlx::query("UPDATE conversation_rounds SET attempt_count=0 WHERE id=$1")
        .bind(round)
        .execute(&mut *db)
        .await?;
    assert_eq!(
        admit_observed_text(&mut db, scope, busy).await?,
        Admission::Frozen { round }
    );
    assert_eq!(
        admit_observed_text(&mut db, scope, busy).await?,
        Admission::AlreadyLinked { round }
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT metadata ? 'rust_deferred_input' FROM messenger_messages WHERE id=$1"
        )
        .bind(busy)
        .fetch_one(&mut *db)
        .await?
    );
    db.rollback().await?;
    Ok(())
}

pub(in crate::app::conversation) async fn fixture(
    db: &mut Tx<'_>,
    pool: &sqlx::PgPool,
    key: &crate::core::crypto::Encryption,
) -> Result<(Scope, Uuid, Uuid), Box<dyn Error>> {
    use crate::app::{
        conversation::execution::external_text, inference::contracts::InferenceError,
        inference::store::InferenceStore,
    };
    let scope = account(db).await?;
    sqlx::query(
        r#"UPDATE public.services SET connection_schema='{"params":{"token":{"type":"password"}}}',
        messenger_config='{"service":"telegram","param_map":{"token":"token"}}' WHERE id=$1"#,
    )
    .bind(scope.service_id)
    .execute(&mut **db)
    .await?;
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'token',$2)")
        .bind(scope.connection_id).bind(key.encrypt("507:synthetic_token")).execute(&mut **db).await?;
    bind_polling_identity(db, scope, "507").await?;
    let source = receive_files(
        db,
        scope,
        None,
        1,
        "72",
        &[ReceivedFile {
            id: "synthetic-attachment".into(),
            name: "private-name.txt".into(),
            mime: "text/plain".into(),
            url: None,
            size: Some(12),
            kind: "document",
        }],
    )
    .await?;
    external_text::observe(db, key, scope, source).await?;
    let Admission::AwaitingConsent { round, decision } =
        admit_observed_text(db, scope, source).await?
    else {
        panic!("consent required")
    };
    let store = InferenceStore::new(pool.clone());
    assert!(matches!(
        external_text::dispatch(db, &store, key, round).await,
        Err(InferenceError::Forbidden)
    ));
    sqlx::query("UPDATE public.permission_decisions SET allowed=true,answered_at=clock_timestamp() WHERE id=$1")
        .bind(decision).execute(&mut **db).await?;
    assert_eq!(
        admit_observed_text(db, scope, source).await?,
        Admission::Frozen { round }
    );
    complete_round(db, pool, key, scope, round).await?;
    Ok((scope, round, source))
}

pub(in crate::app::conversation) async fn complete_round(
    db: &mut Tx<'_>,
    pool: &sqlx::PgPool,
    key: &crate::core::crypto::Encryption,
    scope: Scope,
    round: Uuid,
) -> Result<(), Box<dyn Error>> {
    use crate::app::{
        conversation::execution::{self, external_text},
        inference::contracts::{AIResult, InferenceError, InferenceRequest},
        inference::store::{InferenceAuthority, InferenceState, InferenceStore, files, record_control},
    };
    use serde_json::{Value,json};
    sqlx::query(
        "WITH provider AS (
            INSERT INTO public.llm_providers(name,base_url)
            VALUES($1,'https://synthetic.invalid/v1') RETURNING id
        ), model AS (
            INSERT INTO public.llms(llm_provider_id,code,llm_name,label)
            SELECT id,$1,'synthetic-model','Synthetic conversation' FROM provider RETURNING id
        ), profile AS (
            INSERT INTO public.llm_profiles(code,label,created_at,updated_at,text_low_llm_id)
            SELECT $1,'Synthetic conversation',now(),now(),id FROM model RETURNING id
        ) UPDATE public.agents SET profile_id=profile.id,agent_driver='internal'
          FROM profile WHERE agents.id=$2",
    )
    .bind(format!("external-{}", Uuid::new_v4().simple()))
    .bind(scope.agent_id)
    .execute(&mut **db)
    .await?;
    let (source,decision):(Uuid,Uuid)=sqlx::query_as(
        "SELECT l.message_id,d.id FROM public.conversation_rounds r
        JOIN public.conversation_round_messages l ON l.round_id=r.id AND l.role='input' AND l.sequence=1
        JOIN public.permission_decisions d ON d.agent_id=$2 AND d.permission_key=r.contact_permission_key AND d.allowed AND d.deleted_at IS NULL
        WHERE r.id=$1"
    ).bind(round).bind(scope.agent_id).fetch_one(&mut **db).await?;
    // Start just before this fixture so older integration data cannot hide it.
    let cursor = sqlx::query_as(
        "SELECT created_at-interval '1 microsecond',id FROM public.messenger_messages WHERE id=$1",
    )
    .bind(source)
    .fetch_one(&mut **db)
    .await?;
    assert!(
        external_text::candidates(&mut **db, Some(cursor))
            .await?
            .iter()
            .any(|candidate| candidate.source == source
                && candidate.round == Some(round)
                && candidate.admitted)
    );
    let store = InferenceStore::new(pool.clone());
    let id = external_text::dispatch(db, &store, key, round)
        .await?
        .expect("authorized round");
    assert_eq!(external_text::dispatch(db, &store, key, round).await?, None);
    let (request, authority): (Value, Value) =
        sqlx::query_as("SELECT request,authority FROM public.llm_inferences WHERE id=$1")
            .bind(id)
            .fetch_one(&mut **db)
            .await?;
    assert!(!request.to_string().contains("synthetic_token"));
    assert!(!request.to_string().contains("matrix-synthetic-credential"));
    assert_eq!(request["execution"]["origin"], "conversation");
    assert_eq!(request["execution"]["dispatch"]["route"], "exec");
    assert!(request.get("prompt").is_none() && request["run_file"].is_string());
    let request = crate::app::inference::store::hydrate_input(id, request).await?;
    assert!(!request.to_string().contains("synthetic_token"));
    assert!(!request.to_string().contains("matrix-synthetic-credential"));
    let request: InferenceRequest = serde_json::from_value(request)?;
    let authority: InferenceAuthority = serde_json::from_value(authority)?;
    let execution::OriginClaim::Round(claim) = execution::decode_claim(id, &request, &authority)?
    else {
        panic!("expected a round")
    };
    assert_eq!(
        request.prompt,
        if scope.protocol == "matrix" {
            "Synthetic direct message"
        } else {
            "A synthetic Telegram message.\n\n[Attachment content unavailable in this text conversation.]"
        }
    );
    let authorized = execution::authorize_call(db, id, &request, &authority, Some(key)).await?;
    assert!(authorized.directory.is_none());
    for sql in [
        "UPDATE public.permission_decisions SET allowed=false WHERE id=$1",
        "UPDATE public.connection_params SET param_value=$2 WHERE connection_id=$1 AND param_name='token'",
        "UPDATE public.messenger_messages SET text='Changed input' WHERE id=$1",
    ] {
        let mut revoked = db.begin().await?;
        let change = if sql.contains("permission_decisions") {
            sqlx::query(sql).bind(decision)
        } else if sql.contains("connection_params") {
            sqlx::query(sql)
                .bind(scope.connection_id)
                .bind(key.encrypt("507:rotated_token"))
        } else {
            sqlx::query(sql).bind(source)
        };
        assert_eq!(change.execute(&mut *revoked).await?.rows_affected(), 1);
        assert!(matches!(
            execution::authorize_call(&mut revoked, id, &request, &authority, Some(key)).await,
            Err(InferenceError::Forbidden)
        ));
        revoked.rollback().await?;
    }
    let mut result = AIResult::new(&request);
    result.result = if scope.protocol == "matrix" {
        "Synthetic Matrix response"
    } else {
        "Synthetic Telegram response"
    }
    .into();
    result.success = true;
    // The whole ingress fixture is uncommitted. Supply a synthetic terminal
    // receipt in that transaction so delivery resolves a real, scoped file.
    let attempt: Uuid = sqlx::query_scalar(
        "SELECT id FROM public.llm_inference_attempts WHERE inference_id=$1 AND status='queued'",
    ).bind(id).fetch_one(&mut **db).await?;
    result.metadata.insert("inference_id".into(), json!(id));
    result.metadata.insert("attempt_id".into(), json!(attempt));
    let reference = files::write_result(id, attempt, &json!(result)).await?;
    let digest = reference["run_file"].as_str().unwrap();
    sqlx::query("UPDATE public.llm_inference_attempts SET status='completed',result=$2,
                 started_at=clock_timestamp(),completed_at=clock_timestamp(),final_sequence=1 WHERE id=$1")
        .bind(attempt).bind(json!({"run_file":digest,"success":true,"control_revision":2}))
        .execute(&mut **db).await?;
    sqlx::query("UPDATE public.llm_inferences SET status='completed',revision=revision+1 WHERE id=$1")
        .bind(id).execute(&mut **db).await?;
    record_control(db, id).await?;
    let (_, _, state, result) = store.terminal_in(db,id).await?.unwrap();
    assert_eq!(state, InferenceState::Completed);
    let projected = external_text::project(
        db,
        Some(key),
        &claim,
        &authority,
        &request,
        InferenceState::Completed,
        &result,
        Utc::now(),
        Some(digest),
    )
    .await?;
    assert!(matches!(projected, execution::Projection::Recorded));
    let compact: Value = sqlx::query_scalar(
        "SELECT execution_result FROM public.conversation_rounds WHERE id=$1",
    ).bind(round).fetch_one(&mut **db).await?;
    assert!(!compact.to_string().contains(&result.result));
    assert_eq!(compact["native_result"]["digest"], digest);
    assert!(matches!(
        external_text::project(
            db,
            Some(key),
            &claim,
            &authority,
            &request,
            InferenceState::Completed,
            &result,
            Utc::now(),
            Some(digest),
        )
        .await?,
        execution::Projection::NoLongerOwned
    ));
    Ok(())
}
