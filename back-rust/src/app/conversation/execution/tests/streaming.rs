use super::*;
use crate::app::{conversation::deep_control, harness::contracts::AIMessage};

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_agent_deep_preview_keeps_the_cursor_and_the_canonical_reply_independent() {
    let pool = test_pool().await;
    let room = Room::create(&pool, "https://synthetic.example.invalid/v1").await;
    let encryption =
        Encryption::from_master_key(Some("synthetic Deep preview keys only"), false).unwrap();
    let store = InferenceStore::new(pool.clone());

    let (deep, _) = room.deep(&pool, DeepDriver::ClaudeEmbedded).await;
    let request = room.request(deep.origin(), deep.submission_id, "conversation.deep");
    queue_deep_fixture(&pool, &store, &encryption, deep.clone(), &request).await;
    let claim = store.claim(deep.lease_token).await.unwrap().unwrap();
    let draft = "Avant la réponse finale.";
    publish(&pool, &encryption, &deep, &claim.authority, draft).await;
    let result = InferenceFacade::run(&TextFixture, request).await;
    assert_ne!(result.result, draft);
    store.finish(&claim.lease, &result, false).await.unwrap();
    let Projection::Delivered(reply) =
        project_terminal(&pool, &store, deep.lease_token, Some(&encryption))
            .await
            .unwrap()
    else {
        panic!("expected a canonical reply");
    };
    publish(
        &pool,
        &encryption,
        &deep,
        &claim.authority,
        "Late after completion",
    )
    .await;
    assert_eq!(
        events(&pool, deep.submission_id).await,
        [(1, json!({"content":draft}))]
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT text FROM public.messenger_messages WHERE id=$1")
            .bind(reply)
            .fetch_one(&pool)
            .await
            .unwrap(),
        result.result
    );

    let (stopped, _) = room
        .deep_in_session(&pool, DeepDriver::ClaudeEmbedded, deep.session_id)
        .await;
    let request = room.request(stopped.origin(), stopped.submission_id, "conversation.deep");
    queue_deep_fixture(&pool, &store, &encryption, stopped.clone(), &request).await;
    let claim = store.claim(stopped.lease_token).await.unwrap().unwrap();
    publish(
        &pool,
        &encryption,
        &stopped,
        &claim.authority,
        "Visible avant arrêt.",
    )
    .await;
    let mut db = pool.begin().await.unwrap();
    assert!(lock_text_room(&mut db, room.id).await.unwrap());
    assert!(matches!(
        deep_control::stop(&mut db, room.id, stopped.submission_id, Some(&encryption))
            .await
            .unwrap(),
        deep_control::Stop::Accepted
    ));
    db.commit().await.unwrap();
    publish(
        &pool,
        &encryption,
        &stopped,
        &claim.authority,
        "Late after Stop",
    )
    .await;
    assert_eq!(
        events(&pool, stopped.submission_id).await,
        [(1, json!({"content":"Visible avant arrêt."}))]
    );
    let result = InferenceFacade::run(&TextFixture, request).await;
    store.finish(&claim.lease, &result, false).await.unwrap();
    project_terminal(&pool, &store, stopped.lease_token, Some(&encryption))
        .await
        .unwrap();
    let settled: (String, Option<Uuid>) =
        sqlx::query_as("SELECT state,response_message_id FROM public.deep_submissions WHERE id=$1")
            .bind(stopped.submission_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(settled, ("interrupted".into(), None));
}

async fn publish(
    pool: &PgPool,
    encryption: &Encryption,
    deep: &DeepClaim,
    authority: &InferenceAuthority,
    text: &str,
) {
    let (mut preview, publisher) = deep_stream::channel();
    preview.observe(&AIMessage::text(text.into(), "synthetic-preview"));
    drop(preview);
    publisher.publish(pool, encryption, deep, authority).await;
}

async fn events(pool: &PgPool, submission: Uuid) -> Vec<(i32, Value)> {
    sqlx::query_as("SELECT sequence,payload FROM public.deep_events WHERE submission_id=$1 AND kind='text' ORDER BY sequence")
        .bind(submission).fetch_all(pool).await.unwrap()
}
