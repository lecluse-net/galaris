//! Write a validated patch to a locked account. Parameters never outlive
//! the caller's transaction, including during delegated administration.

use super::{
    administration::{invalid, missing},
    parameters::{self, GlobalParams, LocalParams, MANAGEMENT_SCOPE, WORK_DELEGATION_SCOPE},
};
use crate::{
    app::services::management_read::ConnectionConfiguration,
    core::{events::Fact, http::ApiError, params::crypto::Encryption},
};
use axum::http::HeaderMap;
use serde_json::{Value, json};
use sqlx::PgConnection;
use std::collections::BTreeMap;

/// A tool already holding the account lock can pin a delegation parameter
/// until it either commits its action or drops the transaction.
pub(crate) async fn lock_param(
    db: &mut PgConnection,
    connection: i32,
    param: &str,
) -> Result<Option<String>, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, Option<String>>(
        "SELECT param_value FROM public.connection_params
         WHERE connection_id=$1 AND param_name=$2 FOR SHARE",
    )
    .bind(connection)
    .bind(param)
    .fetch_optional(db)
    .await?
    .flatten())
}

/// Bind an exact or unambiguous active account. Read its management scope
/// in a fresh statement, after any concurrent account writer has committed.
pub(crate) async fn lock_management_account(
    db: &mut PgConnection,
    agent: i32,
    service: &str,
    connection: Option<i32>,
) -> Result<Option<(i32, i32, String)>, sqlx::Error> {
    let rows = sqlx::query_as::<_, (i32, i32)>(
        "SELECT c.id,s.id FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND s.code=$2 AND c.active AND ($3::int IS NULL OR c.id=$3)
         ORDER BY c.id LIMIT 2 FOR SHARE OF c,s",
    )
    .bind(agent)
    .bind(service)
    .bind(connection)
    .fetch_all(&mut *db)
    .await?;
    let [(id, service)] = rows.as_slice() else {
        return Ok(None);
    };
    let scope = lock_param(db, *id, MANAGEMENT_SCOPE)
        .await?
        .unwrap_or_else(|| "personal".into());
    Ok(Some((*id, *service, scope)))
}

#[derive(Default)]
pub(super) struct StoredParams {
    pub(super) values: Vec<Value>,
    pub(super) changed: bool,
    pub(super) written: bool,
    pub(super) facts: Vec<Fact>,
}

fn scope_change(
    schema: &Value,
    name: &str,
    previous: Option<&str>,
    next: Option<&str>,
) -> Option<Fact> {
    let fact = match name {
        MANAGEMENT_SCOPE => Fact::ConnectionScopeChanged,
        WORK_DELEGATION_SCOPE => Fact::ConnectionDelegationChanged,
        _ => return None,
    };
    let default = schema["params"][name]["default"].as_str();
    (previous.or(default) != next.or(default)).then_some(fact)
}

/// Deleting a delegation restores its declared default, which may change
/// effective access. Emit the corresponding scope event only in that case.
pub(super) async fn remove(
    db: &mut PgConnection,
    connection: i32,
    name: &str,
    schema: &Value,
    headers: &HeaderMap,
) -> Result<Vec<Fact>, ApiError> {
    let previous: Option<String> = sqlx::query_scalar(
        "DELETE FROM public.connection_params WHERE connection_id=$1 AND param_name=$2 RETURNING param_value",
    )
    .bind(connection)
    .bind(name)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| missing(headers))?;
    let mut facts = vec![Fact::ConnectionParameterRemoved];
    facts.extend(scope_change(schema, name, previous.as_deref(), None));
    Ok(facts)
}

