use super::*;
use crate::app::{conversation::deep_control, inference::contracts::AIMessage};

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_agent_deep_preview_keeps_one_anchor_for_ten_or_ten_thousand_deltas() {
    use crate::app::inference::contracts::{MessageType, StreamMode};
    use crate::app::inference::store::files::cleanup_test_run;

    let pool = test_pool().await;
    let store = InferenceStore::new(pool.clone());
    let encryption =
        Encryption::from_master_key(Some("synthetic Deep preview keys only"), false).unwrap();
    const ANCHOR: &str = "SELECT d.xmin::text,e.xmin::text,e.payload FROM public.deep_events e
         JOIN public.deep_submissions d ON d.id=e.submission_id
         WHERE d.id=$1 AND e.kind='text' ORDER BY e.sequence";
    for parts in [10_i32, 10_000, 65_537] {
        let room = Room::create(&pool, "https://synthetic.example.invalid/v1").await;
        let (deep, _) = room.deep(&pool, DeepDriver::ClaudeEmbedded).await;
        let request = room.request(deep.origin(), deep.submission_id, "conversation.deep");
        queue_deep_fixture(&pool, &store, &encryption, deep.clone(), &request).await;
        let claim = store.claim(deep.lease_token).await.unwrap().unwrap();
        let submission = deep.submission_id;
        let (mut preview, publisher) = deep_stream::channel();
        let text = "🍃".repeat(if parts > 10_000 {
            17
        } else {
            10_000 / parts as usize
        });
        let delta = AIMessage::text(text.clone(), "synthetic-provider-id");
        let reader = &pool;
        let send = async move {
            preview.observe(&delta).await;
            let first = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let Some(row) = sqlx::query_as::<_, (String, String, Value)>(ANCHOR)
                        .bind(submission)
                        .fetch_optional(reader)
                        .await
                        .unwrap()
                    {
                        break row;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            for _ in 1..parts {
                preview.observe(&delta).await;
            }
            first
        };
        let (first, ()) = tokio::join!(
            send,
            publisher.publish(&pool, &encryption, &deep, &claim.authority)
        );
        // No subsequent INSERT or UPDATE of either row while deltas arrive.
        let rows: Vec<(String, String, Value)> = sqlx::query_as(ANCHOR)
            .bind(submission)
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(rows, [first]);
        assert!(!rows[0].2.to_string().contains("🍃"));
        let mut db = pool.begin().await.unwrap();
        let live = deep_control::room(&mut db, room.id, room.requester, false, Some(&encryption))
            .await
            .unwrap();
        assert_eq!(json!(live)["submissions"][0]["sequence"], parts);
        db.commit().await.unwrap();
        let mut after = 0;
        let mut replayed = String::new();
        while after < parts {
            let page = events(&pool, room.id, submission, i64::from(after), 499).await;
            assert_eq!(page.len(), (parts - after).min(499) as usize);
            for (position, item) in page {
                after += 1;
                assert_eq!(position, after);
                replayed.push_str(item["content"].as_str().unwrap());
            }
        }
        assert_eq!(replayed, text.repeat(parts as usize));
        let (mut preview, publisher) = deep_stream::channel();
        preview.observe(&AIMessage {
            message_type: MessageType::Tool,
            stream_mode: StreamMode::Snapshot,
            stream_complete: Some(true),
            tool_call_external_id: Some("private_external_id".into()),
            tool_name: Some("team_members".into()),
            ..AIMessage::text("private tool body".into(), "provider-tool")
        }).await;
        preview.observe(&AIMessage::text("last".into(), "provider")).await;
        drop(preview);
        publisher
            .publish(&pool, &encryption, &deep, &claim.authority)
            .await;
        let mut db = pool.begin().await.unwrap();
        let page = deep_control::events(&mut db, room.id, submission, i64::from(parts - 1), 3, None)
            .await
            .unwrap()
            .unwrap();
        let page = json!(page);
        assert_eq!(page[0]["sequence"], parts);
        assert_eq!(page[0]["payload"]["content"], text);
        assert_eq!(page[1]["sequence"], parts + 1);
        assert_eq!(page[1]["kind"], "activity");
        assert_eq!(page[2]["sequence"], parts + 2);
        assert_eq!(page[2]["payload"], json!({"content":"last"}));
        assert!(!page.to_string().contains("private"));
        db.commit().await.unwrap();
        if parts == 10_000 {
            let (mut preview, publisher) = deep_stream::channel();
            for text in ["Synthetic ", "progress"] {
                let mut delta = AIMessage::thinking(text.into(), "private-stream");
                delta.stream_complete = Some(false);
                preview.observe(&delta).await;
            }
            drop(preview);
            publisher.publish(&pool, &encryption, &deep, &claim.authority).await;
            let mut db = pool.begin().await.unwrap();
            let stored: Value = sqlx::query_scalar(
                "SELECT payload FROM deep_events WHERE submission_id=$1 ORDER BY sequence DESC LIMIT 1",
            ).bind(submission).fetch_one(&mut *db).await.unwrap();
            assert!(stored["preview_stream"].is_string());
            assert!(stored.get("sealed").is_none());
            assert!(!stored.to_string().contains("Synthetic"));
            for user in [room.requester, room.requester + 1] {
                let page = deep_control::events(
                    &mut db, room.id, submission, i64::from(parts + 2), 1, Some((user, &encryption)),
                ).await.unwrap().unwrap();
                let payload = &json!(page)[0]["payload"];
                assert!(payload.get("sealed").is_none());
                if user == room.requester {
                    assert_eq!(payload["type"], "thinking");
                    assert_eq!(payload["content"], "Synthetic progress");
                } else {
                    assert_eq!(payload["type"], "omitted");
                    assert!(payload.get("content").is_none());
                }
            }
            db.commit().await.unwrap();
        }
        let result = InferenceFacade::run(&TextFixture, request).await;
        store.finish(&claim.lease, &result, false).await.unwrap();
        if parts == 10 {
            // Simulate unavailable optional preview files without touching
            // the authoritative result or the previous published segment.
            sqlx::query(
                "UPDATE public.deep_events SET payload=jsonb_set(payload,'{preview_run}',to_jsonb(gen_random_uuid()))
                 WHERE submission_id=$1 AND payload ? 'preview_stream' AND NOT payload ? 'count'",
            )
            .bind(submission)
            .execute(&pool)
            .await
            .unwrap();
        }
        let projected = project_terminal(&pool, &store, deep.lease_token, Some(&encryption))
            .await
            .unwrap();
        assert!(matches!(projected, Projection::Delivered(_)));
        if parts == 10 {
            let mut db = pool.begin().await.unwrap();
            let room_state =
                deep_control::room(&mut db, room.id, room.requester, false, Some(&encryption))
                    .await
                    .unwrap();
            assert_eq!(json!(room_state)["submissions"][0]["state"], "completed");
            let missing = deep_control::events(&mut db, room.id, submission, i64::from(parts + 1), 1, None)
                .await;
            assert!(missing.is_err());
            db.rollback().await.unwrap();
        }
        cleanup_test_run(deep.lease_token);
    }
}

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
    let first = "🙂".repeat(4_000);
    let last = "Avant la réponse finale.";
    let draft = format!("{first}{last}");
    publish(&pool, &encryption, &deep, &claim.authority, &draft).await;
    let compact: Vec<Value> = sqlx::query_scalar(
        "SELECT payload FROM public.deep_events WHERE submission_id=$1 AND kind='text'",
    )
    .bind(deep.submission_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(compact.len(), 1);
    assert!(compact[0]["preview_stream"].is_string());
    assert!(compact[0].get("content").is_none());
    assert_eq!(
        events(&pool, room.id, deep.submission_id, 0, 1).await,
        [(1, json!({"content":first}))]
    );
    assert_eq!(
        events(&pool, room.id, deep.submission_id, 1, 1).await,
        [(2, json!({"content":last}))]
    );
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
        events(&pool, room.id, deep.submission_id, 0, 10).await,
        [(1, json!({"content":first})), (2, json!({"content":last}))]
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
        events(&pool, room.id, stopped.submission_id, 0, 10).await,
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
    crate::app::inference::store::files::cleanup_test_run(deep.lease_token);
    crate::app::inference::store::files::cleanup_test_run(stopped.lease_token);
}

async fn publish(
    pool: &PgPool,
    encryption: &Encryption,
    deep: &DeepClaim,
    authority: &InferenceAuthority,
    text: &str,
) {
    let (mut preview, publisher) = deep_stream::channel();
    preview
        .observe(&AIMessage::text(text.into(), "synthetic-preview"))
        .await;
    drop(preview);
    publisher.publish(pool, encryption, deep, authority).await;
}

pub(super) async fn events(
    pool: &PgPool,
    room: Uuid,
    submission: Uuid,
    after: i64,
    limit: i64,
) -> Vec<(i32, Value)> {
    let mut db = pool.begin().await.unwrap();
    let events = deep_control::events(&mut db, room, submission, after, limit, None)
        .await
        .unwrap()
        .unwrap();
    events
        .into_iter()
        .map(|event| {
            let value = json!(event);
            assert_eq!(value["kind"], "text");
            (
                value["sequence"].as_i64().unwrap() as i32,
                value["payload"].clone(),
            )
        })
        .collect()
}
