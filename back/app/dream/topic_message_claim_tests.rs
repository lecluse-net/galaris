use super::*;
use galaris_database::{Acquire, Connection, Settings};
use serde_json::json;

const DATABASE: &str = "galaris_dream_topic_qualification";

fn settings() -> Settings {
    let raw = std::env::var("GALARIS_DREAM_TOPIC_QUALIFICATION_DB")
        .expect("provide settings for the isolated Dream Topic qualification database");
    let value: Value = serde_json::from_str(&raw).expect("invalid test settings");
    assert_eq!(
        value.get("database").and_then(Value::as_str),
        Some(DATABASE)
    );
    serde_json::from_value(value).expect("invalid test settings")
}

async fn fixture(db: &mut PgConnection) -> (String, String, String) {
    let row = query(
        "WITH account AS (
           INSERT INTO public.users (email,hashed_password,is_active)
           VALUES ('dream-topic@example.invalid','synthetic',true) RETURNING id
         ), label AS (
           INSERT INTO public.titles (label,gender) VALUES ('Dream Topic witness','X') RETURNING id
         ), agent AS (
           INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
           SELECT account.id,label.id,'Dream','Fixture','dream-topic-witness' FROM account,label RETURNING id
         ), connection AS (
           INSERT INTO public.connections (service_id,agent_id,active)
           SELECT service.id,agent.id,true FROM public.services service,agent WHERE service.code='chat'
           RETURNING id,service_id,agent_id
         ), rooms AS (
           INSERT INTO public.messenger_rooms (id,connection_id,external_id,label,kind,conversation_type)
           SELECT gen_random_uuid(),id,name,'Synthetic direct chat','direct','text'
           FROM connection CROSS JOIN (VALUES ('topic-demo-first'),('topic-demo-other')) room(name)
           RETURNING id,external_id
         ), human AS (
           INSERT INTO public.messenger_users (id,service_id,galaris_user_id,external_id)
           SELECT gen_random_uuid(),connection.service_id,account.id,'user:' || account.id
           FROM connection,account RETURNING id,external_id
         ), sources AS (
           INSERT INTO public.messenger_messages
                (id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id,
                 messenger_user_id,sender_messenger_user_id,requester_user_id,user_id,text,status)
           SELECT gen_random_uuid(),connection.id,connection.service_id,'internal',fixture.client,
                  'inbound',rooms.id,human.id,human.id,account.id,human.external_id,
                  'Please tell me about an imaginary workshop.','admitted'
           FROM connection,account,human,rooms
           JOIN (VALUES ('topic-demo-first','dream-topic-source'),
                        ('topic-demo-first','dream-topic-sibling'),
                        ('topic-demo-other','dream-topic-other')) fixture(room_name,client)
             ON fixture.room_name=rooms.external_id
           RETURNING id,remote_message_id
         )
         SELECT (SELECT id::text FROM sources WHERE remote_message_id='dream-topic-source') AS source,
                (SELECT id::text FROM sources WHERE remote_message_id='dream-topic-sibling') AS sibling,
                (SELECT id::text FROM sources WHERE remote_message_id='dream-topic-other') AS other",
    )
    .fetch_one(db)
    .await
    .unwrap();
    (row.get("source"), row.get("sibling"), row.get("other"))
}

async fn claim(db: &mut Tx<'_>, scope: &Scope) -> Option<Claim> {
    claim_initial(
        db,
        scope,
        LeasePolicy {
            worker: "qualification:topic-worker",
            seconds: 600,
        },
    )
    .await
    .unwrap()
}

async fn reclaim(db: &mut Tx<'_>, previous: &Claim) -> Option<Claim> {
    reclaim_expired(
        db,
        previous,
        LeasePolicy {
            worker: "qualification:recovery-worker",
            seconds: 600,
        },
    )
    .await
    .unwrap()
}

