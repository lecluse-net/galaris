use super::*;
use crate::core::{user::Actor, websocket::CHANNEL};
use sqlx::postgres::PgListener;

pub(super) async fn check_panel(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    base: &str,
    bearer: &str,
    room: Uuid,
    round: Uuid,
    item: Uuid,
    revoked: bool,
) {
    let anchor: Uuid = sqlx::query_scalar(
        "SELECT message_id FROM conversation_round_messages WHERE round_id=$1 AND role='input'",
    )
    .bind(round)
    .fetch_one(pool)
    .await
    .unwrap();
    let url = format!("{base}/{room}/documents?from_message_id={anchor}");
    let list = || async {
        let response = client.get(&url).bearer_auth(bearer).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_slice::<Value>(&response.bytes().await.unwrap()).unwrap()
    };
    let panel = list().await;
    if revoked {
        assert_eq!(panel["total"], 0);
        return;
    }
    assert_eq!(panel["total"], 1, "{panel}");
    assert_eq!(panel["items"][0]["id"], json!(item));
    // Older compact rounds had only the authenticated tool directory.
    sqlx::query("UPDATE conversation_rounds
                 SET execution_result=execution_result #- '{native_result,document_ids}'
                 WHERE id=$1")
        .bind(round)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(list().await, panel);
    sqlx::query("UPDATE documents SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(item)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(list().await["total"], 0);
}

pub(super) async fn seed(
    pool: &sqlx::PgPool,
    user: i32,
    role: i32,
    agent: i32,
    item: Uuid,
) -> PgListener {
    sqlx::query("INSERT INTO role_privileges (role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='DOCUMENT_ACCESS' ON CONFLICT DO NOTHING")
        .bind(role).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('document','Document','','{}') ON CONFLICT(code) DO NOTHING")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO share_configs(id,resource_kind) VALUES($1,'document')")
        .bind(item)
        .execute(pool)
        .await
        .unwrap();
    let content = "<p>Synthetic draft</p>";
    sqlx::query("INSERT INTO documents(id,share_id,share_kind,title,owner_user_id,provider_code,resource_id,content,content_hash,size_bytes,created_by)
        VALUES($1,$1,'document','Synthetic draft',$2,'native',$3,$4,$5,$6,$2)")
        .bind(item).bind(user).bind(item.to_string()).bind(content)
        .bind(hex::encode(<sha2::Sha256 as sha2::Digest>::digest(content.as_bytes()))).bind(content.len() as i64).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO share_grants(id,share_id,agent_id,can_write) VALUES(gen_random_uuid(),$1,$2,false)")
        .bind(item).bind(agent).execute(pool).await.unwrap();
    let mut listener = PgListener::connect_with(pool).await.unwrap();
    listener.listen(CHANNEL).await.unwrap();
    listener
}

pub(super) async fn verify(
    listener: &mut PgListener,
    state: &AppState,
    bearer: &str,
    room: Uuid,
    item: Uuid,
    revoke: bool,
) {
    let data = timeout(Duration::from_secs(5), async {
        loop {
            let notice = listener.recv().await.unwrap();
            let notice: Value = serde_json::from_str(notice.payload()).unwrap();
            if notice["name"] == "chat.document_show" {
                assert_eq!(notice["room"], format!("ChatRoom:{room}"));
                break notice["data"].clone();
            }
        }
    })
    .await
    .unwrap();
    let actor = Actor::authenticate(state, &axum::http::HeaderMap::new(), bearer)
        .await
        .unwrap();
    let allow = crate::app::chat::realtime::EVENTS.allow;
    let room_text = room.to_string();
    let projected = || {
        allow(
            &state.pool,
            &actor,
            "document_show",
            Some(&room_text),
            &data,
        )
    };
    assert_eq!(
        projected().await.unwrap(),
        Some(json!({"room_id":room,"document_id":item}))
    );
    if revoke {
        sqlx::query("DELETE FROM share_grants WHERE share_id=$1")
            .bind(item)
            .execute(&state.pool)
            .await
            .unwrap();
        assert_eq!(projected().await.unwrap(), None);
    }
}
