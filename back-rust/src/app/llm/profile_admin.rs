use std::collections::BTreeSet;

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool};

use super::{inference_router::require_llm_api, profile_selection, provider_admin};
use crate::core::{
    authorize,
    dbadmin::DbAdminError,
    http::{ApiError, AppState},
    params,
    user::Actor,
};

use profile_selection::CURRENT_PROFILE_PARAM as CURRENT;
const READ: &[&str] = &["LLM_PROFILE_ACCESS", "LLM_PROFILE_EDIT"];
const EDIT: &[&str] = &["LLM_PROFILE_EDIT"];
const TIER_COLUMNS: &[&str] = &[
    "text_ultra_low_reasoning_effort",
    "text_low_reasoning_effort",
    "text_standard_reasoning_effort",
    "text_high_reasoning_effort",
];

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/llm-profiles", get(list).post(create))
        .route("/api/llm-profiles/default-fallback", put(set_fallback))
        .route(
            "/api/llm-profiles/{id}",
            get(read).put(update).delete(remove),
        )
        .route("/api/llm-profiles/{id}/use", post(activate))
        .route("/api/profile/models", get(selectors))
        .route("/api/profile/openai/models", get(openai_selectors))
        .route("/api/profile/anthropic/v1/models", get(anthropic_selectors))
        .route("/api/llm/openai/models", get(openai_models))
}

fn missing(id: i32) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        format!("Model profile {id} not found"),
    )
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message)
}

async fn require(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    codes: &[&str],
) -> Result<(), ApiError> {
    authorize::require_any(&state.pool, actor, headers, codes).await
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, READ).await?;
    let profiles: Vec<(bool, Value)> = sqlx::query_as(
        "SELECT is_default_fallback,to_jsonb(p)-'is_default_fallback' FROM public.llm_profiles p ORDER BY id",
    ).fetch_all(&state.pool).await?;
    let fallback = profiles
        .iter()
        .find(|(is_fallback, _)| *is_fallback)
        .map(|(_, profile)| &profile["id"]);
    let selected = params::stored_value(&state.pool, CURRENT)
        .await?
        .and_then(|value| value.trim().parse::<i32>().ok());
    Ok(Json(json!({
        "profiles":profiles.iter().map(|(_,profile)|profile).collect::<Vec<_>>(),
        "current_profile_id":selected,"default_fallback_profile_id":fallback,
    })))
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, READ).await?;
    Ok(Json(profile(&state.pool, id).await?))
}

async fn profile(pool: &PgPool, id: i32) -> Result<Value, ApiError> {
    sqlx::query_scalar(
        "SELECT to_jsonb(p)-'is_default_fallback' FROM public.llm_profiles p WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| missing(id))
}

fn clean_label(label: &str) -> Result<&str, ApiError> {
    let label = label.trim();
    if label.is_empty() || label.chars().count() > 100 {
        return Err(provider_admin::invalid(
            "A profile label must contain 1 to 100 characters",
        ));
    }
    Ok(label)
}

async fn lock_changes(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('app.llm.profile-code'))")
        .execute(conn)
        .await?;
    Ok(())
}

async fn label_available(
    conn: &mut PgConnection,
    label: &str,
    id: Option<i32>,
) -> Result<(), ApiError> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.llm_profiles WHERE label=$1 AND id IS DISTINCT FROM $2)",
    )
    .bind(label)
    .bind(id)
    .fetch_one(conn)
    .await?;
    if exists {
        return Err(invalid("A profile already uses this label"));
    }
    Ok(())
}

fn ascii_code(normalized: &str) -> String {
    let mut result = String::new();
    for letter in normalized.chars().filter(char::is_ascii) {
        if letter.is_ascii_whitespace() || letter == '-' {
            if !result.ends_with('-') {
                result.push('-');
            }
        } else if letter.is_ascii_lowercase() || letter.is_ascii_digit() || letter == '_' {
            result.push(letter);
        }
    }
    let base = result.trim_matches(['-', '_']);
    if base.is_empty() {
        "profil".into()
    } else {
        base[..base.len().min(100)].into()
    }
}

