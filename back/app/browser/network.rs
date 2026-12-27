//! Sidecar admission is independent of every user and agent bearer.
use axum::{
    Json,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;

use super::{ApiError, AppState};
use crate::app::{agent, connection::runtime::{self, ConnectionValues}, messenger::requests};
use destination::{Destination, words};

mod destination;
mod questions;

const ALL: &str = "browser:v1:all-sites";
const METHODS: &[&str] = &[
    "GET",
    "HEAD",
    "OPTIONS",
    "POST",
    "PUT",
    "PATCH",
    "DELETE",
    "WEBSOCKET",
];

#[derive(Deserialize)]
struct Owner {
    agent_id: Option<i32>,
    user_id: Option<i32>,
    work_id: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct NetworkRequest {
    owner: Owner,
    url: String,
    method: String,
    addresses: Vec<String>,
}

#[derive(Serialize)]
pub(super) struct Decision {
    allowed: bool,
    code: &'static str,
    permission_keys: Vec<String>,
}

fn result(code: &'static str) -> Decision {
    Decision {
        allowed: code == "allowed",
        code,
        permission_keys: vec![],
    }
}

fn authenticated(headers: &HeaderMap, credential: &str) -> bool {
    let credential = credential.trim().as_bytes();
    credential.len() >= 32
        && headers
            .get("x-galaris-browser-token")
            .is_some_and(|v| bool::from(v.as_bytes().ct_eq(credential)))
}

pub(super) async fn authorize(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<NetworkRequest>, JsonRejection>,
) -> Result<Json<Decision>, ApiError> {
    let invalid = || ApiError::invalid_body("value_error", "Invalid browser network request");
    let Json(request) = body.map_err(|_| invalid())?;
    if !matches!(
        (request.owner.agent_id, request.owner.user_id),
        (Some(1..), None) | (None, Some(1..))
    ) || (request.owner.user_id.is_some() && request.owner.work_id.is_some())
        || request.url.is_empty()
        || request.method.is_empty()
        || request.addresses.is_empty()
    {
        return Err(invalid());
    }
    let denied = || ApiError::new(StatusCode::UNAUTHORIZED, "Unauthorized");
    if !headers.contains_key("x-galaris-browser-token") {
        return Err(denied());
    }
    let token = tokio::fs::read_to_string("/run/galaris-browser/token")
        .await
        .map_err(|_| ApiError::internal())?;
    if !authenticated(&headers, &token) {
        return Err(denied());
    }
    evaluate(&state, request).await.map(Json)
}

fn actions(
    target: &Destination,
    method: &str,
    values: Option<&ConnectionValues>,
) -> Result<Vec<String>, &'static str> {
    let invalid = "invalid_network_policy";
    let param = |name: &str, default: &str| -> Result<String, &'static str> {
        let effective = values
            .map(|v| v.effective_value(name, None))
            .transpose()
            .map_err(|_| invalid)?
            .flatten();
        Ok(effective.unwrap_or_else(|| default.to_owned()))
    };
    let local = param("allow_local_network", "false")?.to_ascii_lowercase();
    let mode = param("network_filter_mode", "block")?;
    if !matches!(local.as_str(), "true" | "false") || !matches!(mode.as_str(), "allow" | "block") {
        return Err(invalid);
    }
    if target.local && local != "true" {
        return Err("local_network_blocked");
    }
    if !target
        .accepts(&param("network_filter", "")?, mode == "allow")
        .ok_or(invalid)?
    {
        return Err("destination_blocked");
    }
    let methods =
        param("permission_methods", "POST PUT PATCH DELETE WEBSOCKET")?.to_ascii_uppercase();
    if words(&methods).any(|s| !METHODS.contains(&s)) {
        return Err(invalid);
    }
    let mut required = vec![];
    if target.local {
        required.push("local".into());
    }
    if words(&methods).any(|s| s == method) {
        required.push(method.to_ascii_lowercase());
    }
    Ok(required)
}

async fn evaluate(state: &AppState, request: NetworkRequest) -> Result<Decision, ApiError> {
    let invalid = result("invalid_network_policy");
    let Some(target) = Destination::parse(&request.url, &request.addresses) else {
        return Ok(invalid);
    };
    let method = request.method.to_ascii_uppercase();
    if !METHODS.contains(&method.as_str()) {
        return Ok(result("blocked_method"));
    }
    let Some(agent) = request.owner.agent_id else {
        return Ok(result(match actions(&target, &method, None) {
            Ok(required) if required.is_empty() => "allowed",
            Ok(_) => "blocked_url",
            Err(code) => code,
        }));
    };
    let mut db = state.pool.begin().await?;
    let decision = agent_decision(&mut db, agent, target, &method).await?;
    db.commit().await?;
    Ok(decision)
}

