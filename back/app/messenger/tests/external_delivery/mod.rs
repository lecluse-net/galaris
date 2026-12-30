use super::*;
use crate::{
    app::messenger::external_ingress::{
        self, ObservedText,
        input::{archive_import, contact_authority, ensure_pending_contact, mark_admitted},
    },
    core::settings::Settings,
};

async fn anchor_fixture(db: &mut Tx<'_>) -> Result<(Scope, Uuid), Box<dyn Error>> {
    let suffix = Uuid::new_v4().simple().to_string();
    sqlx::query("UPDATE public.params SET value='[\"internal\",\"telegram\"]' WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .execute(&mut **db).await?;
    let agent = sqlx::query_scalar(
        "WITH owner AS (
           INSERT INTO public.users(email,hashed_password,is_active)
           VALUES ($1,'synthetic',true) RETURNING id
         ), title AS (INSERT INTO public.titles(label,gender) VALUES ('Fixture','N') RETURNING id)
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $2,owner.id,title.id,'Fixture','Delivery' FROM owner CROSS JOIN title RETURNING id",
    )
    .bind(format!("reply-{suffix}@example.test"))
    .bind(format!("reply-{suffix}"))
    .fetch_one(&mut **db)
    .await?;
    let service = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema,messenger_config)
         VALUES($1,'Synthetic reply','','{}','{\"service\":\"telegram\"}') RETURNING id",
    )
    .bind(format!("reply-{suffix}"))
    .fetch_one(&mut **db)
    .await?;
    let connection = sqlx::query_scalar(
        "INSERT INTO public.connections(agent_id,service_id,active) VALUES($1,$2,true) RETURNING id",
    )
    .bind(agent)
    .bind(service)
    .fetch_one(&mut **db)
    .await?;
    let scope = Scope {
        connection_id: connection,
        service_id: service,
        agent_id: agent,
        protocol: "telegram",
    };
    external_ingress::bind_polling_identity(db, scope, "389").await?;
    let received = external_ingress::record(
        db,
        scope,
        None,
        41,
        Some(ObservedText {
            remote_id: "72:4",
            room_id: "72",
            room_label: "Synthetic Room",
            room_kind: RoomKind::Direct,
            sender_id: "72",
            sender_label: "Synthetic Human",
            sender_profile: &Value::Null,
            recipient_id: "389",
            recipient_label: "Synthetic Bot",
            text: "Synthetic request.",
            reply_to: None,
            observed_at: Utc::now(),
        }),
    )
    .await?;
    Ok((scope, received.message.unwrap()))
}

fn started(claim: Claim) -> Attempt {
    match claim {
        Claim::Attempt(attempt) => attempt,
        _ => panic!("a new exact reservation was expected"),
    }
}

