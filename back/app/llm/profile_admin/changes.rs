//! Serialize profile edits, including the selected profile, the unique fallback
//! and the vector index callback. Publish changes only after commit.
use crate::core::authorize::ActorGrants as _;
use super::{
    EDIT, OnVectorChange, clean_label, invalid, missing, profile_selection, provider_admin,
};
use crate::{
    app::llm::{configured_models, discovery},
    core::{dbadmin::DbAdminError, http::ApiError, params, user::Actor},
};
use axum::http::{HeaderMap, StatusCode};
use profile_selection::CURRENT_PROFILE_PARAM as CURRENT;
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use std::collections::BTreeSet;

const TIER_COLUMNS: &[&str] = &[
    "text_ultra_low_reasoning_effort",
    "text_low_reasoning_effort",
    "text_standard_reasoning_effort",
    "text_high_reasoning_effort",
];

async fn lock_changes(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('app.llm.profile-code'))")
        .execute(conn)
        .await?;
    Ok(())
}

async fn label_available(conn: &mut PgConnection, label: &str, id: i32) -> Result<(), ApiError> {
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

pub(in crate::app::llm) async fn next_code(
    conn: &mut PgConnection,
    label: &str,
    used: &BTreeSet<String>,
) -> Result<String, sqlx::Error> {
    let normalized: String = sqlx::query_scalar("SELECT normalize($1,NFKD)")
        .bind(code_candidate(label))
        .fetch_one(conn)
        .await?;
    Ok(unique_code(&normalized, used))
}

fn code_candidate(label: &str) -> String {
    label
        .to_lowercase()
        .replace('œ', "oe")
        .replace('æ', "ae")
        .replace('ß', "ss")
        .replace('ø', "o")
        .replace('ł', "l")
        .replace('đ', "d")
}

fn unique_code(normalized: &str, used: &BTreeSet<String>) -> String {
    let base = ascii_code(normalized);
    let mut code = base.clone();
    let mut suffix = 2;
    while used.contains(&code) {
        let marker = format!("-{suffix}");
        code = format!("{}{marker}", &base[..base.len().min(100 - marker.len())]);
        suffix += 1;
    }
    code
}

async fn begin(
    pool: &PgPool,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    let mut tx = pool.begin().await?;
    lock_changes(&mut tx).await?;
    actor.lock_grant(&mut tx, headers, EDIT).await?;
    Ok(tx)
}

pub(super) async fn create(
    pool: &PgPool,
    actor: &Actor,
    headers: &HeaderMap,
    label: &str,
) -> Result<Value, ApiError> {
    let mut tx = begin(pool, actor, headers).await?;
    let (taken, normalized, codes): (bool, String, Vec<String>) = sqlx::query_as(
        "SELECT coalesce(bool_or(label=$1),false), normalize($2,NFKD),
                coalesce(array_agg(code::text), ARRAY[]::text[])
         FROM public.llm_profiles",
    )
    .bind(label)
    .bind(code_candidate(label))
    .fetch_one(&mut *tx)
    .await?;
    if taken {
        return Err(invalid("A profile already uses this label"));
    }
    let code = unique_code(&normalized, &codes.into_iter().collect());
    let mut p = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles AS p(label,code,created_at,updated_at)
        VALUES($1,$2,now(),now()) RETURNING to_jsonb(p)-'is_default_fallback'",
    )
    .bind(label)
    .bind(code)
    .fetch_one(&mut *tx)
    .await?;
    configured_models::normalize_dates(&mut p)?;
    crate::core::store::Invalidation::tables(&["llm_profiles", "llms", "llm_providers"])
        .commit(tx)
        .await?;
    Ok(p)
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
        _ => None,
    }
}

pub(super) async fn update(
    pool: &PgPool,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
    listener: Option<OnVectorChange>,
    raw: Map<String, Value>,
) -> Result<Value, ApiError> {
    let mut tx = begin(pool, actor, headers).await?;
    let label = match raw.get("label") {
        None | Some(Value::Null) => None,
        Some(value) => {
            Some(clean_label(value.as_str().ok_or_else(|| {
                provider_admin::invalid("Invalid profile label")
            })?)?)
        }
    };
    if let Some(label) = label {
        label_available(&mut tx, label, id).await?;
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
    let model_info: Vec<(i32, String, Value)> = if models_to_lock.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            "SELECT id,primary_capability,service_capabilities FROM public.llms
             WHERE id=ANY($1) AND deleted_at IS NULL ORDER BY id FOR SHARE",
        )
        .bind(models_to_lock.into_iter().collect::<Vec<_>>())
        .fetch_all(&mut *tx)
        .await?
    };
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
        return unchanged(tx, id, headers).await;
    }
    let notify = if let (Some(listener), Some(model)) = (
        listener,
        updates.get("vector_llm_id").and_then(Value::as_i64),
    ) {
        let before = lock_profile(&mut tx, id, headers).await?;
        let current = profile_selection::lock_current_profile_id(&mut tx).await?;
        (before.map(i64::from) != Some(model) && current == Some(id)).then_some(listener)
    } else {
        None
    };
    // Only keys copied from the typed profile contract become SQL identifiers.
    let assignments = updates
        .keys()
        .map(|key| format!("{key}=v.{key}"))
        .collect::<Vec<_>>()
        .join(", ");
    let Some(mut p) = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "UPDATE public.llm_profiles AS p
         SET {assignments},updated_at=now()
         FROM jsonb_populate_record(NULL::public.llm_profiles,$2) v
         WHERE p.id=$1 AND NOT (to_jsonb(p) @> $2)
         RETURNING to_jsonb(p)-'is_default_fallback'",
    )))
    .bind(id)
    .bind(Value::Object(updates))
    .fetch_optional(&mut *tx)
    .await?
    else {
        return unchanged(tx, id, headers).await;
    };
    configured_models::normalize_dates(&mut p)?;
    if let Some(callback) = notify {
        (callback.0)(&mut tx).await?;
    }
    crate::core::store::Invalidation::tables(&["llm_profiles", "llms", "llm_providers"])
        .commit(tx)
        .await?;
    Ok(p)
}

