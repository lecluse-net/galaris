use super::*;

/// Two linked accounts share a bridge, but only the first initially belongs to the room.
pub(super) async fn external(
    pool: &sqlx::PgPool,
    fixture: &Fixture<'_>,
    http: &Client,
    chat: &str,
    id: Uuid,
    viewer: &str,
    peer: &str,
) {
    let room = format!("{chat}/rooms/{id}");
    let archive = format!("{room}/archive");
    let topic = format!("{room}/topic");
    let preferences = json!({"label":"  Bridge alias  ","show_last_message":"OFF"});
    let archived = json!({"archived":1});
    let topic_id = Uuid::new_v4();
    let selected = json!({"topic_id":topic_id});
    let patch = async |url: &str, token: &str, data: &Value| {
        request(http, Method::PATCH, url, token, Some(data)).await
    };
    assert_eq!(
        patch(&format!("{chat}/rooms/not-uuid/archive"), viewer, &archived)
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        patch(&topic, viewer, &selected).await.0,
        StatusCode::FORBIDDEN
    );
    fixture.grant("TOPIC_EDIT", true).await;
    for (url, body) in [
        (&room, &preferences),
        (&archive, &archived),
        (&topic, &selected),
    ] {
        assert_eq!(patch(url, peer, body).await.0, StatusCode::FORBIDDEN);
        assert_eq!(
            patch(&format!("{url}?agent_id=1"), viewer, body).await.0,
            StatusCode::FORBIDDEN
        );
    }
    let (status, invalid) = patch(&topic, viewer, &selected).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(invalid["detail"], "Topic not found.");
    assert_eq!(
        patch(&archive, viewer, &json!({"archived":2})).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (status, result) = patch(&room, viewer, &preferences).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["label"], "Bridge alias");
    assert_eq!(result["show_last_message"], false);
    assert_eq!(result["source"], "matrix");
    assert_eq!(result["writable"], false);
    assert_eq!(result["muted"], true);
    assert_eq!(result["members"][0]["display_name"], "Provider name");
    let (status, result) = patch(&archive, viewer, &archived).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["archived"], true);
    assert_eq!(result["label"], "Bridge alias");
    sqlx::query("INSERT INTO public.topics(id,title) VALUES($1,$2)")
        .bind(topic_id)
        .bind(format!("Synthetic room {topic_id}"))
        .execute(pool)
        .await
        .unwrap();
    let mut listener = sqlx::postgres::PgListener::connect_with(pool)
        .await
        .unwrap();
    listener.listen("galaris_realtime").await.unwrap();
    let (status, result) = patch(&topic, viewer, &selected).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["topic_id"], json!(topic_id));
    let event = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let notice = listener.recv().await.unwrap();
            let payload: Value = serde_json::from_str(notice.payload()).unwrap();
            if payload["data"]["room_id"] == json!(id) {
                break payload;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        event,
        json!({
            "name":"chat.message","room":format!("ChatRoom:{id}"),"data":{"room_id":id,"is_new":false}
        })
    );
    drop(listener);
    sqlx::query(
        "INSERT INTO public.messenger_room_users(room_id,user_id)
         SELECT r.id,i.id FROM public.messenger_rooms r
         JOIN public.connections c ON c.id=r.connection_id
         JOIN public.messenger_users i ON i.service_id=c.service_id
         WHERE r.id=$1 AND i.external_id='different'",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    let (status, other) = patch(&archive, peer, &json!({"archived":false})).await;
    assert_eq!(status, StatusCode::OK, "{other}");
    assert_eq!(other["label"], "Remote room");
    assert_eq!(other["topic_id"], json!(topic_id));
    assert_eq!(other["muted"], false);
    assert_eq!(other["members"].as_array().unwrap().len(), 2);
    let (status, reset) = patch(&topic, peer, &json!({})).await;
    assert_eq!(status, StatusCode::OK, "{reset}");
    assert!(reset["topic_id"].is_null());
    let (_, own) = patch(&room, viewer, &preferences).await;
    assert!(own["topic_id"].is_null());
    assert_eq!(own["archived"], true);
    fixture.grant("TOPIC_EDIT", false).await;
}