#[tokio::test]
#[ignore = "requires synchronized disposable Rust integration PostgreSQL"]
async fn postgres_external_delivery_requires_admitted_anchor_and_keeps_exact_receipts()
-> Result<(), Box<dyn Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let mut db = pool.begin().await?;
    let (scope, source) = anchor_fixture(&mut db).await?;
    assert!(matches!(
        resolve_anchor(&mut db, scope, source).await,
        Err(DeliveryError::Revoked)
    ));
    sqlx::query(
        "UPDATE public.messenger_messages SET status='admitted',
         metadata=metadata || '{\"inbound_admission\":{\"disposition\":\"dream_only\"}}'
         WHERE id=$1",
    )
    .bind(source)
    .execute(&mut *db)
    .await?;
    assert!(matches!(
        resolve_anchor(&mut db, scope, source).await,
        Err(DeliveryError::Revoked)
    ));
    // Admission belongs to its consumer. This intentionally synthetic setup
    // is not a transition available from the delivery port.
    sqlx::query(
        "UPDATE public.messenger_messages SET metadata=metadata-'inbound_admission' WHERE id=$1",
    )
    .bind(source)
    .execute(&mut *db)
    .await?;
    assert!(matches!(
        resolve_anchor(&mut db, scope, source).await,
        Err(DeliveryError::Revoked)
    ));
    let permission = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO public.permission_decisions
             (id,agent_id,permission_key,question,allowed,approver_user_id)
         SELECT gen_random_uuid(),agent.id,
                'messenger-contact:' || input.connection_id::text || ':' || input.sender_messenger_user_id::text,
                'Synthetic contact approval',true,agent.user_id
         FROM public.agents agent, public.messenger_messages input
         WHERE agent.id=$1 AND input.id=$2
         RETURNING id",
    )
    .bind(scope.agent_id)
    .bind(source)
    .fetch_one(&mut *db)
    .await?;
    let anchor = resolve_anchor(&mut db, scope, source).await?;
    assert_eq!((anchor.room_id(), anchor.remote_id(), anchor.bot_id()), ("72", "72:4", "389"));
    assert_eq!(anchor.sender_id(), "72");
    assert!(matches!(anchor.room_kind(), RoomKind::Direct));
    let other = Scope { agent_id: -1, ..scope };
    assert!(matches!(
        resolve_anchor(&mut db, other, source).await,
        Err(DeliveryError::Revoked)
    ));

    let operation = Uuid::new_v4();
    let batch = DeliveryBatch::new(operation, &["First part.", "Second part."])?;
    let first = started(claim(&mut db, scope, &anchor, &batch, 0).await?);
    let pending = load(&mut db, first.row).await?.unwrap();
    assert_eq!(pending.status, "sending");
    assert!(pending.message_room.is_none() && pending.locator.is_none());
    assert!(matches!(
        claim(&mut db, scope, &anchor, &batch, 0).await?,
        Claim::NotSafeToRetry
    ));
    for parts in [
        &["First part."][..],
        &["First part.", "Changed tail."][..],
        &["First part.", "Second part.", "Extra."][..],
    ] {
        let changed = DeliveryBatch::new(operation, parts)?;
        assert!(matches!(
            claim(&mut db, scope, &anchor, &changed, 0).await,
            Err(DeliveryError::Conflict)
        ));
    }
    assert!(matches!(
        claim(&mut db, scope, &anchor, &batch, 1).await?,
        Claim::NotSafeToRetry
    ));
    let observed_at = Utc::now();
    let sent = finish(
        &mut db, scope, &first, Sent { remote_id: "72:6", observed_at },
    ).await?;
    assert_eq!(sent, first.row);
    let replayed = finish(
        &mut db, scope, &first, Sent { remote_id: "72:6", observed_at },
    ).await?;
    assert_eq!(replayed, sent);
    assert!(matches!(
        claim(&mut db, scope, &anchor, &batch, 0).await?,
        Claim::Sent(id) if id == sent
    ));
    let stored = sqlx::query_as::<_, (String, String, Option<String>, String)>(
        "SELECT remote_message_id,status,reply_to,text FROM public.messenger_messages WHERE id=$1",
    )
    .bind(sent)
    .fetch_one(&mut *db)
    .await?;
    assert_eq!(stored, ("72:6".into(), "sent".into(), Some("72:4".into()), "First part.".into()));
    assert!(matches!(
        mark_unknown(&mut db, scope, &first).await,
        Err(DeliveryError::Conflict)
    ));

    let changed = DeliveryBatch::new(operation, &["First part.", "Changed tail."])?;
    assert!(matches!(
        claim(&mut db, scope, &anchor, &changed, 1).await,
        Err(DeliveryError::Conflict)
    ));
    let second = started(claim(&mut db, scope, &anchor, &batch, 1).await?);
    sqlx::query("UPDATE public.permission_decisions SET allowed=false WHERE id=$1")
        .bind(permission)
        .execute(&mut *db)
        .await?;
    assert!(matches!(
        finish(&mut db, scope, &second, Sent { remote_id: "72:7", observed_at }).await,
        Err(DeliveryError::Revoked)
    ));
    sqlx::query("UPDATE public.permission_decisions SET allowed=true WHERE id=$1")
        .bind(permission)
        .execute(&mut *db)
        .await?;
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(scope.connection_id)
        .execute(&mut *db)
        .await?;
    assert!(matches!(
        finish(&mut db, scope, &second, Sent { remote_id: "72:7", observed_at }).await,
        Err(DeliveryError::Revoked)
    ));
    mark_unknown(&mut db, scope, &second).await?;
    mark_unknown(&mut db, scope, &second).await?;
    let uncertain = load(&mut db, second.row).await?.unwrap();
    assert_eq!(uncertain.status, "unknown");
    assert!(uncertain.message_room.is_none() && uncertain.locator.is_none());
    sqlx::query("UPDATE public.connections SET active=true WHERE id=$1")
        .bind(scope.connection_id)
        .execute(&mut *db)
        .await?;
    assert!(matches!(
        claim(&mut db, scope, &anchor, &batch, 1).await?,
        Claim::NotSafeToRetry
    ));
    let rejected = DeliveryBatch::new(Uuid::new_v4(), &["Refused."])?;
    let attempt = started(claim(&mut db, scope, &anchor, &rejected, 0).await?);
    reject(&mut db, scope, &attempt).await?;
    assert_eq!(load(&mut db, attempt.row).await?.unwrap().status, "failed");
    assert!(matches!(
        claim(&mut db, scope, &anchor, &rejected, 0).await?,
        Claim::NotSafeToRetry
    ));
    db.rollback().await?;
    Ok(())
}