async fn unchanged(
    mut tx: Transaction<'_, Postgres>,
    id: i32,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    let profile: discovery::Profile =
        sqlx::query_as("SELECT * FROM public.llm_profiles WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| missing(id, headers))?;
    tx.commit().await?;
    Ok(json!(profile))
}

pub(super) async fn set_fallback(
    pool: &PgPool,
    actor: &Actor,
    headers: &HeaderMap,
    selected: Option<i32>,
) -> Result<(), ApiError> {
    let mut tx = begin(pool, actor, headers).await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('app.llm.default-fallback-profile'))")
        .execute(&mut *tx)
        .await?;
    if let Some(id) = selected {
        let current: bool = sqlx::query_scalar(
            "SELECT is_default_fallback FROM public.llm_profiles WHERE id=$1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| missing(id, headers))?;
        if current {
            tx.commit().await?;
            return Ok(());
        }
    }
    // Clear first to respect the unique default constraint.
    let cleared = sqlx::query(
        "UPDATE public.llm_profiles SET is_default_fallback=false,updated_at=now()
         WHERE is_default_fallback",
    )
    .execute(&mut *tx)
    .await?;
    if let Some(id) = selected {
        sqlx::query(
            "UPDATE public.llm_profiles SET is_default_fallback=true,updated_at=now()
             WHERE id=$1",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
    } else if cleared.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(());
    }
    crate::core::store::commit(tx, pool, &["llm_profiles"]).await?;
    Ok(())
}

async fn lock_profile(
    conn: &mut PgConnection,
    id: i32,
    headers: &HeaderMap,
) -> Result<Option<i32>, ApiError> {
    sqlx::query_scalar::<_, Option<i32>>(
        "SELECT vector_llm_id FROM public.llm_profiles WHERE id=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(conn)
    .await?
    .ok_or_else(|| missing(id, headers))
}

async fn select_current(conn: &mut PgConnection, id: i32) -> Result<bool, sqlx::Error> {
    params::set_value_if_changed(conn, CURRENT, &id.to_string()).await
}

pub(super) async fn activate(
    pool: &PgPool,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
    listener: Option<OnVectorChange>,
) -> Result<(), ApiError> {
    let mut tx = begin(pool, actor, headers).await?;
    let vector = lock_profile(&mut tx, id, headers).await?;
    let changed = select_current(&mut tx, id).await?;
    if let (Some(_), Some(callback)) = (vector, listener) {
        (callback.0)(&mut tx).await?;
    }
    if changed {
        crate::core::store::commit(tx, pool, &["params"]).await?;
    } else {
        tx.commit().await?;
    }
    Ok(())
}

pub(super) async fn remove(
    pool: &PgPool,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
    listener: Option<OnVectorChange>,
) -> Result<(), ApiError> {
    let mut tx = begin(pool, actor, headers).await?;
    let rows: Vec<(i32, Option<i32>)> = sqlx::query_as(
        "SELECT id,vector_llm_id FROM public.llm_profiles
         WHERE id=$1 OR id=(SELECT id FROM public.llm_profiles WHERE id<>$1 ORDER BY id LIMIT 1)
         ORDER BY (id=$1) DESC FOR UPDATE",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    if rows.first().map(|r| r.0) != Some(id) {
        return Err(missing(id, headers));
    }
    let (replacement, vector) = rows.get(1).copied()
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT,crate::core::http::localized(headers,[
            "Cannot delete the last profile: at least one profile must always exist",
            "Impossible de supprimer le dernier profil : au moins un profil doit toujours exister",
            "至少需要保留一个配置。",
        ])))?;
    let current = params::lock_for_update(&mut tx, CURRENT)
        .await?
        .and_then(|row| row.0);
    if current.is_some_and(|value| value.trim().parse().ok() == Some(id)) {
        select_current(&mut tx, replacement).await?;
        if let (Some(_), Some(callback)) = (vector, listener) {
            (callback.0)(&mut tx).await?;
        }
    }
    sqlx::query("DELETE FROM public.llm_profiles WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    crate::core::store::Invalidation::tables(&["llm_profiles", "llms", "llm_providers", "agents", "params"])
        .commit(tx)
        .await?;
    Ok(())
}

pub(in crate::app::llm) async fn seed(conn: &mut PgConnection) -> Result<(), DbAdminError> {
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
    let current = params::lock_for_update(conn, CURRENT)
        .await?
        .and_then(|row| row.0)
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