pub(super) async fn next_code(
    conn: &mut PgConnection,
    label: &str,
    used: &BTreeSet<String>,
) -> Result<String, sqlx::Error> {
    let candidate = label
        .to_lowercase()
        .replace('œ', "oe")
        .replace('æ', "ae")
        .replace('ß', "ss")
        .replace('ø', "o")
        .replace('ł', "l")
        .replace('đ', "d");
    let normalized: String = sqlx::query_scalar("SELECT normalize($1,NFKD)")
        .bind(candidate)
        .fetch_one(conn)
        .await?;
    let base = ascii_code(&normalized);
    let mut code = base.clone();
    let mut suffix = 2;
    while used.contains(&code) {
        let marker = format!("-{suffix}");
        code = format!("{}{marker}", &base[..base.len().min(100 - marker.len())]);
        suffix += 1;
    }
    Ok(code)
}

#[derive(Deserialize)]
struct Label {
    label: String,
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(input): Json<Label>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    require(&state, &actor, &headers, EDIT).await?;
    let label = clean_label(&input.label)?;
    let mut tx = state.pool.begin().await?;
    lock_changes(&mut tx).await?;
    label_available(&mut tx, label, None).await?;
    let used: BTreeSet<String> = sqlx::query_scalar("SELECT code FROM public.llm_profiles")
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();
    let code = next_code(&mut tx, label, &used).await?;
    let p = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles AS p(label,code,created_at,updated_at)
        VALUES($1,$2,now(),now()) RETURNING to_jsonb(p)-'is_default_fallback'",
    )
    .bind(label)
    .bind(code)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(p)))
}

fn required_capability(field: &str) -> Option<&str> {
    match field {
        "text_ultra_low_llm_id"
        | "text_low_llm_id"
        | "text_standard_llm_id"
        | "text_high_llm_id" => Some("chat"),
        "decision_llm_id" => Some("decision"),
        "sound_generation_llm_id" => Some("sound_generation"),
        "music_generation_llm_id" => Some("music_generation"),
        "video_generation_llm_id" => Some("video_generation"),
        _ => None,
    }
}

