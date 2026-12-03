use super::*;
use crate::{
    standalone_choices as choices, standalone_room_create, standalone_room_write as journal,
    standalone_topic_approval_outbound as topic,
};
use galaris_database::{Connection, Settings, query_scalar};
use serde_json::json;

async fn input(
    tx: &mut Transaction<'_, Postgres>,
    target: &Target,
    contact: &str,
    client: &str,
    text: &str,
) -> String {
    let id = journal::insert_text(
        tx,
        target,
        journal::InboundText {
            client,
            text,
            reply: None,
            language: "en",
            format: None,
            expected_deep: Some(false),
            resource_uris: &[],
        },
        Some(contact),
    )
    .await
    .unwrap()
    .unwrap();
    journal::mark_admitted(tx, target, &id).await.unwrap();
    id
}

#[tokio::test]
#[ignore = "requires a disposable converged PostgreSQL database"]
async fn contact_history_refuses_any_divergence_from_the_journal_cursor() {
    assert_eq!(
        std::env::var("POSTGRES_DB").as_deref(),
        Ok("galaris_memory_context_qualification")
    );
    assert_eq!(std::env::var("POSTGRES_HOST").as_deref(), Ok("127.0.0.1"));
    let settings = Settings::from_environment().unwrap();
    let mut pg = settings
        .connect_for_write("galaris-contact-history-qualification")
        .await
        .unwrap();
    let mut tx = pg.begin().await.unwrap();
    let owner: i32 = query_scalar(
        "INSERT INTO public.users (email,display_name,hashed_password,is_active)
         VALUES ('contact-history-owner@example.invalid','Synthetic History Owner','synthetic',true)
         RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let agent: i32 = query_scalar(
        "WITH title AS (INSERT INTO public.titles (label,gender) VALUES ('Contact history fixture','X') RETURNING id)
         INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
         SELECT $1,id,'Synthetic','History','chat-history-fixture' FROM title RETURNING id",
    )
    .bind(owner)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    query(
        "INSERT INTO public.connections (service_id,agent_id,active)
         SELECT id,$1,true FROM public.services WHERE code='chat'",
    )
    .bind(agent)
    .execute(&mut *tx)
    .await
    .unwrap();
    let room = standalone_room_create::create(&mut tx, owner, agent, Some("Current"), None, false)
        .await
        .unwrap()
        .unwrap();
    let other_room =
        standalone_room_create::create(&mut tx, owner, agent, Some("Other"), None, false)
            .await
            .unwrap()
            .unwrap();
    let target = journal::lock_target(&mut tx, owner, &room)
        .await
        .unwrap()
        .unwrap();
    let other = journal::lock_target(&mut tx, owner, &other_room)
        .await
        .unwrap()
        .unwrap();
    let contact = journal::observe_contact(&mut tx, &target, &settings)
        .await
        .unwrap()
        .unwrap();
    let first = input(
        &mut tx,
        &target,
        &contact,
        "history-first",
        "Describe a butterfly.",
    )
    .await;
    let opening = prove(&mut tx, &target, &first, &contact)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(opening.anchor.id, first);
    assert_eq!(opening.contact, contact);
    assert_eq!(opening.anchor.text, "Describe a butterfly.");
    assert!(matches!(opening.prior, Prior::Opening));
    assert!(
        prove(&mut tx, &other, &first, &contact)
            .await
            .unwrap()
            .is_none()
    );

    let round: String = query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    journal::stage_round_reply(
        &mut tx,
        &target,
        &round,
        "history-first",
        "Its wings are orange.",
    )
    .await
    .unwrap();
    // Hold the exact Reply row in a committed-looking contact scope while
    // its actual journal flag still excludes it. The owner must not accept it.
    let reply: String = query_scalar(
        "UPDATE public.messenger_messages SET contact_memory_item_id=$1::text::uuid,
             created_at=clock_timestamp()
         WHERE messenger_room_id=$2::text::uuid AND metadata->>'conversation_round_id'=$3
         RETURNING id::text",
    )
    .bind(&contact)
    .bind(&room)
    .bind(&round)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let second = input(
        &mut tx,
        &target,
        &contact,
        "history-second",
        "What about its wings?",
    )
    .await;
    assert!(
        prove(&mut tx, &target, &second, &contact)
            .await
            .unwrap()
            .is_none()
    );

    // Same timestamp exercises the actual journal-position tie breaker.
    query(
        "UPDATE public.messenger_messages SET metadata=metadata-'conversation_output_pending',
             created_at=(SELECT created_at FROM public.messenger_messages WHERE id=$2::text::uuid)
         WHERE id=$1::text::uuid",
    )
    .bind(&reply)
    .bind(&second)
    .execute(&mut *tx)
    .await
    .unwrap();
    let qualified = prove(&mut tx, &target, &second, &contact)
        .await
        .unwrap()
        .unwrap();
    let Prior::OneReply {
        human,
        assistant,
        source_round,
        topic_refusal,
    } = qualified.prior
    else {
        panic!("one committed pair remains in the historical Contact window");
    };
    assert_eq!(
        (human.id.as_str(), human.text.as_str()),
        (first.as_str(), "Describe a butterfly.")
    );
    assert_eq!(
        (assistant.id.as_str(), assistant.text.as_str()),
        (reply.as_str(), "Its wings are orange.")
    );
    assert_eq!(source_round, round);
    assert!(topic_refusal.is_none());

    let later = input(
        &mut tx,
        &other,
        &contact,
        "history-other-room",
        "Do not project this room.",
    )
    .await;
    assert!(
        prove(&mut tx, &target, &second, &contact)
            .await
            .unwrap()
            .is_some()
    );
    // Historical timestamp takes priority over insertion/journal order.
    query(
        "UPDATE public.messenger_messages
         SET created_at=(SELECT created_at-interval '1 second' FROM public.messenger_messages WHERE id=$2::text::uuid)
         WHERE id=$1::text::uuid",
    )
    .bind(&later).bind(&first).execute(&mut *tx).await.unwrap();
    assert!(
        prove(&mut tx, &target, &second, &contact)
            .await
            .unwrap()
            .is_none()
    );
    query(
        "UPDATE public.messenger_messages SET deleted_at=clock_timestamp() WHERE id=$1::text::uuid",
    )
    .bind(&later)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(
        prove(&mut tx, &target, &second, &contact)
            .await
            .unwrap()
            .is_some()
    );

    // Even a non-admitted external journal row participates in the legacy
    // Contact session if it is live and before the cursor.
    let foreign: String = query_scalar(
        "WITH other AS (
           INSERT INTO public.connections (service_id,agent_id,active,singleton_key)
           VALUES ($1,$2,true,NULL) RETURNING id
         )
         INSERT INTO public.messenger_messages
             (id,connection_id,platform,remote_message_id,direction,contact_memory_item_id,text,status,created_at)
         SELECT gen_random_uuid(),id,'fixture-bridge','unrelated-contact-post','inbound',$3::text::uuid,
                'Do not project this connection.','received',
                (SELECT created_at-interval '2 seconds' FROM public.messenger_messages WHERE id=$4::text::uuid)
         FROM other RETURNING id::text",
    )
    .bind(target.service).bind(target.agent).bind(&contact).bind(&first)
    .fetch_one(&mut *tx).await.unwrap();
    assert!(
        prove(&mut tx, &target, &second, &contact)
            .await
            .unwrap()
            .is_none()
    );
    query(
        "UPDATE public.messenger_messages SET deleted_at=clock_timestamp() WHERE id=$1::text::uuid",
    )
    .bind(&foreign)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(
        prove(&mut tx, &target, &second, &contact)
            .await
            .unwrap()
            .is_some()
    );

    let payload = json!({"decision":{"action":"create","title":"Synthetic butterflies"}});
    let state = query(
        "INSERT INTO public.dream_receipts (
            id,mechanism_key,subject_kind,subject_id,lease_token,lease_owner,lease_expires_at,prepared_payload)
         VALUES(gen_random_uuid(),'topic.classify_message','message',$1,gen_random_uuid(),'synthetic-unit',
                clock_timestamp()+interval '1 minute',$2) RETURNING id::text,lease_token::text",
    )
    .bind(&first).bind(&payload).fetch_one(&mut *tx).await.unwrap();
    let staged = topic::stage(
        &mut tx,
        &target,
        topic::Prompt {
            receipt: state.get("id"),
            lease: state.get("lease_token"),
            source: &first,
            title: "Synthetic Topic proposal",
            body: "Synthetic animal context.",
            language: "en",
            create_label: "Create",
            reject_label: "Reject",
            payload: &payload,
        },
        |_| "The private Topic proposal is not Contact history.".into(),
    )
    .await
    .unwrap()
    .unwrap();
    query("UPDATE public.dream_receipts SET status='success',lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL
           WHERE id=$1::text::uuid")
        .bind(state.get::<&str, _>("id")).execute(&mut *tx).await.unwrap();
    let choice = choices::load(&mut tx, owner, &room, &staged.choice, true)
        .await
        .unwrap()
        .unwrap();
    let option = choice
        .snapshot
        .options
        .iter()
        .find(|item| item.id == "reject")
        .unwrap();
    choices::finish_answer(
        &mut tx,
        &settings,
        &target,
        &choice,
        option,
        "Human rejected the Topic.",
    )
    .await
    .unwrap();
    let answer: String = query_scalar(
        "UPDATE public.messenger_messages SET created_at=clock_timestamp()
         WHERE remote_message_id=$1 AND messenger_room_id=$2::text::uuid RETURNING id::text",
    )
    .bind(format!("interaction:{}:answer", staged.choice))
    .bind(&room)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    query(
        "UPDATE public.messenger_messages SET created_at=clock_timestamp() WHERE id=$1::text::uuid",
    )
    .bind(&second)
    .execute(&mut *tx)
    .await
    .unwrap();
    let decided = prove(&mut tx, &target, &second, &contact)
        .await
        .unwrap()
        .unwrap();
    let Prior::OneReply {
        topic_refusal: Some(refusal),
        ..
    } = decided.prior
    else {
        panic!("the human response to the Topic proposal is part of Contact history");
    };
    assert_eq!(refusal.choice, staged.choice);
    assert_eq!(refusal.prompt, staged.message);
    assert_eq!(refusal.answer.id, answer);
    assert_eq!(refusal.answer.text, "Human rejected the Topic.");
    query("UPDATE public.messenger_interactions SET resolution=resolution||'{\"option_id\":\"create\"}'::jsonb
           WHERE id=$1::text::uuid")
        .bind(&staged.choice).execute(&mut *tx).await.unwrap();
    assert!(
        prove(&mut tx, &target, &second, &contact)
            .await
            .unwrap()
            .is_none()
    );
    query("UPDATE public.messenger_interactions SET resolution=resolution||'{\"option_id\":\"reject\"}'::jsonb
           WHERE id=$1::text::uuid")
        .bind(&staged.choice).execute(&mut *tx).await.unwrap();
    query("UPDATE public.params SET value='2' WHERE name='MESSENGER_SESSION_MAX_MESSAGES'")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(
        prove(&mut tx, &target, &second, &contact)
            .await
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        prove(&mut tx, &target, &first, &contact)
            .await
            .unwrap()
            .unwrap()
            .prior,
        Prior::Opening
    ));
    tx.rollback().await.unwrap();
}
