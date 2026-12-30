use super::*;

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    endpoint: &str,
    room: Uuid,
    read: &str,
    edit: &str,
    outsider: &str,
) {
    let topics = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO topics(id,title) SELECT gen_random_uuid(),'Fixture '||i FROM generate_series(1,3) i RETURNING id",
    ).fetch_all(pool).await.unwrap();
    let mut messages = sqlx::query_scalar::<_,Uuid>(
        "INSERT INTO messenger_messages (id,connection_id,messenger_room_id,platform,remote_message_id,direction,text)
         SELECT gen_random_uuid(), r.connection_id,r.id,'internal',gen_random_uuid()::text,'inbound','Fixture'
         FROM messenger_rooms r CROSS JOIN generate_series(1,4) WHERE r.id=$1 RETURNING id",
    ).bind(room).fetch_all(pool).await.unwrap();
    messages.sort();
    let base = format!("{endpoint}/rooms/{room}");
    let room_topic = format!("{base}/topic");
    let message_topic = |id: Uuid| format!("{base}/messages/{id}/topic");
    let patch = |target: &str, token: &str, body: Value| {
        client.patch(target).bearer_auth(token).json(&body).send()
    };
    let default = json!({"topic_id":topics[0]});
    for denied in [read, outsider] {
        assert_eq!(
            patch(&room_topic, denied, default.clone())
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            patch(&message_topic(messages[1]), denied, default.clone())
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        patch(&room_topic, edit, json!({"topic_id":Uuid::new_v4()}))
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let response = patch(&room_topic, edit, default).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.json::<Value>().await.unwrap()["topic_id"],
        json!(topics[0])
    );
    let single = patch(
        &message_topic(messages[2]),
        edit,
        json!({"topic_id":topics[1]}),
    )
    .await
    .unwrap();
    assert_eq!(
        single.json::<Value>().await.unwrap(),
        json!({"updated_messages":1})
    );
    for count in [2, 0] {
        let response = patch(
            &message_topic(messages[1]),
            edit,
            json!({"topic_id":topics[2],"scope":"following_same_topic"}),
        )
        .await
        .unwrap();
        assert_eq!(
            response.json::<Value>().await.unwrap(),
            json!({"updated_messages":count})
        );
    }
    let clear = patch(&room_topic, edit, json!({"topic_id":null}))
        .await
        .unwrap();
    assert_eq!(clear.status(), StatusCode::OK);
    let assignments = sqlx::query_as::<_, (Option<Uuid>,bool)>(
        "SELECT topic_id,topic_overridden FROM messenger_messages WHERE messenger_room_id=$1 ORDER BY created_at,id",
    ).bind(room).fetch_all(pool).await.unwrap();
    assert_eq!(
        assignments,
        vec![
            (None, false),
            (Some(topics[2]), true),
            (Some(topics[1]), true),
            (Some(topics[2]), true)
        ]
    );
}