#[test]
fn journal_accepts_large_external_replies_and_preserves_every_part_in_the_digest() {
    let delivery = Uuid::new_v4();
    let large = "🌊".repeat(100_001);
    let mut parts = vec!["Synthetic segment"; 129];
    parts.push(large.as_str());
    let batch = DeliveryBatch::new(delivery, &parts).unwrap();
    assert_eq!(batch.part_count(), 130);
    assert_ne!(
        batch.digest,
        DeliveryBatch::new(delivery, &parts[..129]).unwrap().digest
    );
    assert!(DeliveryBatch::new(delivery, &["\0"]).is_err());
}

#[tokio::test]
#[ignore = "requires synchronized disposable Rust integration PostgreSQL"]
async fn postgres_external_input_keeps_pending_contact_and_admits_one_exact_round_after_consent()
-> Result<(), Box<dyn Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let mut db = pool.begin().await?;
    let (scope, source) = anchor_fixture(&mut db).await?;
    let input = lock_input(&mut db, scope, source).await?;
    assert_eq!(input.status(), InputStatus::Received);
    let ContactAuthority::NeedsConsent { key, manager } =
        contact_authority(&mut db, scope, &input).await?
    else {
        panic!("this synthetic stranger must have manager approval");
    };
    assert_eq!(input.contact_key(), key);
    assert!(manager > 0);
    sqlx::query(
        "INSERT INTO public.connections(agent_id,service_id,active)
         SELECT $1,id,true FROM public.services WHERE code='chat'",
    )
    .bind(scope.agent_id)
    .execute(&mut *db)
    .await?;
    let permission = ensure_pending_contact(&mut db, scope, &input, "en", "First request.").await?;
    assert_eq!(
        ensure_pending_contact(&mut db, scope, &input, "en", "Must not replace first request.")
            .await?,
        permission
    );
    let question = sqlx::query_scalar::<_, String>(
        "SELECT question FROM public.permission_decisions WHERE id=$1",
    )
    .bind(permission)
    .fetch_one(&mut *db)
    .await?;
    assert_eq!(question, "First request.");

    let round = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO public.conversation_rounds (id,room_id,contact_permission_key,
             contact_authorization_pending,status)
         VALUES(gen_random_uuid(),$1,$2,true,'PAUSED') RETURNING id",
    )
    .bind(input.room())
    .bind(&key)
    .fetch_one(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO public.conversation_round_messages(round_id,message_id,role,sequence)
         VALUES($1,$2,'input',1)",
    )
    .bind(round)
    .bind(source)
    .execute(&mut *db)
    .await?;
    // A late manager reply must still bind the same pending input, once.
    sqlx::query(
        "UPDATE public.messenger_messages SET created_at=clock_timestamp()-interval '24 hours' WHERE id=$1",
    )
    .bind(source)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "UPDATE public.conversation_rounds SET created_at=clock_timestamp()-interval '90 minutes' WHERE id=$1",
    )
    .bind(round)
    .execute(&mut *db)
    .await?;
    assert!(!archive_import(&mut db, scope, &input).await?);
    assert!(matches!(
        mark_admitted(&mut db, scope, &input, round).await,
        Err(IngressError::Revoked)
    ));
    // The manager must be able to answer one durable prompt after redelivery.
    let prompts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.messenger_interactions
         WHERE metadata->>'permission_decision_id'=$1 AND status='PENDING'",
    )
    .bind(permission.to_string())
    .fetch_one(&mut *db)
    .await?;
    assert_eq!(prompts, 1);
    crate::app::messenger::decisions::resolve(&mut db, permission, manager, "allow", None)
        .await
        .expect("manager can accept the contact in Permissions");
    assert!(matches!(
        contact_authority(&mut db, scope, &input).await?,
        ContactAuthority::Allowed
    ));
    assert!(matches!(
        mark_admitted(&mut db, scope, &input, round).await,
        Err(IngressError::Revoked)
    ));
    sqlx::query(
        "UPDATE public.conversation_rounds SET status='FROZEN',contact_authorization_pending=false WHERE id=$1",
    )
    .bind(round)
    .execute(&mut *db)
    .await?;
    mark_admitted(&mut db, scope, &input, round).await?;
    mark_admitted(&mut db, scope, &input, round).await?;
    assert_eq!(lock_input(&mut db, scope, source).await?.status(), InputStatus::Admitted);
    let other = Uuid::new_v4();
    sqlx::query("INSERT INTO public.conversation_rounds(id,room_id,status) VALUES($1,$2,'CANCELLED')")
        .bind(other)
        .bind(input.room())
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "INSERT INTO public.conversation_round_messages(round_id,message_id,role,sequence)
         VALUES($1,$2,'input',1)",
    )
    .bind(other)
    .bind(source)
    .execute(&mut *db)
    .await?;
    assert!(matches!(
        mark_admitted(&mut db, scope, &input, other).await,
        Err(IngressError::Revoked)
    ));
    assert!(resolve_anchor(&mut db, scope, source).await.is_ok());
    db.rollback().await?;
    Ok(())
}