async fn agent_decision(
    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    agent: i32,
    target: Destination,
    method: &str,
) -> Result<Decision, ApiError> {
    let invalid = result("invalid_network_policy");
    let Some((manager, language)) = agent::lock_manager_language(db, agent).await? else {
        return Ok(invalid);
    };
    let Some(values) = runtime::browser_policy(db, agent).await? else {
        return Ok(result("connection_inactive"));
    };
    let public = match values
        .effective_value("public_access_mode", None)
        .as_ref()
        .map(|value| value.as_deref())
    {
        Ok(Some("allow")) => true,
        Ok(None | Some("ask")) => false,
        _ => return Ok(invalid),
    };
    let required = match actions(&target, method, Some(&values)) {
        Err(code) => return Ok(result(code)),
        Ok(actions) if actions.is_empty() => return Ok(result("allowed")),
        Ok(actions) => actions,
    };
    // Keep global, origin and method decisions in one manager-locked snapshot.
    let site = format!("browser:v1:site:{}", target.origin);
    let mut keys = required.iter()
        .map(|action| format!("browser:v1:{action}:{}", target.origin))
        .collect::<Vec<_>>();
    keys.push(site.clone());
    keys.push(ALL.into());
    let decisions = requests::decisions(db, agent, manager, &keys).await?;
    keys.truncate(required.len());
    let global = decisions.get(ALL).copied();
    if global == Some(false) {
        return Ok(Decision {
            permission_keys: vec![ALL.into()],
            ..result("permission_denied")
        });
    }
    let general = global == Some(true) || decisions.get(&site) == Some(&true);
    let mut denied = false;
    let mut pending = false;
    for (action, key) in required.iter().zip(&keys) {
        let answer = match decisions.get(key).copied() {
            Some(allowed) => Some(allowed),
            None if (public && !target.local) || (general && action != "local") => Some(true),
            // Only a new prompt must fit permission_decisions.permission_key.
            None if key.chars().count() > 512 => return Ok(invalid),
            None => {
                let (question, scope) = questions::question(&language, action, &target.origin);
                requests::request_permission(
                    db,
                    requests::Request {
                        agent,
                        manager,
                        key,
                        language: &language,
                        question: &question,
                        always: scope.map(|text| (ALL, text)),
                    },
                )
                .await?
            }
        };
        denied |= answer == Some(false);
        pending |= answer.is_none();
    }
    Ok(if denied || pending {
        Decision {
            permission_keys: keys,
            ..result(if denied {
                "permission_denied"
            } else {
                "permission_required"
            })
        }
    } else {
        result("allowed")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn executor_token_and_human_preview_restrictions() {
        let secret = "synthetic-browser-credential-only-for-tests";
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer synthetic".parse().unwrap());
        assert!(!authenticated(&headers, secret));
        headers.insert("x-galaris-browser-token", secret.parse().unwrap());
        assert!(authenticated(&headers, secret));
        assert!(!authenticated(
            &headers,
            "different-synthetic-credential-for-tests"
        ));
        let target =
            Destination::parse("https://a.example.test", &["93.184.215.14".into()]).unwrap();
        assert!(actions(&target, "GET", None).unwrap().is_empty());
        assert_eq!(actions(&target, "POST", None).unwrap(), ["post"]);
        let local =
            Destination::parse("http://a.example.test", &["::ffff:127.0.0.1".into()]).unwrap();
        assert_eq!(
            actions(&local, "GET", None).unwrap_err(),
            "local_network_blocked"
        );
    }

    #[tokio::test]
    #[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
    async fn postgres_browser_network_reuses_one_prompt_and_rechecks_decisions()
    -> Result<(), Box<dyn std::error::Error>> {
        let pool =
            sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
        let mut db = pool.begin().await?;
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT current_database()")
                .fetch_one(&mut *db)
                .await?,
            "rust_test"
        );
        let code = format!("browser-{}", Uuid::new_v4().simple());
        let agent: i32 = sqlx::query_scalar(
            "WITH person AS (
                INSERT INTO public.users(email,hashed_password,is_active,language)
                VALUES($1,'synthetic',true,'fr') RETURNING id
             ), title AS (
                INSERT INTO public.titles(label,gender) VALUES($2,'N') RETURNING id
             ), role_row AS (
                INSERT INTO public.roles(code) VALUES($2) RETURNING id
             ), grants AS (
                INSERT INTO public.role_privileges(role_id,privilege_id)
                SELECT role_row.id,p.id FROM role_row CROSS JOIN public.privileges p
                WHERE p.code IN ('CHAT_SEND','PERMISSION_DECIDE')
             ), assigned AS (
                INSERT INTO public.assignments(user_id,role_id,is_default)
                SELECT person.id,role_row.id,true FROM person CROSS JOIN role_row
             )
             INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
             SELECT $2,person.id,title.id,'Synthetic','Browser' FROM person CROSS JOIN title RETURNING id",
        ).bind(format!("{code}@example.invalid")).bind(&code).fetch_one(&mut *db).await?;
        sqlx::query("INSERT INTO public.services(code,label,description,connection_schema)
                     VALUES('chat','Chat','','{}'),('browser','Browser','','{}') ON CONFLICT(code) DO NOTHING")
            .execute(&mut *db).await?;
        sqlx::query(
            "UPDATE public.services SET global_params='{}' WHERE code IN ('browser','chat')",
        )
        .execute(&mut *db)
        .await?;
        sqlx::query(
            "INSERT INTO public.connections(agent_id,service_id,active)
                     SELECT $1,id,true FROM public.services WHERE code IN ('browser','chat')",
        )
        .bind(agent)
        .execute(&mut *db)
        .await?;
        let target = || {
            Destination::parse("https://A.example.test/path", &["93.184.215.14".into()]).unwrap()
        };
        for _ in 0..2 {
            let response = agent_decision(&mut db, agent, target(), "POST")
                .await
                .unwrap();
            assert_eq!(response.code, "permission_required");
            assert_eq!(
                response.permission_keys,
                ["browser:v1:post:https://a.example.test:443"]
            );
        }
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.messenger_interactions
             WHERE agent_id=$1 AND kind='remembered_permission' AND metadata->>'always_key'=$2
               AND title='Demande d’autorisation' AND jsonb_array_length(options)=4",
        )
        .bind(agent)
        .bind(ALL)
        .fetch_one(&mut *db)
        .await?;
        assert_eq!(count, 1);
        for allowed in [true, false] {
            sqlx::query("UPDATE public.permission_decisions SET allowed=$2,answered_at=now() WHERE agent_id=$1")
                .bind(agent).bind(allowed).execute(&mut *db).await?;
            assert_eq!(
                agent_decision(&mut db, agent, target(), "POST")
                    .await
                    .unwrap()
                    .allowed,
                allowed
            );
        }
        // A broad approval must never mask an explicit method denial. A
        // global refusal also wins over an explicitly approved method.
        sqlx::query(
            "INSERT INTO public.permission_decisions(id,agent_id,permission_key,approver_user_id,
                question,allowed,answered_at)
             SELECT gen_random_uuid(),id,$2,user_id,'Synthetic global',true,now()
             FROM public.agents WHERE id=$1",
        )
        .bind(agent).bind(ALL).execute(&mut *db).await?;
        let rejected = agent_decision(&mut db, agent, target(), "POST").await.unwrap();
        assert_eq!(rejected.code, "permission_denied");
        assert_eq!(rejected.permission_keys, ["browser:v1:post:https://a.example.test:443"]);
        sqlx::query("UPDATE public.permission_decisions SET allowed=(permission_key<>$2) WHERE agent_id=$1")
            .bind(agent).bind(ALL).execute(&mut *db).await?;
        let rejected = agent_decision(&mut db, agent, target(), "POST").await.unwrap();
        assert_eq!(rejected.code, "permission_denied");
        assert_eq!(rejected.permission_keys, [ALL]);
        sqlx::query("DELETE FROM public.permission_decisions WHERE agent_id=$1 AND permission_key=$2")
            .bind(agent).bind(ALL).execute(&mut *db).await?;
        sqlx::query(
            "UPDATE public.connections SET active=false
             WHERE agent_id=$1 AND service_id=(SELECT id FROM public.services WHERE code='chat')",
        )
        .bind(agent)
        .execute(&mut *db)
        .await?;
        for _ in 0..2 {
            assert_eq!(
                agent_decision(&mut db, agent, target(), "PUT")
                    .await
                    .unwrap()
                    .code,
                "permission_required"
            );
        }
        let queued: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.messenger_interactions i
             JOIN public.permission_decisions p ON p.interaction_id=i.id
             WHERE i.agent_id=$1 AND i.status='QUEUED' AND i.kind='remembered_permission'
             AND i.metadata->>'permission_decision_id'=p.id::text
             AND i.metadata->>'always_key'=$2 AND p.allowed IS NULL",
        )
        .bind(agent)
        .bind(ALL)
        .fetch_one(&mut *db)
        .await?;
        assert_eq!(queued, 1);
        db.rollback().await?;
        Ok(())
    }
}