/// Missing voice consent is equivalent to false. The caller holds the
/// locked Chat account, so the subquery sees its exact previous state.
pub(super) async fn set_auto_answer(
    db: &mut PgConnection,
    id: i32,
    enabled: bool,
) -> Result<StoredParams, sqlx::Error> {
    let previous: Option<bool> = sqlx::query_scalar(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'voice.auto_answer',$2)
         ON CONFLICT (connection_id,param_name) DO UPDATE SET param_value=EXCLUDED.param_value
         WHERE connection_params.param_value IS DISTINCT FROM EXCLUDED.param_value
         RETURNING EXISTS(SELECT FROM public.connection_params AS prior
            WHERE prior.connection_id=$1 AND prior.param_name='voice.auto_answer' AND prior.param_value='true')",
    )
    .bind(id)
    .bind(enabled.to_string())
    .fetch_optional(db)
    .await?;
    let changed = previous.is_some_and(|value| value != enabled);
    Ok(StoredParams {
        changed,
        written: previous.is_some(),
        facts: changed
            .then_some(Fact::ConnectionAutoAnswerChanged)
            .into_iter()
            .collect(),
        ..Default::default()
    })
}

/// A PATCH requires a pre-existing row. The same read supplies its stable
/// ID and the old values needed for masking, comparisons and scope events.
pub(super) async fn save(
    db: &mut PgConnection,
    encryption: Option<&Encryption>,
    id: i32,
    configuration: &ConnectionConfiguration,
    params: LocalParams,
    delegated: bool,
    patch: Option<&HeaderMap>,
) -> Result<StoredParams, ApiError> {
    if params.is_empty() {
        return Ok(StoredParams::default());
    }
    let mut ids = BTreeMap::new();
    let mut before = LocalParams::new();
    let rows = sqlx::query_as::<_, (i32, String, Option<String>)>(
        "SELECT id,param_name,param_value FROM public.connection_params
         WHERE connection_id=$1 AND param_name=ANY($2)",
    )
    .bind(id)
    .bind(params.keys().map(String::as_str).collect::<Vec<_>>())
    .fetch_all(&mut *db)
    .await?;
    for (parameter, name, value) in rows {
        ids.insert(name.clone(), parameter);
        before.insert(name, value);
    }
    if let Some(headers) = patch
        && before.len() != params.len()
    {
        return Err(missing(headers));
    }
    let globals: GlobalParams = if configuration.globals.is_null() {
        GlobalParams::new()
    } else {
        serde_json::from_value(configuration.globals.clone()).map_err(|_| ApiError::internal())?
    };
    let mut bounds = Vec::new();
    if let Some(name) = configuration.calendar["param_map"]["sync_interval_hours"].as_str() {
        bounds.push((name, 1, 8760));
    }
    if let Some(name) = configuration.mail["param_map"]["poll_interval_minutes"].as_str() {
        bounds.push((name, 1, 1440));
    }
    let schema = &configuration.schema;
    let next = parameters::prepare_local_changes(
        schema, &globals, &before, params, delegated, &bounds, encryption,
    )
    .map_err(invalid)?;
    let mut saved = StoredParams::default();
    let mut names = Vec::new();
    let mut values = Vec::new();
    for (name, value) in &next {
        let previous = before.get(name);
        let old = previous.and_then(Option::as_deref);
        let new = value.as_deref();
        if previous.is_none() || !parameters::same_value(schema, name, old, new, encryption) {
            saved.changed = true;
            saved.facts.extend(scope_change(schema, name, old, new));
        } else if old == new
            || old.is_some_and(|text| encryption.is_some_and(|key| key.decrypt(text).is_ok()))
        {
            continue;
        }
        // A re-submitted historical clear secret still needs sealing even
        // when its effective value did not change.
        names.push(name.as_str());
        values.push(new);
    }
    if !names.is_empty() {
        let updated = sqlx::query_as::<_, (String, i32)>(
            "INSERT INTO public.connection_params(connection_id,param_name,param_value)
             SELECT $1,name,value FROM unnest($2::text[],$3::text[]) p(name,value)
             ON CONFLICT(connection_id,param_name) DO UPDATE SET param_value=EXCLUDED.param_value
             RETURNING param_name,id",
        )
        .bind(id)
        .bind(names)
        .bind(values)
        .fetch_all(db)
        .await?;
        ids.extend(updated);
        saved.written = true;
    }
    let (sanitized, _) = parameters::public_locals(schema, next, encryption);
    for (name, value) in sanitized {
        let parameter = ids.get(&name).ok_or_else(ApiError::internal)?;
        saved.values.push(json!({
            "id":parameter, "connection_id":id, "param_name":name, "param_value":value,
        }));
    }
    Ok(saved)
}