async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(raw): Json<Map<String, Value>>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, EDIT).await?;
    let mut tx = state.pool.begin().await?;
    lock_changes(&mut tx).await?;
    let label = match raw.get("label") {
        None | Some(Value::Null) => None,
        Some(value) => {
            Some(clean_label(value.as_str().ok_or_else(|| {
                provider_admin::invalid("Invalid profile label")
            })?)?)
        }
    };
    if let Some(label) = label {
        label_available(&mut tx, label, Some(id)).await?;
    }

    let mut updates = Map::new();
    let mut models_to_lock = BTreeSet::new();
    for column in profile_selection::model_columns() {
        let Some(value) = raw.get(column) else {
            continue;
        };
        if !value.is_null() {
            let model = value
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .ok_or_else(|| invalid(format!("Invalid model for {column}")))?;
            models_to_lock.insert(model);
        }
        updates.insert(column.into(), value.clone());
    }
    let model_info: Vec<(i32, String, Value)> = sqlx::query_as(
        "SELECT id,primary_capability,service_capabilities FROM public.llms
        WHERE id=ANY($1) AND deleted_at IS NULL ORDER BY id FOR SHARE",
    )
    .bind(models_to_lock.into_iter().collect::<Vec<_>>())
    .fetch_all(&mut *tx)
    .await?;
    for (column, id) in &updates {
        if let Some(id) = id.as_i64() {
            let selected = model_info
                .iter()
                .find(|(model, _, _)| i64::from(*model) == id);
            if selected.is_none_or(|(_, primary, caps)| {
                required_capability(column).is_some_and(|required| {
                    primary != required
                        && !caps
                            .as_array()
                            .is_some_and(|items| items.iter().any(|item| item == required))
                })
            }) {
                return Err(invalid(format!("Invalid model for {column}")));
            }
        }
    }
    for &column in TIER_COLUMNS {
        if let Some(value) = raw.get(column) {
            if !value.is_null()
                && !matches!(
                    value.as_str(),
                    Some("none" | "low" | "medium" | "high" | "xhigh" | "max")
                )
            {
                return Err(provider_admin::invalid("Invalid reasoning effort"));
            }
            updates.insert(column.into(), value.clone());
        }
    }
    if let Some(value) = raw.get("decision_fallback_policy") {
        if !matches!(value.as_str(), Some("disabled" | "text_on_failure")) {
            return Err(provider_admin::invalid("Invalid decision fallback policy"));
        }
        updates.insert("decision_fallback_policy".into(), value.clone());
    }
    if let Some(label) = label {
        updates.insert("label".into(), json!(label));
    }
    if updates.is_empty() {
        tx.commit().await?;
        return Ok(Json(profile(&state.pool, id).await?));
    }
    // Only keys copied from the typed profile contract become SQL identifiers.
    let assignments = updates
        .keys()
        .map(|key| format!("{key}=v.{key}"))
        .collect::<Vec<_>>()
        .join(", ");
    let p:Value=sqlx::query_scalar(&format!("UPDATE public.llm_profiles AS p
        SET {assignments},updated_at=now() FROM jsonb_populate_record(NULL::public.llm_profiles,$2) v
        WHERE p.id=$1 RETURNING to_jsonb(p)-'is_default_fallback'"))
        .bind(id).bind(Value::Object(updates)).fetch_optional(&mut *tx).await?.ok_or_else(||missing(id))?;
    tx.commit().await?;
    Ok(Json(p))
}

#[derive(Deserialize)]
struct Fallback {
    default_fallback_profile_id: Value,
}

async fn set_fallback(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(input): Json<Fallback>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, EDIT).await?;
    let selected = if input.default_fallback_profile_id.is_null() {
        None
    } else {
        Some(
            input
                .default_fallback_profile_id
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .filter(|n| *n > 0)
                .ok_or_else(|| provider_admin::invalid("Invalid fallback profile"))?,
        )
    };
    let mut tx = state.pool.begin().await?;
    lock_changes(&mut tx).await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('app.llm.default-fallback-profile'))")
        .execute(&mut *tx)
        .await?;
    if let Some(id) = selected {
        lock_profile(&mut tx, id).await?;
    }
    sqlx::query(
        "UPDATE public.llm_profiles SET is_default_fallback=false,updated_at=now()
        WHERE is_default_fallback AND id IS DISTINCT FROM $1",
    )
    .bind(selected)
    .execute(&mut *tx)
    .await?;
    if let Some(id) = selected {
        sqlx::query(
            "UPDATE public.llm_profiles SET is_default_fallback=true,updated_at=now()
            WHERE id=$1 AND NOT is_default_fallback",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(json!({"default_fallback_profile_id":selected})))
}

async fn lock_profile(conn: &mut PgConnection, id: i32) -> Result<(), ApiError> {
    sqlx::query_scalar::<_, i32>("SELECT id FROM public.llm_profiles WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| missing(id))?;
    Ok(())
}

async fn select_current(conn: &mut PgConnection, id: i32) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.params(name,value) VALUES($1,$2) ON CONFLICT(name) DO UPDATE
        SET value=EXCLUDED.value WHERE params.value IS DISTINCT FROM EXCLUDED.value",
    )
    .bind(CURRENT)
    .bind(id.to_string())
    .execute(conn)
    .await?;
    Ok(())
}

async fn activate(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    require(&state, &actor, &headers, EDIT).await?;
    let mut tx = state.pool.begin().await?;
    lock_changes(&mut tx).await?;
    lock_profile(&mut tx, id).await?;
    select_current(&mut tx, id).await?;
    tx.commit().await?;
    Ok(Json(json!({"profile_id":id,"current_profile_id":id})))
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    require(&state, &actor, &headers, EDIT).await?;
    let mut tx = state.pool.begin().await?;
    lock_changes(&mut tx).await?;
    lock_profile(&mut tx, id).await?;
    let replacement: Option<i32> =
        sqlx::query_scalar("SELECT id FROM public.llm_profiles WHERE id<>$1 ORDER BY id LIMIT 1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    let replacement = replacement
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "The last profile cannot be deleted"))?;
    let current: Option<String> = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name=$1 FOR UPDATE",
    )
    .bind(CURRENT)
    .fetch_optional(&mut *tx)
    .await?
    .flatten();
    if current.is_some_and(|value| value.trim().parse().ok() == Some(id)) {
        select_current(&mut tx, replacement).await?;
    }
    sqlx::query("DELETE FROM public.llm_profiles WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn selectors(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_llm_api(&state, &actor, &headers).await?;
    Ok(openai_payload(
        selector_rows(&state.pool, &["chat", "embedding", "decision"]).await?,
    ))
}

async fn openai_selectors(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_llm_api(&state, &actor, &headers).await?;
    Ok(openai_payload(
        selector_rows(&state.pool, &["chat", "embedding"]).await?,
    ))
}

