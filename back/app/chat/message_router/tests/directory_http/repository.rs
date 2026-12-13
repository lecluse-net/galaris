use super::*;
use crate::core::{user::Actor, websocket::CHANNEL};
use sqlx::postgres::PgListener;

pub(super) async fn seed(pool: &sqlx::PgPool, role: i32) -> PgListener {
    sqlx::query("INSERT INTO role_privileges (role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='CODE_ACCESS' ON CONFLICT DO NOTHING")
        .bind(role).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('console','Console','','{}') ON CONFLICT(code) DO NOTHING")
        .execute(pool).await.unwrap();
    let mut listener = PgListener::connect_with(pool).await.unwrap();
    listener.listen(CHANNEL).await.unwrap();
    listener
}

pub(super) async fn grant(pool: &sqlx::PgPool, user: i32, agent: i32, connection: i32, item: Uuid) {
    sqlx::query("INSERT INTO code_workspaces(id,connection_id,agent_id,owner_user_id,label,root,home,git_paths,generation,connection_fingerprint)
      VALUES($1,$2,$3,$4,'Sample','/home/example/sample','/home/example','[]','generation','fingerprint')")
       .bind(item).bind(connection).bind(agent).bind(user).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO code_grants(id,workspace_id,user_id,agent_id,mode)
      VALUES(gen_random_uuid(),$1,$2,NULL,'read'),(gen_random_uuid(),$1,NULL,$3,'read')",
    )
    .bind(item)
    .bind(user)
    .bind(agent)
    .execute(pool)
    .await
    .unwrap();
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
            if notice["name"] == "chat.repository_show" {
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
            "repository_show",
            Some(&room_text),
            &data,
        )
    };
    let ids: Vec<i32> = sqlx::query_scalar(
        "SELECT id FROM code_display_requests WHERE workspace_id=$1 AND room_id=$2",
    )
    .bind(item)
    .bind(room)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(ids.len(), 1);
    assert_eq!(
        projected().await.unwrap(),
        Some(
            json!({"room_id":room,"workspace_id":item,"view":"files","file":"src/main.rs","sequence":ids[0].to_string()})
        )
    );
    if revoke {
        sqlx::query("DELETE FROM code_grants WHERE workspace_id=$1 AND user_id=$2")
            .bind(item)
            .bind(actor.user.id)
            .execute(&state.pool)
            .await
            .unwrap();
        assert_eq!(projected().await.unwrap(), None);
    }
}
