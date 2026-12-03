use super::*;
use crate::conversation_capture_obligation::{self as obligation, LiveText, Obligation, Phase};
use galaris_database::{Acquire, Connection, PgConnection, Settings, query_scalar};
use serde_json::json;

const DATABASE: &str = "galaris_dream_capture_qualification";

fn settings() -> Settings {
    let raw = std::env::var("GALARIS_DREAM_CAPTURE_QUALIFICATION_DB")
        .expect("provide settings for the isolated Dream capture qualification database");
    let value: Value = serde_json::from_str(&raw).expect("invalid test settings");
    assert_eq!(
        value.get("database").and_then(Value::as_str),
        Some(DATABASE)
    );
    serde_json::from_value(value).expect("invalid test settings")
}

async fn fixture(db: &mut PgConnection) -> (String, i32, String, String) {
    let row = query(
        "WITH account AS (
           INSERT INTO public.users (email,hashed_password,is_active)
           VALUES ('dream-capture@example.invalid','synthetic',true) RETURNING id
         ), label AS (
           INSERT INTO public.titles (label,gender) VALUES ('Dream receipt witness','X') RETURNING id
         ), agent AS (
           INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
           SELECT account.id,label.id,'Dream','Fixture','dream-capture-witness' FROM account,label RETURNING id
         ), connection AS (
           INSERT INTO public.connections (service_id,agent_id,active)
           SELECT service.id,agent.id,true FROM public.services service,agent WHERE service.code='chat'
           RETURNING id,agent_id,service_id
         ), room AS (
           INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
           SELECT gen_random_uuid(),id,'dream-capture-fixture','Synthetic direct chat','direct','text'
           FROM connection RETURNING id
         ), human AS (
           INSERT INTO public.messenger_users(id,service_id,galaris_user_id,external_id,display_name)
           SELECT gen_random_uuid(),connection.service_id,account.id,'user:'||account.id::text,'Capture Test Human'
           FROM account,connection RETURNING id
         ), room_owner AS (
           INSERT INTO public.messenger_room_users(room_id,user_id,role)
           SELECT room.id,human.id,'owner' FROM room,human
         ), topic AS (
           INSERT INTO public.topics(id,title) VALUES(gen_random_uuid(),'Synthetic Workshop') RETURNING id
         ), contact AS (
           INSERT INTO public.memory_items
               (id,owner_agent_id,resource_id,title,content_hash,source_managed,managed_source_kind,managed_source_ref,read_only)
           SELECT gen_random_uuid(),id,gen_random_uuid()::text,'Capture Test Contact','fixture',true,
                  'messenger_contact','synthetic-dream-capture:' || id,true
           FROM agent RETURNING id
         ), identity AS (
           INSERT INTO public.memory_contact_identities
               (id,owner_agent_id,contact_item_id,identity_kind,namespace,external_id,galaris_user_id)
           SELECT gen_random_uuid(),agent.id,contact.id,'galaris_user','galaris',account.id::text,account.id
           FROM agent,contact,account
         ), round AS (
           INSERT INTO public.conversation_rounds (id,room_id,topic_id,contact_memory_item_id,
                   requester_user_id,status,delivery_state,finished_at)
           SELECT gen_random_uuid(),room.id,topic.id,contact.id,account.id,
                  'SUCCEEDED','DELIVERED',statement_timestamp()
           FROM room,topic,contact,account RETURNING id
         ), input AS (
           INSERT INTO public.messenger_messages
                  (id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id,
                   messenger_user_id,sender_messenger_user_id,requester_user_id,topic_id,contact_memory_item_id,text,status)
           SELECT gen_random_uuid(),connection.id,connection.service_id,'internal','capture-request','inbound',room.id,
                  human.id,human.id,account.id,topic.id,contact.id,'Please remember my workshop gloves are indigo.','admitted'
           FROM connection,room,human,account,topic,contact RETURNING id
         ), output AS (
           INSERT INTO public.messenger_messages
                  (id,connection_id,platform,remote_message_id,direction,messenger_room_id,
                   topic_id,contact_memory_item_id,text,status,metadata)
           SELECT gen_random_uuid(),connection.id,'internal','capture-reply','outbound',room.id,
                  topic.id,contact.id,'Noted.','accepted',jsonb_build_object('conversation_round_id',round.id)
           FROM connection,room,topic,contact,round RETURNING id
         ), links AS (
           INSERT INTO public.conversation_round_messages(round_id,message_id,role,sequence,response_sequence,consumed_at)
           SELECT round.id,input.id,'input',1,NULL::integer,statement_timestamp() FROM round,input
           UNION ALL SELECT round.id,output.id,'output',1,1,NULL::timestamptz FROM round,output
         )
         SELECT round.id::text,agent.id AS agent,input.id::text AS input,output.id::text AS output
         FROM round,agent,input,output",
    )
    .fetch_one(db)
    .await
    .unwrap();
    (
        row.get("id"),
        row.get("agent"),
        row.get("input"),
        row.get("output"),
    )
}

