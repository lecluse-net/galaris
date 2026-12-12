//! Input audit data is read explicitly by the launcher's manager, even for
//! shared definitions. An audit entry never confers access to its sources.
use std::{collections::HashMap, time::Duration};

use axum::{
    Json, Router,
    extract::{
        Path, Query, State,
        rejection::{PathRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    app::{document::canonical_data, file_share},
    core::{
        authorize,
        http::{ApiError, AppState, query_flag},
        user::Actor,
    },
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/processes/internal/runs/{id}/inputs/provenance",
        get(read),
    )
}

#[derive(Deserialize)]
struct Filters {
    name: String,
    history: Option<String>,
    before: Option<i64>,
    page_size: Option<i64>,
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    filters: Result<Query<Filters>, QueryRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid input provenance query",
        )
    };
    let Path(id) = path.map_err(|_| invalid())?;
    let Query(filters) = filters.map_err(|_| invalid())?;
    let history = query_flag(filters.history.as_deref())?.unwrap_or(false);
    let limit = filters.page_size.unwrap_or(50);
    let name = filters.name;
    if !(1..=500).contains(&limit)
        || filters.before.is_some_and(|id| id < 1)
        || name.chars().count() > 200
        || name.contains('\0')
    {
        return Err(invalid());
    }
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let graph = super::variable_history::read_graph(&mut tx, &actor, &headers, id, None).await?;
    let global = authorize::check_any_in(&mut *tx, &actor, &["AGENT_MANAGE_ALL"]).await?;
    let agent: i32 = sqlx::query_scalar(
        "SELECT launcher_agent_id FROM public.process_runs WHERE id=$1
           AND ($2 OR launcher_agent_id IN (
               SELECT id FROM public.agents WHERE user_id=$3 AND deleted_at IS NULL))",
    )
    .bind(id)
    .bind(global)
    .bind(actor.user.id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::FORBIDDEN,
            "Agent not found in the current management scope.",
        )
    })?;
    if !graph["nodes"]
        .as_array()
        .and_then(|nodes| nodes.iter().find(|node| node["kind"] == "start"))
        .and_then(|start| start["inputs"].as_array())
        .is_some_and(|inputs| inputs.iter().any(|key| key.as_str() == Some(name.as_str())))
    {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "Selected input not found",
        ));
    }

    // Release the database snapshot before consulting remote providers.
    let mut access = SourceAccess {
        state: &state,
        actor: &actor,
        agent,
        checked: HashMap::new(),
    };
    let body = if history {
        let mut rows: Vec<(i32, Value)> = sqlx::query_as(
            "SELECT id, payload->'changes'->$2::text FROM public.process_run_events
             WHERE run_id=$1 AND event_type='run.inputs.provenance'
               AND (payload->'changes') ? $2 AND ($3::bigint IS NULL OR id<$3)
             ORDER BY id DESC LIMIT $4",
        )
        .bind(id)
        .bind(&name)
        .bind(filters.before)
        .bind(limit + 1)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let next = if rows.len() > limit as usize {
            rows.pop();
            rows.last().map(|(event, _)| *event)
        } else {
            None
        };
        let mut entries = Vec::with_capacity(rows.len());
        for (event, mut origin) in rows {
            access.redact(&mut origin).await?;
            entries.push(json!({"event":event,"origin":origin}));
        }
        json!({"name":name,"entries":entries,"next_before":next,"historical":true})
    } else {
        let (origin, input): (Option<Value>, Option<String>) = sqlx::query_as(
            "SELECT input_provenance->$2::text, (input->$2::text)::text FROM public.process_runs WHERE id=$1",
        )
        .bind(id).bind(&name)
        .fetch_one(&mut *tx).await?;
        tx.commit().await?;
        let mut current = Value::Null;
        if let (Some(mut origin), Some(input)) = (origin, input)
            && let Ok(canonical) = canonical_data(&input)
            && origin["value_sha256"] == hex::encode(Sha256::digest(canonical.as_bytes()))
        {
            access.redact(&mut origin).await?;
            current = origin;
        }
        json!({"name":name,"current":current,"historical":false})
    };
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(body)))
}

struct SourceAccess<'a> {
    state: &'a AppState,
    actor: &'a Actor,
    agent: i32,
    checked: HashMap<String, bool>,
}

