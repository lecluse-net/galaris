use super::*;
use crate::{app::memory::recall_fixture as recall, core::crypto::Encryption};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_conversation_memory_search_rechecks_settings_and_grants()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{app::memory::round_context, core::params::set_value_if_changed};

    let pool = test_pool().await;
    let room = Room::create(&pool, "https://example.invalid").await;
    let round = room.round(&pool).await.round_id;
    let mut tx = pool.begin().await?;
    let (agent, user) = (room.agent_id, room.requester);
    let (_, item) = recall::seed(&mut tx, room.provider_id, room.model_id, agent).await?;
    let query = "Quartzpetal";
    let context = round_context::recall(&mut tx, agent, user, round, query, None).await?;
    assert_eq!(context.trace["retrieval_mode"], "lexical", "{}", context.trace);
    assert_eq!(context.trace["memory_ids"], json!([item]));
    assert!(context.prompt.contains(query));

    set_value_if_changed(&mut tx, "MEMORY_CONTEXT_ENABLED", "false").await?;
    assert!(round_context::semantic_query(&mut tx, agent, user, round, query).await.is_none());
    let disabled = round_context::recall(&mut tx, agent, user, round, query, None).await?;
    assert!(disabled.prompt.is_empty());
    assert_eq!(disabled.trace, json!({"enabled":false}));

    set_value_if_changed(&mut tx, "MEMORY_CONTEXT_ENABLED", "true").await?;
    sqlx::query("DELETE FROM role_privileges p USING assignments a, privileges grant_type
        WHERE p.role_id=a.role_id AND a.user_id=$1 AND grant_type.id=p.privilege_id
          AND grant_type.code='MEMORY_ACCESS'")
        .bind(user).execute(&mut *tx).await?;
    let denied = round_context::recall(&mut tx, agent, user, round, query, None).await?;
    assert!(denied.prompt.is_empty());
    assert_eq!(denied.trace, json!({"enabled":false}));
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_conversation_memory_search_keeps_private_results_bound_to_the_round()
-> Result<(), Box<dyn std::error::Error>> {
    Box::pin(exercise(false, false)).await
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_conversation_memory_search_transcribed_round_resolves_the_live_contact()
-> Result<(), Box<dyn std::error::Error>> {
    Box::pin(exercise(false, true)).await
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_conversation_memory_search_requires_live_deep_contact()
-> Result<(), Box<dyn std::error::Error>> {
    Box::pin(exercise(true, false)).await
}

async fn exercise(deep: bool, voice: bool) -> Result<(), Box<dyn std::error::Error>> {
    crate::core::tls::install_default();
    let pool = test_pool().await;
    let store = InferenceStore::new(pool.clone());
    let key = Encryption::from_master_key(Some("synthetic recall fixture encryption key"), false)?;
    let (endpoint, count, server) = recall::server().await?;
    let room = Room::create(&pool, &endpoint).await;
    let (claim, anchor) = if deep {
        let (claim, anchor) = room.deep(&pool, DeepDriver::Internal).await;
        (OriginClaim::Deep(claim), Some(anchor))
    } else {
        (OriginClaim::Round(room.round(&pool).await), None)
    };
    let mut tx = pool.begin().await?;
    let budget = json!({"tool_call_limit":4,"tool_calls_used":0});
    sqlx::query(
        "UPDATE llm_providers SET api_key='synthetic-key',max_concurrent_calls=1 WHERE id=$1",
    )
    .bind(room.provider_id)
    .execute(&mut *tx)
    .await?;
    let (previous, item) =
        recall::seed(&mut tx, room.provider_id, room.model_id, room.agent_id).await?;
    let contact = Uuid::new_v4();
    sqlx::query("WITH projection AS (
        INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content_hash,
            source_managed,managed_source_kind,managed_source_ref,read_only)
        VALUES($1,$2,$1::uuid::text,repeat('a',64),true,'messenger_contact',$1::uuid::text,true) RETURNING id)
        INSERT INTO public.memory_contact_identities
        (id,owner_agent_id,contact_item_id,identity_kind,namespace,external_id,galaris_user_id)
        SELECT gen_random_uuid(),$2,id,'galaris_user','galaris',$3::integer::text,$3 FROM projection")
        .bind(contact).bind(room.agent_id).bind(room.requester).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.memory_contact_items(id,owner_agent_id,contact_item_id,item_id,source_kind,source_ref)
        VALUES(gen_random_uuid(),$1,$2,$3,'synthetic','test')")
        .bind(room.agent_id).bind(contact).bind(item).execute(&mut *tx).await?;
    let (id, table, run, expected) = match &claim {
        OriginClaim::Round(round) => {
            sqlx::query("UPDATE conversation_round_attempts SET worker_id=$3,inference_admission=inference_admission||$2 WHERE id=$1")
                .bind(round.attempt_id).bind(budget).bind(NATIVE_TEXT_WORKER).execute(&mut *tx).await?;
            let mut request = room.request(round.origin(), round.round_id, "conversation.text");
            if voice {
                let message = native_input_ids(&mut tx, round).await?[0];
                crate::app::messenger::native_input::mark_voice_input(&mut tx, message, Uuid::new_v4()).await?;
                request.prompt = "Describe the specimen.".into();
            } else {
                sqlx::query("UPDATE public.conversation_rounds SET contact_memory_item_id=$2 WHERE id=$1")
                    .bind(round.round_id).bind(contact).execute(&mut *tx).await?;
                request.prompt = "Which specimen?".into();
            }
            sqlx::query("UPDATE messenger_messages SET text=$2 WHERE id IN
                (SELECT message_id FROM conversation_round_messages WHERE round_id=$1)")
                .bind(round.round_id).bind(&request.prompt).execute(&mut *tx).await?;
            let id = enqueue_round(&mut tx, &store, round.clone(), &request).await?;
            (
                id,
                "conversation_round_attempts",
                round.attempt_id,
                json!(round),
            )
        }
        OriginClaim::Deep(submission) => {
            let origin = crate::app::memory::FileOrigin::Deep(submission.submission_id);
            assert!(matches!(
                origin.contact(&mut tx, room.agent_id, room.requester).await,
                Err(InferenceError::Forbidden)
            ));
            sqlx::query("UPDATE deep_submissions SET inference_admission=inference_admission||$2 WHERE id=$1")
                .bind(submission.submission_id).bind(budget).execute(&mut *tx).await?;
            sqlx::query("UPDATE messenger_messages SET contact_memory_item_id=$2 WHERE id=$1")
                .bind(anchor)
                .bind(contact)
                .execute(&mut *tx)
                .await?;
            assert_eq!(
                origin
                    .contact(&mut tx, room.agent_id, room.requester)
                    .await?,
                Some(contact)
            );
            use sqlx::Acquire;
            let mut probe = tx.begin().await?;
            let args = json!({"uri":format!("memory://{item}")});
            crate::app::memory::read_file(
                &mut probe,
                room.requester,
                room.agent_id,
                origin,
                "file_info",
                args.clone(),
                false,
            )
            .await?;
            sqlx::query("DELETE FROM memory_contact_identities WHERE contact_item_id=$1")
                .bind(contact)
                .execute(&mut *probe)
                .await?;
            assert!(matches!(
                crate::app::memory::read_file(
                    &mut probe,
                    room.requester,
                    room.agent_id,
                    origin,
                    "file_info",
                    args,
                    false
                )
                .await,
                Err(InferenceError::Forbidden)
            ));
            probe.rollback().await?;
            let request = room.request(
                submission.origin(),
                submission.submission_id,
                "conversation.deep",
            );
            let id = enqueue_deep(&mut tx, &store, submission.clone(), &request).await?;
            (
                id,
                "deep_submissions",
                submission.submission_id,
                json!(submission),
            )
        }
    };
    tx.commit().await?;
    let result = tokio::time::timeout(
        Duration::from_secs(30),
        Box::pin(worker::execute(
            id,
            &store,
            &pool,
            Some(&key),
            &CancellationToken::new(),
        )),
    )
    .await;
    server.abort();
    sqlx::query("UPDATE params SET value=$1 WHERE name='llm_profile_id'")
        .bind(previous)
        .execute(&pool)
        .await?;
    result??;
    let mut tx = pool.begin().await?;
    let snapshot = store.read_in(&mut tx, id).await?;
    assert_eq!(
        snapshot.status,
        InferenceState::Completed,
        "{:?}",
        snapshot.attempts
    );
    let admission: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT inference_admission FROM {table} WHERE id=$1"
    )))
    .bind(run)
    .fetch_one(&mut *tx)
    .await?;
    if let OriginClaim::Round(round) = &claim {
        let mut detail: Value = sqlx::query_scalar("SELECT execution_result FROM conversation_rounds WHERE id=$1")
            .bind(round.round_id).fetch_one(&mut *tx).await?;
        projection::hydrate(&mut tx, round.round_id, &mut detail).await?;
        let trace = &detail["metadata"]["memory_context"];
        assert_eq!(trace["memory_ids"], json!([item]), "{trace}");
        assert_eq!(trace["count"], 1);
        assert_eq!(trace["retrieval_mode"], "hybrid");
        assert!(!trace.to_string().contains("Quartzpetal"));
        if voice {
            assert_eq!(admission["tool_calls_used"], 0);
            assert_eq!(count.load(Ordering::SeqCst), 1);
            return Ok(());
        }
        crate::app::conversation::activity::receipts::attach(&mut tx, round.round_id, &mut detail).await?;
        let searches = detail["metadata"]["memory_operations"].as_object().unwrap();
        assert_eq!(searches.len(), 3);
        assert!(searches.values().any(|ids| ids == &json!([item])));
        for operation in searches.keys() {
            assert!(detail["messages"].as_array().unwrap().iter().any(|msg|
                msg["tool_name"] == "file_search" && msg["tool_call_external_id"].as_str() == Some(operation.as_str())
            ));
        }
    }
    assert_eq!(admission["tool_calls_used"], 4);
    assert_eq!(admission["native_directory"].is_object(), !deep);
    let sealed = directory::sealed_record(id, &admission["native_directory"]).await?;
    let directory::Directory(saved, user, reads, _): directory::Directory<Value> =
        serde_json::from_str(&key.decrypt(&sealed)?)?;
    assert_eq!(saved, expected);
    assert_eq!(user, room.requester);
    assert_eq!(reads.iter().filter(|r| r.memory_query.is_some()).count(), 3);
    // Both text calls share the first vector. The explicit batch embeds once.
    assert_eq!(count.load(Ordering::SeqCst), if deep { 1 } else { 2 });
    if let OriginClaim::Deep(submission) = claim {
        let context = crate::app::conversation::mcp_port::native::Context::Deep {
            terminal_at: None,
            key: None,
            claim: submission,
            requester: user,
        };
        // Completion releases the submission lease, invalidating all receipts.
        let read = reads.iter().find(|r| r.memory_query.is_some()).unwrap();
        assert!(matches!(
            read.verify(&mut tx, &context, &key).await,
            Err(InferenceError::Forbidden)
        ));
    }
    Ok(())
}
