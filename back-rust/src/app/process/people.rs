//! Human participants must be reachable by the chosen agent. The execution
//! agent picker has a wider Process privilege set, but the same management scope.
use std::collections::{BTreeSet, HashSet};

use axum::{
    Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        contact::reachable::{self, Route},
        messenger,
    },
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
};

const EDIT: &[&str] = &["PROCESS_EDIT", "PROCESS_ADMIN"];
const EXECUTE: &[&str] = &[
    "PROCESS_READ",
    "PROCESS_EDIT",
    "PROCESS_LAUNCH",
    "PROCESS_ADMIN",
];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/processes/internal/agents", get(agents))
        .route("/api/processes/internal/humans", get(humans))
}

#[derive(Serialize)]
struct Choice {
    id: i32,
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    has_avatar: Option<bool>,
}

async fn scope(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
) -> Result<(Transaction<'static, Postgres>, bool), ApiError> {
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    if !authorize::check_any_in(&mut *tx, actor, privileges).await? {
        return Err(authorize::missing_privileges(headers, privileges));
    }
    let global = authorize::check_any_in(&mut *tx, actor, &["AGENT_MANAGE_ALL"]).await?;
    Ok((tx, global))
}

async fn agents(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Choice>>, ApiError> {
    let (mut tx, global) = scope(&state, &actor, &headers, EXECUTE).await?;
    let rows = sqlx::query_as::<_, (i32, String, String, bool)>(
        "SELECT id, first_name || ' ' || last_name, code, avatar IS NOT NULL
         FROM public.agents WHERE deleted_at IS NULL AND (user_id=$1 OR $2)
         ORDER BY first_name, last_name, id",
    )
    .bind(actor.user.id)
    .bind(global)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(
        rows.into_iter()
            .map(|(id, name, code, avatar)| {
                let label = name.trim();
                Choice {
                    id,
                    label: if label.is_empty() {
                        code
                    } else {
                        label.to_owned()
                    },
                    has_avatar: Some(avatar),
                }
            })
            .collect(),
    ))
}

#[derive(Deserialize)]
struct HumanQuery {
    agent_id: i32,
}

async fn humans(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<HumanQuery>, QueryRejection>,
) -> Result<Json<Vec<Choice>>, ApiError> {
    let agent = query
        .ok()
        .map(|q| q.agent_id)
        .filter(|id| *id > 0)
        .ok_or_else(|| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid agent_id"))?;
    // Messenger verifies scope before discovery and when recording identities.
    let users = messenger::search_agent_users(&state, &actor, &headers, agent, "", EDIT).await?;
    let (mut tx, global) = scope(&state, &actor, &headers, EDIT).await?;
    actor.lock_identity(&mut tx, &headers).await?;
    if !global && !sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.agents WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL)",
    )
    .bind(agent)
    .bind(actor.user.id)
    .fetch_one(&mut *tx)
    .await? {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Agent outside management scope"));
    }
    let choices = human_choices(&mut tx, agent, users).await?;
    tx.commit().await?;
    Ok(Json(choices))
}