impl SourceAccess<'_> {
    async fn allowed(&mut self, uri: &str) -> Result<bool, ApiError> {
        if let Some(result) = self.checked.get(uri) {
            return Ok(*result);
        }
        if self.checked.len() >= 16 {
            return Ok(false);
        }
        let allowed = tokio::time::timeout(
            Duration::from_secs(2),
            file_share::can_inspect_source(self.state, self.actor, self.agent, uri),
        )
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Input provenance is temporarily unavailable; retry this read",
            )
        })?;
        self.checked.insert(uri.to_owned(), allowed);
        Ok(allowed)
    }

    async fn redact(&mut self, origin: &mut Value) -> Result<(), ApiError> {
        let mut pending = vec![(origin, true)];
        while let Some((part, root)) = pending.pop() {
            let Some(fields) = part.as_object_mut() else {
                continue;
            };
            if let Some(reference) = fields.get("reference") {
                let allowed = match reference.as_str() {
                    Some(uri) => self.allowed(uri).await?,
                    None => false,
                };
                if !allowed {
                    if root {
                        fields.remove("reference");
                    } else {
                        fields.clear();
                    }
                }
                fields.insert("accessible".into(), json!(allowed));
            }
            for (key, value) in fields.iter_mut() {
                match key.as_str() {
                    "resource" => pending.push((value, false)),
                    "conversion" => {
                        if let Some(source) = value.get_mut("source") {
                            pending.push((source, false));
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
pub(super) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    base: &str,
    run: Uuid,
    [owner, reader, denied]: [String; 3],
) {
    let url = format!("{base}/internal/runs/{run}/inputs/provenance?name=birth");
    let get = |token: &str, extra: &str| {
        client
            .get(format!("{url}{extra}"))
            .bearer_auth(token)
            .send()
    };
    for token in [&denied, &reader] {
        assert_eq!(
            get(token, "").await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let origin = json!({
        "kind":"human","reference":"file://private",
        "value_sha256":"df502739f8015325b8aeb2fa384bf8bd4b86da8887f7594702e6b4d77e116e03",
        "resource":{"reference":"file://private","checksum":"hidden"}
    });
    let old: (Value, Value, Value) = sqlx::query_as(
        "SELECT launch_snapshot,input,input_provenance FROM public.process_runs WHERE id=$1",
    )
    .bind(run)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE public.process_runs SET launch_snapshot=launch_snapshot || $2,
                input=$3, input_provenance=$4 WHERE id=$1",
    )
    .bind(run)
    .bind(json!({"definition":{"graph":{"nodes":[{"kind":"start","inputs":["birth"]}]}}}))
    .bind(json!({"birth":{"value":"2000-02-29","type":"date"}}))
    .bind(json!({"birth":origin}))
    .execute(pool)
    .await
    .unwrap();
    let value = get(&owner, "")
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(value["current"]["kind"], "human");
    assert_eq!(value["current"]["accessible"], false);
    assert_eq!(value["current"]["resource"], json!({"accessible":false}));
    for hidden in ["private", "hidden", "2000-02-29"] {
        assert!(!value.to_string().contains(hidden));
    }
    for entry in [json!({"kind":"default"}), origin] {
        sqlx::query(
            "INSERT INTO public.process_run_events(run_id,source,event_type,payload)
             VALUES($1,'native','run.inputs.provenance',$2)",
        )
        .bind(run)
        .bind(json!({"changes":{"birth":entry}}))
        .execute(pool)
        .await
        .unwrap();
    }
    let page = get(&owner, "&history=true&page_size=1")
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(page["entries"][0]["origin"], value["current"]);
    let cursor = page["next_before"].as_i64().unwrap();
    let prior = get(&owner, &format!("&history=true&before={cursor}"))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(prior["entries"][0]["origin"]["kind"], "default");
    assert!(prior["next_before"].is_null());
    sqlx::query("UPDATE public.process_runs SET input='{}' WHERE id=$1")
        .bind(run)
        .execute(pool)
        .await
        .unwrap();
    let stale = get(&owner, "")
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        stale,
        json!({"name":"birth","historical":false,"current":null})
    );
    sqlx::query("UPDATE public.process_runs SET launch_snapshot=$2,input=$3,input_provenance=$4 WHERE id=$1")
        .bind(run).bind(old.0).bind(old.1).bind(old.2).execute(pool).await.unwrap();
}