async fn lock_source(db: &mut Tx<'_>, scope: &Scope) {
    query("SELECT id FROM public.messenger_rooms WHERE id=$1::text::uuid FOR UPDATE")
        .bind(&scope.room)
        .execute(&mut **db)
        .await
        .unwrap();
    query("SELECT id FROM public.messenger_messages WHERE id=$1::text::uuid FOR UPDATE")
        .bind(&scope.source)
        .execute(&mut **db)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires an isolated, converged synthetic PostgreSQL database"]
async fn live_initial_claim_fences_room_and_checkpoint_without_a_conversation_round() {
    let settings = settings();
    let mut db = settings
        .connect_for_write("galaris-dream-topic-test")
        .await
        .unwrap();
    let mut rival = settings
        .connect_for_write("galaris-dream-topic-rival")
        .await
        .unwrap();
    let (source, sibling, other) = fixture(&mut db).await;
    let scope = inspect_scope(&mut db, &source).await.unwrap().unwrap();
    let sibling = inspect_scope(&mut db, &sibling).await.unwrap().unwrap();
    let other = inspect_scope(&mut db, &other).await.unwrap().unwrap();
    assert_eq!(scope.room, sibling.room);
    assert_ne!(scope.room, other.room);

    let mut tx = Connection::begin(&mut db).await.unwrap();
    let wrong = Scope {
        source: scope.source.clone(),
        room: scope.room.clone(),
        requester: scope.requester + 1,
        agent: scope.agent,
    };
    assert!(claim(&mut tx, &wrong).await.is_none());
    for sql in [
        "UPDATE public.messenger_messages SET topic_overridden=true WHERE id=$1::text::uuid",
        "UPDATE public.messenger_messages SET text='   ' WHERE id=$1::text::uuid",
        "UPDATE public.messenger_messages SET direction='outbound' WHERE id=$1::text::uuid",
        "UPDATE public.messenger_messages SET status='received' WHERE id=$1::text::uuid",
        "UPDATE public.messenger_messages SET deleted_at=statement_timestamp() WHERE id=$1::text::uuid",
        "UPDATE public.messenger_messages SET user_id='user:other' WHERE id=$1::text::uuid",
    ] {
        let mut change = Acquire::begin(&mut tx).await.unwrap();
        query(sql)
            .bind(&source)
            .execute(&mut *change)
            .await
            .unwrap();
        assert!(claim(&mut change, &scope).await.is_none(), "{sql}");
        change.rollback().await.unwrap();
    }

    let mut veto = Acquire::begin(&mut tx).await.unwrap();
    query(
        "WITH topic AS (
           INSERT INTO public.topics(id,title) VALUES (gen_random_uuid(),'Existing default') RETURNING id
         )
         UPDATE public.messenger_rooms SET topic_id=topic.id FROM topic
         WHERE messenger_rooms.id=$1::text::uuid",
    )
    .bind(&scope.room)
    .execute(&mut *veto)
    .await
    .unwrap();
    assert!(claim(&mut veto, &scope).await.is_none());
    veto.rollback().await.unwrap();

    let mut approvals = Acquire::begin(&mut tx).await.unwrap();
    query(
        "INSERT INTO public.messenger_interactions
               (id,reference,kind,status,connection_id,room_id,title,options,metadata,expires_at)
         SELECT gen_random_uuid(),'TOPIC-DEMO','topic_creation_approval','PENDING',room.connection_id,
                room.id::text,'Accept the proposal?','[]','{}',statement_timestamp()+interval '60 seconds'
         FROM public.messenger_rooms room WHERE room.id=$1::text::uuid",
    )
    .bind(&scope.room)
    .execute(&mut *approvals)
    .await
    .unwrap();
    assert!(claim(&mut approvals, &scope).await.is_none());
    query("UPDATE public.messenger_interactions SET status='PROCESSING',expires_at=statement_timestamp()-interval '1 second'
           WHERE reference='TOPIC-DEMO'")
        .execute(&mut *approvals).await.unwrap();
    assert!(claim(&mut approvals, &scope).await.is_none());
    query("UPDATE public.messenger_interactions SET status='PENDING' WHERE reference='TOPIC-DEMO'")
        .execute(&mut *approvals)
        .await
        .unwrap();
    assert!(claim(&mut approvals, &scope).await.is_some());
    approvals.rollback().await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = Connection::begin(&mut db).await.unwrap();
    let active = claim(&mut tx, &scope).await.unwrap();
    assert_eq!(active.source, source);
    assert_eq!(
        active.correlation_ref(),
        format!("dream-receipt:{}", active.receipt)
    );
    let mut contender = Connection::begin(&mut rival).await.unwrap();
    assert!(claim(&mut contender, &sibling).await.is_none());
    let other_claim = claim(&mut contender, &other).await.unwrap();
    assert_eq!(other_claim.source, other.source);
    contender.rollback().await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = Connection::begin(&mut db).await.unwrap();
    // Same-room serialization persists beyond the release of the SQL room lock.
    assert!(claim(&mut tx, &sibling).await.is_none());
    assert!(claim(&mut tx, &scope).await.is_none());
    lock_source(&mut tx, &scope).await;
    let current = lock_current(&mut tx, &active).await.unwrap().unwrap();
    assert!((1..=600_000).contains(&current.lease_remaining_ms));
    assert!(current.prepared_payload.is_none());
    assert!(!settle(&mut tx, &active, 1).await.unwrap());

    let stale = Claim {
        lease: other_claim.lease,
        receipt: active.receipt.clone(),
        source: active.source.clone(),
        room: active.room.clone(),
        requester: active.requester,
        agent: active.agent,
    };
    assert!(lock_current(&mut tx, &stale).await.unwrap().is_none());
    let payload = json!({"decision":{"action":"create"},"creation_mode":"propose","classification_trigger":"message_admission"});
    assert!(
        !store_prepared(&mut tx, &stale, &payload, 0.125)
            .await
            .unwrap()
    );
    assert!(
        store_prepared(&mut tx, &active, &payload, 0.125)
            .await
            .unwrap()
    );
    assert!(
        store_prepared(&mut tx, &active, &payload, 0.125)
            .await
            .unwrap()
    );
    assert!(
        !store_prepared(&mut tx, &active, &json!({}), 0.125)
            .await
            .unwrap()
    );
    assert!(
        !store_prepared(&mut tx, &active, &payload, 0.5)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();

    let mut tx = Connection::begin(&mut db).await.unwrap();
    lock_source(&mut tx, &scope).await;
    let staged = lock_current(&mut tx, &active).await.unwrap().unwrap();
    assert_eq!(staged.prepared_payload.as_ref(), Some(&payload));
    query("UPDATE public.dream_receipts SET lease_expires_at=statement_timestamp()-interval '1 second'
           WHERE id=$1::text::uuid")
        .bind(&active.receipt).execute(&mut *tx).await.unwrap();
    assert!(lock_current(&mut tx, &active).await.unwrap().is_none());
    assert!(!settle(&mut tx, &active, 0).await.unwrap());
    assert!(claim(&mut tx, &scope).await.is_none());

    let mut legacy = Acquire::begin(&mut tx).await.unwrap();
    query(
        "UPDATE public.dream_receipts SET lease_owner='historical:24:abc123'
           WHERE id=$1::text::uuid",
    )
    .bind(&active.receipt)
    .execute(&mut *legacy)
    .await
    .unwrap();
    assert!(
        inspect_expired(&mut legacy, &scope)
            .await
            .unwrap()
            .is_none()
    );
    assert!(reclaim(&mut legacy, &active).await.is_none());
    legacy.rollback().await.unwrap();

    let expired = inspect_expired(&mut tx, &scope).await.unwrap().unwrap();
    assert_eq!(expired.lease, active.lease);
    let recovered = reclaim(&mut tx, &expired).await.unwrap();
    assert_eq!(recovered.receipt, active.receipt);
    assert_ne!(recovered.lease, active.lease);
    assert!(lock_current(&mut tx, &active).await.unwrap().is_none());
    assert!(reclaim(&mut tx, &expired).await.is_none());
    assert_eq!(
        lock_current(&mut tx, &recovered)
            .await
            .unwrap()
            .unwrap()
            .prepared_payload
            .as_ref(),
        Some(&payload)
    );
    assert!(
        !fail_current(&mut tx, &recovered, Failure::Ambiguous)
            .await
            .unwrap()
    );

    // An adjudicated no-op has no Topic or Choice, but retains the validated
    // checkpoint and cost. A later live request cannot create another receipt.
    assert!(settle(&mut tx, &recovered, 0).await.unwrap());
    assert!(claim(&mut tx, &scope).await.is_none());
    let persisted = query(
        "SELECT status, attempts,result_count,cost,prepared_payload,lease_token IS NULL AS released
         FROM public.dream_receipts WHERE id=$1::text::uuid",
    )
    .bind(&active.receipt)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(persisted.get::<&str, _>("status"), "success");
    assert_eq!(persisted.get::<i32, _>("attempts"), 1);
    assert_eq!(persisted.get::<i32, _>("result_count"), 0);
    assert_eq!(persisted.get::<f64, _>("cost"), 0.125);
    assert_eq!(persisted.get::<Value, _>("prepared_payload"), payload);
    assert!(persisted.get::<bool, _>("released"));
    let unchanged: bool = query_scalar(
        "SELECT topic_id IS NULL
         AND NOT EXISTS (SELECT FROM public.conversation_rounds WHERE room_id=message.messenger_room_id)
         AND NOT EXISTS (SELECT FROM public.messenger_interactions WHERE room_id=message.messenger_room_id::text)
         FROM public.messenger_messages message WHERE id=$1::text::uuid",
    )
    .bind(&source)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(unchanged);

    for (scope, failure) in [(&sibling, Failure::Ambiguous), (&other, Failure::Confirmed)] {
        let failed = claim(&mut tx, scope).await.unwrap();
        lock_source(&mut tx, scope).await;
        assert!(fail_current(&mut tx, &failed, failure).await.unwrap());
        assert!(claim(&mut tx, scope).await.is_none());
        let terminal: bool = query_scalar(
            "SELECT status='error' AND attempts=1 AND result_count=0 AND prepared_payload IS NULL
               AND lease_token IS NULL AND last_error IS NOT NULL
             FROM public.dream_receipts WHERE id=$1::text::uuid",
        )
        .bind(&failed.receipt)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert!(terminal);
    }

    tx.rollback().await.unwrap();
}
