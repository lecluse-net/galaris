use std::error::Error;

use chrono::Utc;

use super::*;
use crate::{
    app::messenger::{
        external_delivery::{DeliveryError, resolve_anchor},
        external_ingress::{ObservedText, RoomKind, bind_polling_identity, record},
    },
    core::settings::Settings,
};

async fn account(db: &mut Tx<'_>) -> Result<Scope, sqlx::Error> {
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

async fn receive(
    db: &mut Tx<'_>,
    scope: Scope,
    previous: Option<i64>,
    position: i64,
    sender: &str,
) -> Result<Uuid, IngressError> {
    let remote_id = format!("{sender}:{position}");
    let receipt = record(
        db,
        scope,
        previous,
        position,
        Some(ObservedText {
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
        }),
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
    assert!(matches!(
        admit_observed_text(&mut db, other, first).await,
        Err(IngressError::Revoked)
    ));
    let Admission::AwaitingConsent { round, decision } =
        admit_observed_text(&mut db, scope, first).await?
    else {
        panic!("one new canonical observation must await contact consent");
    };
    for source in [first, second, first] {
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
            (second, "admitted".into(), None, 2)
        ]
    );
    let anchor = resolve_anchor(&mut db, scope, second).await?;
    assert_eq!(
        (anchor.room_id(), anchor.remote_id(), anchor.bot_id()),
        ("72", "72:2", "507")
    );

    let refused = receive(&mut db, scope, Some(2), 3, "73").await?;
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

    let stale = receive(&mut db, scope, Some(3), 4, "72").await?;
    sqlx::query(
        "UPDATE public.messenger_messages SET created_at=created_at-interval '2 hours' WHERE id=$1",
    )
    .bind(stale)
    .execute(&mut *db)
    .await?;
    assert_eq!(
        admit_observed_text(&mut db, scope, stale).await?,
        Admission::Unavailable
    );
    let disposition = sqlx::query_scalar::<_, String>(
        "SELECT metadata#>>'{inbound_admission,disposition}' FROM public.messenger_messages
         WHERE id=$1 AND NOT EXISTS (SELECT FROM public.conversation_round_messages WHERE message_id=$1)",
    )
    .bind(stale)
    .fetch_one(&mut *db)
    .await?;
    assert_eq!(disposition, "dream_only");
    assert!(matches!(
        resolve_anchor(&mut db, scope, stale).await,
        Err(DeliveryError::Revoked)
    ));
    db.rollback().await?;
    Ok(())
}