async fn anthropic_selectors(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_llm_api(&state, &actor, &headers).await?;
    let rows = selector_rows(&state.pool, &["chat"]).await?;
    let first = rows.first().map(|(id, _)| id);
    let last = rows.last().map(|(id, _)| id);
    let data: Vec<_> = rows
        .iter()
        .map(|(id, _)| {
            json!({
                "id":id,"type":"model","display_name":id,"created_at":"1970-01-01T00:00:00Z",
            })
        })
        .collect();
    Ok(Json(
        json!({"data":data,"has_more":false,"first_id":first,"last_id":last}),
    ))
}

fn openai_payload(rows: Vec<(String, Option<i32>)>) -> Json<Value> {
    let data: Vec<_> = rows
        .into_iter()
        .map(|(id, context)| {
            json!({
                "id":id,"object":"model","created":0,"owned_by":"galaris","context_length":context,
            })
        })
        .collect();
    Json(json!({"object":"list","data":data}))
}

async fn openai_models(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_llm_api(&state, &actor, &headers).await?;
    let rows: Vec<(String, Option<i32>, String)> = sqlx::query_as(
        "SELECT l.code,l.context_length,p.name FROM public.llms l JOIN public.llm_providers p
        ON p.id=l.llm_provider_id AND p.deleted_at IS NULL
        WHERE l.deleted_at IS NULL AND l.service_capabilities ? 'chat' ORDER BY l.label,l.id",
    )
    .fetch_all(&state.pool)
    .await?;
    let data: Vec<_> = rows
        .into_iter()
        .map(|(id, context, provider)| {
            json!({
                "id":id,"object":"model","created":0,"owned_by":provider,"context_length":context,
            })
        })
        .collect();
    Ok(Json(json!({"object":"list","data":data})))
}

async fn selector_rows(
    pool: &PgPool,
    capabilities: &[&str],
) -> Result<Vec<(String, Option<i32>)>, sqlx::Error> {
    let rows: Vec<(String,Option<i32>)> = sqlx::query_as(
        "SELECT p.code || '/' || x.usage,l.context_length FROM public.llm_profiles p
        CROSS JOIN LATERAL (VALUES (1,'text/ultra-low','chat',p.text_ultra_low_llm_id),
            (2,'text/low','chat',p.text_low_llm_id),(3,'text/standard','chat',p.text_standard_llm_id),
            (4,'text/default','chat',p.text_standard_llm_id),(5,'text/high','chat',p.text_high_llm_id),
            (6,'embedding/default','embedding',p.vector_llm_id),(7,'decision/default','decision',p.decision_llm_id))
        AS x(position,usage,capability,model_id)
        JOIN public.llms l ON l.id=x.model_id AND l.deleted_at IS NULL
        JOIN public.llm_providers c ON c.id=l.llm_provider_id AND c.deleted_at IS NULL AND c.is_active
        WHERE x.capability=ANY($1) AND (l.primary_capability=x.capability OR l.service_capabilities ? x.capability)
        ORDER BY p.code,x.position"
    ).bind(capabilities).fetch_all(pool).await?;
    Ok(rows)
}

pub(super) async fn seed(conn: &mut PgConnection) -> Result<(), DbAdminError> {
    lock_changes(conn).await?;
    let first =
        sqlx::query_scalar::<_, i32>("SELECT id FROM public.llm_profiles ORDER BY id LIMIT 1")
            .fetch_optional(&mut *conn)
            .await?;
    let first = if let Some(id) = first {
        id
    } else {
        sqlx::query_scalar(
            "INSERT INTO public.llm_profiles(label,code,created_at,updated_at)
            VALUES('Défaut','defaut',now(),now()) RETURNING id",
        )
        .fetch_one(&mut *conn)
        .await?
    };
    let current = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name=$1 FOR UPDATE",
    )
    .bind(CURRENT)
    .fetch_optional(&mut *conn)
    .await?
    .flatten()
    .and_then(|value| value.trim().parse::<i32>().ok());
    if let Some(id) = current {
        let exists = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.llm_profiles WHERE id=$1)",
        )
        .bind(id)
        .fetch_one(&mut *conn)
        .await?;
        if exists {
            return Ok(());
        }
    }
    select_current(conn, first).await?;
    Ok(())
}