async fn claim(db: &mut Transaction<'_, Postgres>, round_id: &str, agent: i32) -> Option<Claim> {
    claim_classified_text(
        db,
        CaptureScope {
            round_id,
            owner_agent_id: agent,
        },
        LeasePolicy {
            worker: "qualification:worker",
            seconds: 600,
            max_attempts: 5,
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "requires an isolated, converged synthetic PostgreSQL database"]
async fn reserves_only_eligible_round_and_reuses_the_historical_receipt_after_crash() {
    let settings = settings();
    let mut db = settings
        .connect_for_write("galaris-dream-claim-test")
        .await
        .unwrap();
    let mut rival = settings
        .connect_for_write("galaris-dream-rival-test")
        .await
        .unwrap();
    let (round, agent, input, output) = fixture(&mut db).await;

    let mut tx = Connection::begin(&mut db).await.unwrap();
    let flags: Vec<String> = query_scalar(
        "SELECT value FROM public.params WHERE name IN ('DREAM_ENABLED','MEMORY_CAPTURE_ENABLED')",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(flags, ["true", "true"]);
    let owner = query("SELECT room_id::text,requester_user_id,topic_id::text FROM public.conversation_rounds WHERE id=$1::text::uuid")
        .bind(&round).fetch_one(&mut *tx).await.unwrap();
    let room: &str = owner.get("room_id");
    let requester: i32 = owner.get("requester_user_id");
    let topic: &str = owner.get("topic_id");
    let scope = |phase| LiveText {
        round: &round,
        room,
        anchor: &input,
        agent,
        requester,
        phase,
    };
    assert_eq!(
        obligation::live_text(&mut tx, scope(Phase::Published))
            .await
            .unwrap(),
        Obligation::Required
    );
    assert_eq!(
        obligation::live_text(&mut tx, scope(Phase::BeforeDelivery))
            .await
            .unwrap(),
        Obligation::Unproven
    );

    // Classification can be approved after a first reply. With the two
    // bootstrap flags untouched and all three Topic pointers null, neither
    // admission nor terminal publication creates an extraction receipt.
    let mut unclassified = Acquire::begin(&mut tx).await.unwrap();
    query("UPDATE public.conversation_rounds SET topic_id=NULL WHERE id=$1::text::uuid")
        .bind(&round)
        .execute(&mut *unclassified)
        .await
        .unwrap();
    query("UPDATE public.messenger_messages SET topic_id=NULL WHERE id=ANY($1::text[]::uuid[])")
        .bind([&input[..], &output[..]].as_slice())
        .execute(&mut *unclassified)
        .await
        .unwrap();
    assert_eq!(
        obligation::live_text(&mut unclassified, scope(Phase::Published))
            .await
            .unwrap(),
        Obligation::Ineligible
    );
    assert!(claim(&mut unclassified, &round, agent).await.is_none());
    assert_eq!(
        obligation::live_text(
            &mut unclassified,
            LiveText {
                requester: requester + 1,
                ..scope(Phase::Published)
            }
        )
        .await
        .unwrap(),
        Obligation::Unproven
    );

    let mut before_delivery = Acquire::begin(&mut unclassified).await.unwrap();
    query("UPDATE public.conversation_rounds SET status='FROZEN',delivery_state='PENDING',finished_at=NULL WHERE id=$1::text::uuid")
        .bind(&round).execute(&mut *before_delivery).await.unwrap();
    query("UPDATE public.conversation_round_messages SET consumed_at=NULL WHERE round_id=$1::text::uuid AND role='input'")
        .bind(&round).execute(&mut *before_delivery).await.unwrap();
    assert_eq!(
        obligation::live_text(&mut before_delivery, scope(Phase::BeforeDelivery))
            .await
            .unwrap(),
        Obligation::Ineligible
    );
    query("UPDATE public.messenger_rooms SET topic_id=$2::text::uuid WHERE id=$1::text::uuid")
        .bind(room)
        .bind(topic)
        .execute(&mut *before_delivery)
        .await
        .unwrap();
    assert_eq!(
        obligation::live_text(&mut before_delivery, scope(Phase::BeforeDelivery))
            .await
            .unwrap(),
        Obligation::Unproven
    );
    before_delivery.rollback().await.unwrap();

    // Simulate the Topic owner's one transaction assigning the same Topic
    // to the already committed round and both linked journal messages.
    query("UPDATE public.messenger_messages SET topic_id=$2::text::uuid WHERE id=ANY($1::text[]::uuid[])")
        .bind([&input[..], &output[..]].as_slice()).bind(topic).execute(&mut *unclassified).await.unwrap();
    query("UPDATE public.conversation_rounds SET topic_id=$2::text::uuid WHERE id=$1::text::uuid")
        .bind(&round)
        .bind(topic)
        .execute(&mut *unclassified)
        .await
        .unwrap();
    assert_eq!(
        obligation::live_text(&mut unclassified, scope(Phase::Published))
            .await
            .unwrap(),
        Obligation::Required
    );
    let now_eligible = claim(&mut unclassified, &round, agent).await.unwrap();
    assert_eq!(now_eligible.subject_id, round);
    unclassified.rollback().await.unwrap();

    assert!(claim(&mut tx, &round, agent + 1).await.is_none());
    for sql in [
        "UPDATE public.params SET value='false' WHERE name='MEMORY_CAPTURE_ENABLED' AND $1::text::uuid IS NOT NULL",
        "UPDATE public.conversation_rounds SET topic_id=NULL WHERE id=$1::text::uuid",
        "UPDATE public.conversation_rounds SET status='RUNNING' WHERE id=$1::text::uuid",
        "UPDATE public.conversation_rounds SET delivery_state='SENDING' WHERE id=$1::text::uuid",
        "UPDATE public.conversation_rounds SET contact_memory_item_id=NULL WHERE id=$1::text::uuid",
        "UPDATE public.connections SET active=false WHERE id=(
           SELECT room.connection_id FROM public.messenger_rooms room
           JOIN public.conversation_rounds r ON r.room_id=room.id WHERE r.id=$1::text::uuid)",
        "UPDATE public.messenger_messages SET metadata=metadata || '{\"conversation_audio_transcripts\":{}}'
         WHERE id=(SELECT message_id FROM public.conversation_round_messages WHERE round_id=$1::text::uuid AND role='input')",
        "UPDATE public.messenger_messages SET metadata=metadata || '{\"conversation_output_pending\":true}'
         WHERE id=(SELECT message_id FROM public.conversation_round_messages WHERE round_id=$1::text::uuid AND role='output')",
    ] {
        let mut change = Acquire::begin(&mut tx).await.unwrap();
        query(sql).bind(&round).execute(&mut *change).await.unwrap();
        assert!(claim(&mut change, &round, agent).await.is_none(), "{sql}");
        change.rollback().await.unwrap();
    }

    // Historical context is not plain-text evidence when one of the selected
    // five messages carries media, even when today's input has none.
    let mut history = Acquire::begin(&mut tx).await.unwrap();
    query(
        "INSERT INTO public.messenger_messages
            (id,connection_id,platform,remote_message_id,direction,messenger_room_id,text,metadata,created_at)
         SELECT gen_random_uuid(),connection_id,'internal','earlier-audio','inbound',messenger_room_id,
            '', '{\"conversation_audio_transcripts\":{}}', created_at - interval '1 second'
         FROM public.messenger_messages WHERE id=$1::text::uuid",
    )
    .bind(&input).execute(&mut *history).await.unwrap();
    assert!(claim(&mut history, &round, agent).await.is_none());
    history.rollback().await.unwrap();

    let first = claim(&mut tx, &round, agent).await.unwrap();
    assert_eq!(first.subject_id, round);
    assert_eq!(first.attempts, 1);
    assert!(first.prepared_payload.is_none());
    let mut concurrent = Connection::begin(&mut rival).await.unwrap();
    assert!(claim(&mut concurrent, &round, agent).await.is_none());
    concurrent.rollback().await.unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(
        query_scalar::<_, i64>(
            "SELECT count(*) FROM public.dream_receipts WHERE mechanism_key=$1 AND subject_id=$2",
        )
        .bind(MECHANISM)
        .bind(&round)
        .fetch_one(&mut db)
        .await
        .unwrap(),
        0
    );

    let mut tx = Connection::begin(&mut db).await.unwrap();
    let admitted = claim(&mut tx, &round, agent).await.unwrap();
    assert_ne!(admitted.receipt_id, first.receipt_id);
    tx.commit().await.unwrap();
    let mut concurrent = Connection::begin(&mut rival).await.unwrap();
    assert!(claim(&mut concurrent, &round, agent).await.is_none());
    concurrent.rollback().await.unwrap();

    let prepared = json!({"decision":{"operations":[{"action":"CREATE","evidence_refs":[format!("{input}:written")]}]}});
    let mut tx = Connection::begin(&mut db).await.unwrap();
    query("UPDATE public.dream_receipts SET lease_expires_at = statement_timestamp() - interval '1 second',
            prepared_payload=$2, cost=0.25, last_error='interrupted' WHERE id=$1::text::uuid")
        .bind(&admitted.receipt_id).bind(&prepared).execute(&mut *tx).await.unwrap();
    let resumed = claim(&mut tx, &round, agent).await.unwrap();
    assert_eq!(resumed.receipt_id, admitted.receipt_id);
    assert_ne!(resumed.lease_token, admitted.lease_token);
    assert_eq!(resumed.attempts, 2);
    assert_eq!(resumed.prepared_payload, Some(prepared.clone()));

    // Neither delayed work nor exhausted attempts may seize a fresh lease.
    for (attempts, delay) in [(2, 60), (5, -1)] {
        let mut change = Acquire::begin(&mut tx).await.unwrap();
        query(
            "UPDATE public.dream_receipts SET status='retry', attempts=$2,
                available_at=statement_timestamp() + $3::integer * interval '1 second'
                WHERE id=$1::text::uuid",
        )
        .bind(&admitted.receipt_id)
        .bind(attempts)
        .bind(delay)
        .execute(&mut *change)
        .await
        .unwrap();
        assert!(claim(&mut change, &round, agent).await.is_none());
        change.rollback().await.unwrap();
    }

    // A historical success without a matching application must be replayed
    // from its checkpoint, not sent to the provider again.
    query("UPDATE public.dream_receipts SET status='success', attempts=5, result_count=7 WHERE id=$1::text::uuid")
        .bind(&admitted.receipt_id).execute(&mut *tx).await.unwrap();
    let replayed = claim(&mut tx, &round, agent).await.unwrap();
    assert_eq!(replayed.receipt_id, admitted.receipt_id);
    assert_ne!(replayed.lease_token, resumed.lease_token);
    assert_eq!(replayed.attempts, 1);
    assert_eq!(replayed.prepared_payload, Some(prepared));
    let row = query("SELECT cost,result_count FROM public.dream_receipts WHERE id=$1::text::uuid")
        .bind(&admitted.receipt_id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(row.get::<f64, _>("cost"), 0.25);
    assert_eq!(row.get::<i32, _>("result_count"), 0);

    query(
        "UPDATE public.dream_receipts SET status='success',
            prepared_payload=prepared_payload || '{\"application\":{\"operations\":[{}]}}'::jsonb
            WHERE id=$1::text::uuid",
    )
    .bind(&admitted.receipt_id)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(claim(&mut tx, &round, agent).await.is_none());
    // The observer has never rewritten source messages or acquired Memory.
    assert_eq!(
        query_scalar::<_, String>(
            "SELECT text FROM public.messenger_messages WHERE id=$1::text::uuid"
        )
        .bind(&output)
        .fetch_one(&mut *tx)
        .await
        .unwrap(),
        "Noted."
    );
    assert_eq!(
        query_scalar::<_, i64>("SELECT count(*) FROM public.memory_items WHERE owner_agent_id=$1")
            .bind(agent)
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
        1
    );
    tx.rollback().await.unwrap();
}
