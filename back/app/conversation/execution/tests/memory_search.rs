use super::*;
use crate::{app::llm::worker::tests::recall, core::params::crypto::Encryption};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_conversation_memory_search_keeps_private_results_bound_to_the_round()
-> Result<(), Box<dyn std::error::Error>> {
    Box::pin(exercise(false)).await
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_conversation_memory_search_requires_live_deep_contact()
-> Result<(), Box<dyn std::error::Error>> {
    Box::pin(exercise(true)).await
}

async fn exercise(deep: bool) -> Result<(), Box<dyn std::error::Error>> {
    let _ = rustls::crypto::ring::default_provider().install_default();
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
            sqlx::query(
                "UPDATE public.conversation_rounds SET contact_memory_item_id=$2 WHERE id=$1",
            )
            .bind(round.round_id)
            .bind(contact)
            .execute(&mut *tx)
            .await?;
            let request = room.request(round.origin(), round.round_id, "conversation.text");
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
    let admission: Value = sqlx::query_scalar(&format!(
        "SELECT inference_admission FROM {table} WHERE id=$1"
    ))
    .bind(run)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(admission["tool_calls_used"], 4);
    assert_eq!(admission["native_directory"].is_object(), !deep);
    let sealed = directory::sealed_record(id, &admission["native_directory"]).await?;
    let directory::Directory(saved, user, reads, _): directory::Directory<Value> =
        serde_json::from_str(&key.decrypt(&sealed)?)?;
    assert_eq!(saved, expected);
    assert_eq!(user, room.requester);
    assert_eq!(reads.iter().filter(|r| r.memory_query.is_some()).count(), 3);
    assert_eq!(count.load(Ordering::SeqCst), 1);
    if let OriginClaim::Deep(submission) = claim {
        let context = crate::app::mcp::native::Context::Deep {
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
