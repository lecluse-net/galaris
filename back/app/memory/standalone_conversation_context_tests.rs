use super::*;
use crate::messenger_contact_projection::{self, Observation};
use galaris_database::{Connection, Settings};

const DATABASE: &str = "galaris_memory_context_qualification";

fn settings() -> Settings {
    let raw = std::env::var("GALARIS_CONTEXT_QUALIFICATION_DB")
        .expect("provide settings for the isolated conversation context test database");
    let value: serde_json::Value = serde_json::from_str(&raw).expect("invalid test settings");
    assert_eq!(
        value.get("database").and_then(serde_json::Value::as_str),
        Some(DATABASE)
    );
    serde_json::from_value(value).expect("invalid test settings")
}

fn prepared(outcome: Outcome) -> Preparation {
    let Outcome::Prepared(value) = outcome else {
        panic!("context scope was unexpectedly lost");
    };
    value
}

#[tokio::test]
#[ignore = "requires an isolated, converged synthetic PostgreSQL database"]
async fn supported_scope_never_confuses_initial_contact_with_empty_recall() {
    let settings = settings();
    let mut db = settings
        .connect_for_write("galaris-chat-context-test")
        .await
        .unwrap();
    let mut tx = Connection::begin(&mut db).await.unwrap();
    // Validate the effective production bootstrap flag without changing it.
    let actual: String =
        query_scalar("SELECT value FROM public.params WHERE name='MEMORY_CONTEXT_ENABLED'")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(actual, "true");

    let users: Vec<i32> = query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active) VALUES
         ('chat-context-user@example.invalid','synthetic',true),
         ('chat-context-peer@example.invalid','synthetic',true) RETURNING id",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    let title: i32 = query_scalar(
        "INSERT INTO public.titles (label,gender) VALUES ('Context witness','X') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let agents: Vec<i32> = query_scalar(
        "INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
         VALUES ($1,$3,'Local','Memory','chat-context-local'),
                ($2,$3,'Peer','Memory','chat-context-peer') RETURNING id",
    )
    .bind(users[0])
    .bind(users[1])
    .bind(title)
    .fetch_all(&mut *tx)
    .await
    .unwrap();

    // A real canonical Contact observation, as used by the first native
    // Chat write. Both accounts have the same visible name.
    let name = "Éloïse A Fiction";
    let account = [format!("user:{}", users[0]), format!("user:{}", users[1])];
    let own = messenger_contact_projection::observe(
        &mut tx,
        &settings,
        Observation {
            owner_agent_id: agents[0],
            messaging_id: "internal",
            canonical_user_id: &account[0],
            display_name: name,
            galaris_user_id: Some(users[0]),
        },
    )
    .await
    .unwrap();
    let peer = messenger_contact_projection::observe(
        &mut tx,
        &settings,
        Observation {
            owner_agent_id: agents[1],
            messaging_id: "internal",
            canonical_user_id: &account[1],
            display_name: name,
            galaris_user_id: Some(users[1]),
        },
    )
    .await
    .unwrap();

    let scope = || DirectChat {
        agent: agents[0],
        requester: users[0],
        contact: Some(&own.item_id),
    };
    let live = prepared(prepare(&mut tx, scope()).await.unwrap());
    assert_eq!(live.recall, Recall::PrivateRecallRequired);
    assert_eq!(
        live.contact.as_ref().map(|value| &value.id),
        Some(&own.item_id)
    );
    assert!(live.contact_context.contains(name) && !live.contact_context.contains(&peer.item_id));
    assert!(
        live.system_instructions()
            .contains("<durable-memory-policy>")
    );
    let no_identity = prepared(
        prepare(
            &mut tx,
            DirectChat {
                contact: None,
                ..scope()
            },
        )
        .await
        .unwrap(),
    );
    assert_eq!(no_identity.recall, Recall::ProvenEmpty);
    assert!(no_identity.contact_context.is_empty());
    assert_eq!(
        no_identity.system_instructions(),
        live.system_instructions()
    );
    assert_eq!(
        prepare(
            &mut tx,
            DirectChat {
                contact: Some(&peer.item_id),
                ..scope()
            }
        )
        .await
        .unwrap(),
        Outcome::ScopeLost
    );

    assert!(matches!(
        first_contact_recall(&mut tx, scope(), "Describe one imaginary butterfly.")
            .await
            .unwrap(),
        ContactRecall::Abstained(_)
    ));
    // The true Contact card contains the exact lexeme `a` in its name and
    // `affiche` in its body. A one-letter prefix must not make an unrelated
    // sentence unprovable. An explicit OR with no meaningful prefix still
    // reaches the historical websearch fallback and must not be discarded.
    let pair_with_contact = PreviousReply {
        human: "What is my email address?",
        assistant: "The Contact does not contain an email address.",
    };
    assert!(matches!(
        after_reply_contact_recall(&mut tx, scope(), "Describe a butterfly.", pair_with_contact)
            .await
            .unwrap(),
        ContactRecall::Abstained(_)
    ));
    assert!(matches!(
        after_reply_contact_recall(&mut tx, scope(), "A OR Y", pair_with_contact)
            .await
            .unwrap(),
        ContactRecall::Unsupported
    ));
    let pair = PreviousReply {
        human: "Describe one imaginary butterfly.",
        assistant: "Synthetic previous answer using the word Contact.",
    };
    let follow_up = "What about it?";
    let ContactRecall::Abstained(previous) =
        after_reply_contact_recall(&mut tx, scope(), follow_up, pair)
            .await
            .unwrap()
    else {
        panic!("private recall must ignore the assistant's unsupported Contact claim");
    };
    let ContactRecall::Abstained(changed) = after_reply_contact_recall(
        &mut tx,
        scope(),
        follow_up,
        PreviousReply {
            assistant: "A different provider-delivered answer.",
            ..pair
        },
    )
    .await
    .unwrap() else {
        panic!("changing assistant prose must not convert it into Memory evidence");
    };
    assert_ne!(previous, changed);
    assert!(
        matches!(
            after_topic_refusal_contact_recall(
                &mut tx,
                scope(),
                follow_up,
                pair,
                "The human rejected this Contact.",
            )
            .await
            .unwrap(),
            ContactRecall::Unsupported
        ),
        "the actual refusal is the newest human Memory evidence"
    );
    let ContactRecall::Abstained(after_refusal) =
        after_topic_refusal_contact_recall(&mut tx, scope(), follow_up, pair, "No.")
            .await
            .unwrap()
    else {
        panic!("a plain human acknowledgement must not replace the earlier topic");
    };
    assert_ne!(previous, after_refusal);
    assert!(matches!(
        after_topic_refusal_contact_recall(
            &mut tx,
            scope(),
            "Describe another butterfly.",
            pair,
            "The human rejected this Contact.",
        )
        .await
        .unwrap(),
        ContactRecall::Abstained(_)
    ));
    let old_contact = PreviousReply {
        human: "Discuss the Contact.",
        ..pair
    };
    assert!(
        matches!(
            after_reply_contact_recall(&mut tx, scope(), follow_up, old_contact)
                .await
                .unwrap(),
            ContactRecall::Unsupported
        ),
        "the same anaphora after a human Contact reference must defer recall"
    );
    assert!(
        matches!(
            after_reply_contact_recall(
                &mut tx,
                scope(),
                "Describe another butterfly.",
                old_contact
            )
            .await
            .unwrap(),
            ContactRecall::Abstained(_)
        ),
        "an unrelated question does not import the previous human topic"
    );
    for unsupported in [
        "Contact",
        "What is my email and that report?",
        "What changed this week?",
    ] {
        assert!(matches!(
            first_contact_recall(&mut tx, scope(), unsupported)
                .await
                .unwrap(),
            ContactRecall::Unsupported
        ));
    }

    let question = "What is my email address?";
    let ContactRecall::Selected(selected) = first_contact_recall(&mut tx, scope(), question)
        .await
        .unwrap()
    else {
        panic!("direct contact lookup must select the exact canonical card");
    };
    assert!(
        selected
            .historical_context
            .contains(&format!("uri: memory://{}", own.item_id))
    );
    assert!(!selected.historical_context.contains(&peer.item_id));
    assert!(selected.historical_context.contains("recorded_at="));
    let ContactRecall::Selected(reopened) =
        after_reply_contact_recall(&mut tx, scope(), question, pair)
            .await
            .unwrap()
    else {
        panic!("an exact current contact request is independent of the preceding answer");
    };
    assert_eq!(selected.historical_context, reopened.historical_context);
    assert_ne!(selected.witness, reopened.witness);

    // Unknown existing facts must keep the original richer catalogue outcome.
    let note: String = query_scalar(
        "INSERT INTO public.memory_items (id,owner_agent_id,resource_id,title,content_hash,search_text)
         VALUES(gen_random_uuid(),$1,gen_random_uuid()::text,'Synthetic ordinary note','x','A stored fact')
         RETURNING id::text",
    )
    .bind(agents[0]).fetch_one(&mut *tx).await.unwrap();
    assert!(matches!(
        first_contact_recall(&mut tx, scope(), question)
            .await
            .unwrap(),
        ContactRecall::Unsupported
    ));
    query("DELETE FROM public.memory_items WHERE id=$1::text::uuid")
        .bind(note)
        .execute(&mut *tx)
        .await
        .unwrap();

    let before: i64 =
        query_scalar("SELECT count(*) FROM public.memory_usages WHERE item_id=$1::text::uuid")
            .bind(&own.item_id)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(before, 0);
    let call: String = query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    for _ in 0..2 {
        assert!(selected.record_context_usage(&mut tx, &call).await.unwrap());
    }
    let logged: i64 = query_scalar(
        "SELECT count(*) FROM public.memory_usages
         WHERE item_id=$1::text::uuid AND agent_id=$2 AND access_kind='context' AND query=$3",
    )
    .bind(&own.item_id)
    .bind(agents[0])
    .bind(question)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(logged, 1);
    let access_count: i32 =
        query_scalar("SELECT access_count FROM public.memory_items WHERE id=$1::text::uuid")
            .bind(&own.item_id)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(access_count, 1);
    assert_eq!(
        prepare(
            &mut tx,
            DirectChat {
                requester: users[1],
                ..scope()
            }
        )
        .await
        .unwrap(),
        Outcome::ScopeLost
    );

    // After revocation, the materialized Contact and the round's saved id
    // may still exist. They cannot reconstruct a cleared identity.
    query("DELETE FROM public.memory_contact_identities WHERE contact_item_id=$1::text::uuid")
        .bind(&own.item_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(prepare(&mut tx, scope()).await.unwrap(), Outcome::ScopeLost);
    assert!(matches!(
        first_contact_recall(&mut tx, scope(), question)
            .await
            .unwrap(),
        ContactRecall::ScopeLost
    ));
    assert!(!selected.record_context_usage(&mut tx, &call).await.unwrap());
    assert!(matches!(
        after_reply_contact_recall(&mut tx, scope(), question, pair)
            .await
            .unwrap(),
        ContactRecall::ScopeLost
    ));
    let read_count: i64 = query_scalar(
        "SELECT count(*) FROM public.memory_usages WHERE item_id IN ($1::text::uuid,$2::text::uuid)",
    )
    .bind(&own.item_id)
    .bind(&peer.item_id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(read_count, 1);
    tx.rollback().await.unwrap();
}
