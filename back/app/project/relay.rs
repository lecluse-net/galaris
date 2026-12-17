//! Coexistence adapter. A short-lived MAC covers the exact agent, action,
//! approval context and payload. The browser never supplies the agent.
use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::Value;
use subtle::ConstantTimeEq;

use crate::core::http::{ApiError, AppState};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    agent_id: Option<i32>,
    user_id: Option<i32>,
    role_id: Option<i32>,
    action: String,
    approved_connection: Option<i32>,
    payload: Value,
    timestamp: i64,
}

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/internal/project", post(dispatch))
}

fn denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Project access denied")
}

async fn dispatch(
    State(state): State<AppState>,
    context: super::events::Context,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let signature = headers
        .get("x-project-signature")
        .and_then(|value| hex::decode(value.as_bytes()).ok())
        .ok_or_else(denied)?;
    let mac = state
        .encryption
        .as_ref()
        .ok_or_else(denied)?
        .authenticate(b"project-relay-v1\0", &body);
    if !bool::from(mac.as_slice().ct_eq(&signature)) {
        return Err(denied());
    }
    let request: Request = serde_json::from_slice(&body).map_err(|_| denied())?;
    if Utc::now().timestamp().abs_diff(request.timestamp) > 30 {
        return Err(denied());
    }
    let caller = match (request.agent_id, request.user_id) {
        (Some(agent), None) => super::Caller::agent(agent, request.approved_connection),
        (None, Some(user)) if matches!(request.action.as_str(), "list" | "get") => super::Caller {
            user: Some(user),
            role: request.role_id,
            ..Default::default()
        },
        _ => return Err(denied()),
    };
    super::execute(&state, caller, &request.action, request.payload, context)
        .await
        .map(Json)
}

#[cfg(test)]
pub(super) async fn exercise(
    pool: &sqlx::PgPool,
    base: &str,
    user: i32,
    encryption: &crate::core::params::crypto::Encryption,
) {
    use serde_json::json;
    use uuid::Uuid;

    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (
           INSERT INTO titles(label,gender) VALUES('Synthetic project coordinator','X') RETURNING id
         )
         INSERT INTO agents(user_id,title_id,code,first_name,last_name)
         SELECT $1,id,$2,'Synthetic','Coordinator' FROM title RETURNING id",
    )
    .bind(user)
    .bind(format!("project-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
    .unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections(service_id,agent_id,singleton_key,active)
         SELECT id,$1,0,true FROM services WHERE code='project' RETURNING id",
    )
    .bind(agent)
    .fetch_one(pool)
    .await
    .unwrap();

    let project: i32 = sqlx::query_scalar(
        "WITH config AS (
           INSERT INTO share_configs(id,resource_kind) VALUES(gen_random_uuid(),'project') RETURNING id
         ), access AS (
           INSERT INTO share_grants(id,share_id,agent_id,can_write)
           SELECT gen_random_uuid(),id,$2,true FROM config
         )
         INSERT INTO projects(label,owner_user_id,share_id)
         SELECT 'Relay project',$1,id FROM config RETURNING id",
    )
    .bind(user)
    .bind(agent)
    .fetch_one(pool)
    .await
    .unwrap();
    let endpoint = format!("{}/internal/project", base.trim_end_matches("/api/project"));
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let signed = |body: &Value| {
        let bytes = serde_json::to_vec(body).unwrap();
        let signature = encryption.authenticate(b"project-relay-v1\0", &bytes);
        client
            .post(&endpoint)
            .header("x-project-signature", hex::encode(signature))
            .body(bytes)
    };
    let mut command = json!({
        "timestamp": Utc::now().timestamp(), "agent_id": agent, "approved_connection": null, "action": "create",
        "payload": {"project_id": project, "event_id": Uuid::new_v4(), "title": "Synthetic relay workshop"}
    });
    let forged = signed(&command).body("{}").send().await.unwrap();
    assert_eq!(forged.status(), StatusCode::FORBIDDEN);
    let response = signed(&command).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    command["approved_connection"] = json!(connection);
    let response = signed(&command).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let result: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    let read = json!({
        "timestamp": Utc::now().timestamp(), "agent_id": agent, "approved_connection": null,
        "action": "get", "payload": {"id": result["id"]}
    });
    let response = signed(&read).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let task: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(task["owner_agent_id"], agent);
    let mut tx = pool.begin().await.unwrap();
    let context = super::mcp::context(&mut tx, agent, Uuid::nil())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(context[0]["title"], "Synthetic relay workshop");
    tx.commit().await.unwrap();
    crate::app::mcp::exercise_project(pool, agent, connection, project).await;
    let mut tx = pool.begin().await.unwrap();
    assert!(
        super::mcp::context(&mut tx, agent, Uuid::nil())
            .await
            .unwrap()
            .is_none()
    );
    tx.commit().await.unwrap();
    assert_eq!(
        signed(&read).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        signed(&command).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
}