async fn human_choices(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    mut users: Vec<messenger::DirectoryUser>,
) -> Result<Vec<Choice>, sqlx::Error> {
    // Drop connections disabled during discovery. Require direct membership
    // only for Chat, where the general directory includes every local account.
    let connections = users
        .iter()
        .map(|u| u.messaging_id)
        .collect::<BTreeSet<_>>();
    let mut live = HashSet::new();
    for connection in connections {
        if let Some((service, platform)) =
            messenger::active_messenger_route(tx, agent, connection).await?
        {
            live.insert((connection, service, platform));
        }
    }
    users.retain(|u| {
        u.agent_id.is_none() && live.contains(&(u.messaging_id, u.service_id, u.platform.clone()))
    });
    let rows = sqlx::query_as::<_, (i32, i32, String, Uuid, String, String, Option<i32>)>(
        "SELECT d.messaging_id,d.service_id,d.platform,m.id,m.external_id,d.display_name,m.galaris_user_id
         FROM jsonb_to_recordset($1) AS d(messaging_id integer,service_id integer,platform text,
                                         id uuid,external_id text,display_name text)
         JOIN public.messenger_users m ON m.id=d.id AND m.service_id=d.service_id AND m.external_id=d.external_id
         WHERE m.deleted_at IS NULL AND NOT m.is_ai AND m.agent_id IS NULL
           AND (d.platform <> 'internal' OR EXISTS (
             SELECT FROM public.messenger_rooms r
             JOIN public.messenger_room_users member ON member.room_id=r.id AND member.user_id=m.id
             WHERE r.connection_id=d.messaging_id AND r.kind='direct' AND r.deleted_at IS NULL))",
    )
    .bind(sqlx::types::Json(users))
    .fetch_all(&mut **tx)
    .await?;
    let routes = rows
        .into_iter()
        .map(
            |(
                connection_id,
                service_id,
                platform,
                messenger_user_id,
                external_id,
                display_name,
                galaris_user_id,
            )| Route {
                connection_id,
                service_id,
                platform,
                messenger_user_id,
                external_id,
                display_name,
                galaris_user_id,
                is_ai: false,
                agent_id: None,
            },
        )
        .collect();
    // Resolve private aliases before filtering by local account, as several
    // remote identities can belong to one canonical contact.
    let humans = reachable::list_reachable_humans(tx, agent, routes).await?;
    let ids = humans
        .iter()
        .filter_map(|h| h.galaris_user_id)
        .collect::<Vec<_>>();
    let mut active =
        sqlx::query_scalar::<_, i32>("SELECT id FROM public.users WHERE id=ANY($1) AND is_active")
            .bind(ids)
            .fetch_all(&mut **tx)
            .await?
            .into_iter()
            .collect::<HashSet<_>>();
    Ok(humans
        .into_iter()
        .filter_map(|human| {
            let id = human.galaris_user_id?;
            active.remove(&id).then_some(Choice {
                id,
                label: human.display_name,
                has_avatar: None,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use sqlx::PgPool;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    #[ignore = "requires synchronized disposable PostgreSQL"]
    async fn postgres_process_people_follow_management_roles_and_direct_rooms() {
        let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT current_database()")
                .fetch_one(&pool)
                .await
                .unwrap(),
            "rust_test"
        );
        let code = format!("people-{}", Uuid::new_v4().simple());
        let token = format!("ut_{}", Uuid::new_v4().simple());
        let (owner, role, agent): (i32, i32, i32) = sqlx::query_as(
            "WITH usr AS (INSERT INTO users(email,hashed_password,is_active,display_name)
               VALUES ($1,'synthetic',true,'Synthetic participant') RETURNING id),
             membership AS (INSERT INTO roles(code) VALUES ($2) RETURNING id),
             rights AS (INSERT INTO role_privileges(role_id,privilege_id)
               SELECT m.id,p.id FROM membership m CROSS JOIN privileges p WHERE p.code='PROCESS_EDIT'),
             assignment AS (INSERT INTO assignments(user_id,role_id,is_default)
               SELECT u.id,m.id,true FROM usr u CROSS JOIN membership m),
             credential AS (INSERT INTO user_tokens(user_id,token_encrypted,token_hash,enabled)
               SELECT id,'synthetic',$3,true FROM usr),
             title AS (INSERT INTO titles(label,gender) VALUES ('Synthetic','N') RETURNING id),
             owned AS (INSERT INTO agents(user_id,title_id,code,first_name,last_name)
               SELECT usr.id,title.id,$2,'Synthetic','Process' FROM usr,title RETURNING id)
             SELECT usr.id,membership.id,owned.id FROM usr,membership,owned",
        )
        .bind(format!("{code}@example.invalid"))
        .bind(code)
        .bind(hex::encode(Sha256::digest(token.as_bytes())))
        .fetch_one(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO services(code,label,description,connection_schema,messenger_config)
             VALUES ('chat','Chat','','{}',$1) ON CONFLICT(code) DO NOTHING",
        )
        .bind(json!({"service":"internal","settings":{},"param_map":{}}))
        .execute(&pool)
        .await
        .unwrap();
        let connection: i32 = sqlx::query_scalar(
            "INSERT INTO connections(service_id,agent_id,active)
             SELECT id,$1,true FROM services WHERE code='chat' RETURNING id",
        )
        .bind(agent)
        .fetch_one(&pool)
        .await
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let router = crate::app::process::routes().with_state(AppState {
            pool: pool.clone(),
            encryption: None,
            secure_cookies: false,
            shutdown: CancellationToken::new(),
        });
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(8))
            .build()
            .unwrap();
        let get = |path: &str| {
            client
                .get(format!("{base}/api/{path}"))
                .bearer_auth(&token)
                .send()
        };
        let agents = "processes/internal/agents";
        let humans = format!("processes/internal/humans?agent_id={agent}");
        assert_eq!(
            get(agents).await.unwrap().json::<Value>().await.unwrap(),
            json!([{"id":agent,"label":"Synthetic Process","has_avatar":false}])
        );
        assert_eq!(
            get("processes/internal/humans").await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            get("processes/internal/humans?agent_id=2147483647")
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            get(&humans).await.unwrap().json::<Value>().await.unwrap(),
            json!([])
        );
        sqlx::query(
            "WITH room AS (
                 INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
                 VALUES($1,$2,'synthetic','Synthetic','direct','text') RETURNING id)
             INSERT INTO messenger_room_users(room_id,user_id)
             SELECT room.id,m.id FROM room, messenger_users m JOIN connections c ON c.service_id=m.service_id
             WHERE c.id=$2 AND m.galaris_user_id=$3",
        )
        .bind(Uuid::new_v4()).bind(connection).bind(owner).execute(&pool).await.unwrap();
        assert_eq!(
            get(&humans).await.unwrap().json::<Value>().await.unwrap(),
            json!([{"id":owner,"label":"Synthetic participant"}])
        );
        sqlx::query("UPDATE role_privileges SET privilege_id=(SELECT id FROM privileges WHERE code='PROCESS_LAUNCH') WHERE role_id=$1")
            .bind(role).execute(&pool).await.unwrap();
        assert_eq!(get(agents).await.unwrap().status(), StatusCode::OK);
        assert_eq!(get(&humans).await.unwrap().status(), StatusCode::FORBIDDEN);
        server.abort();
    }
}
