//! Administration of optional local definitions. A definition cannot move
//! credentials to another endpoint or bypass a provider's activation.
use super::{
    catalog_validation, configuration_fields,
    definition_update::{self, Outcome},
    management_read,
    mcp_preview::candidates,
    native_capabilities::ServiceChange as Op,
    service_detail::HUMAN_ONLY,
    service_reads::{references, version},
};
use crate::{app::harness::contracts::InferenceError, core::params::crypto::Encryption};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: InferenceError = InferenceError::Forbidden;
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

pub(super) fn code(op: Op, args: &Value) -> Result<&str, InferenceError> {
    let code = if op == Op::Add {
        &args["definition"]["code"]
    } else {
        &args["service_code"]
    }
    .as_str()
    .ok_or(DENIED)?;
    if code.len() > 100
        || !code.starts_with(|c: char| c.is_ascii_lowercase())
        || !code
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        || HUMAN_ONLY.contains(&code)
        || configuration_fields::reserved_external_code(code)
        || !management_read::can_edit_service(code, true)
    {
        return Err(DENIED);
    }
    if op != Op::Remove {
        let data = if op == Op::Add {
            &args["definition"]
        } else {
            &args["changes"]
        };
        let fields = data.as_object().ok_or(DENIED)?;
        if fields.is_empty()
            || fields.keys().any(|k| {
                !matches!(k.as_str(), "label" | "description" | "icon")
                    && !(op == Op::Add && matches!(k.as_str(), "code" | "connection_schema"))
            })
        {
            return Err(DENIED);
        }
        if args["candidate_reference"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
        {
            return Err(DENIED);
        }
        if let Some(params) = data["connection_schema"]["params"].as_object() {
            if params.iter().any(|(name, param)| {
                crate::app::connection::parameters::is_local_scope(name)
                    || param["default"].as_str().is_some_and(|s| !s.is_empty())
            }) {
                return Err(DENIED);
            }
        }
        let mut value = fields.clone();
        value.insert("code".into(), json!(code));
        if op == Op::Edit {
            value.entry("label").or_insert(json!("Service"));
        }
        catalog_validation::validate(&Value::Object(value)).map_err(|_| DENIED)?;
    }
    Ok(code)
}

pub(super) fn candidate(args: &Value) -> Option<&str> {
    args["candidate_reference"]
        .as_str()
        .filter(|s| !s.is_empty())
}

fn prepared(
    op: Op,
    args: &Value,
    caller: i32,
    key: &Encryption,
) -> Result<Option<candidates::Candidate>, InferenceError> {
    let Some(reference) = candidate(args) else {
        return Ok(None);
    };
    if op != Op::Add || !args["definition"].is_null() {
        return Err(DENIED);
    }
    let data = candidates::lookup(reference, caller, key).ok_or(DENIED)?;
    let def = &data.definition;
    let code = def["code"].as_str().ok_or(DENIED)?;
    // A prepared MCP endpoint never grants installation of other runtimes.
    if HUMAN_ONLY.contains(&code)
        || configuration_fields::reserved_external_code(code)
        || !management_read::can_edit_service(code, true)
        || [
            "rest_config",
            "file_share_config",
            "listener_config",
            "mail_config",
            "messenger_config",
            "calendar_config",
            "work_config",
        ]
        .iter()
        .any(|field| !def[*field].is_null())
    {
        return Err(DENIED);
    }
    Ok(Some(data))
}

pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    caller: i32,
    op: Op,
    args: &Value,
    key: &Encryption,
) -> Result<Value, InferenceError> {
    let data = prepared(op, args, caller, key)?;
    let code = match &data {
        Some(data) => data.definition["code"].as_str().ok_or(DENIED)?,
        None => code(op, args)?,
    };
    if !sqlx::query_scalar::<_, bool>(
        "SELECT pg_try_advisory_xact_lock(hashtextextended('galaris-service-code:'||$1::text,0))",
    )
    .bind(code)
    .fetch_one(&mut **tx)
    .await
    .map_err(storage)?
    {
        return Err(DENIED);
    }
    if let Some(data) = data.as_ref() {
        let id: Option<i32> =
            sqlx::query_scalar("SELECT id FROM services WHERE code=$1 FOR UPDATE NOWAIT")
                .bind(code)
                .fetch_optional(&mut **tx)
                .await
                .map_err(storage)?;
        let stamp = if id.is_some() {
            Some(version(tx, code, key).await?)
        } else {
            None
        };
        let identity = key.authenticate(
            b"galaris-service-candidate-create-v1",
            &serde_json::to_vec(data).map_err(|_| DENIED)?,
        );
        return Ok(
            json!({"code":code,"eligible":id.is_none(),"version":stamp,"identity":identity}),
        );
    }
    let row:Option<(i32,bool)>=sqlx::query_as("SELECT id,can_disable AND coalesce(mcp_config,'null')='null'
    AND coalesce(rest_config,'null')='null' AND coalesce(file_share_config,'null')='null'
    AND coalesce(listener_config,'null')='null' AND coalesce(mail_config,'null')='null'
    AND coalesce(calendar_config,'null')='null' AND coalesce(work_config,'null')='null'
    AND coalesce(messenger_config,'null')='null' FROM public.services WHERE code=$1 FOR UPDATE NOWAIT")
    .bind(code).fetch_optional(&mut **tx).await.map_err(storage)?;
    let Some((id, allowed)) = row else {
        return Ok(json!({"code":code,"eligible":op==Op::Add}));
    };
    if !allowed {
        return Err(DENIED);
    }
    if op==Op::Edit && args["changes"].get("label").is_some() && sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.file_catalog_entries e JOIN public.connections c ON c.id=e.connection_id WHERE c.service_id=$1 AND e.present)").bind(id).fetch_one(&mut **tx).await.map_err(storage)? {return Err(DENIED)}
    if op==Op::Remove&&(
    sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.connections WHERE service_id=$1 UNION ALL SELECT FROM public.service_function_state WHERE service_id=$1)").bind(id).fetch_one(&mut **tx).await.map_err(storage)?
    ||!references(tx,id,None).await?.is_empty()){return Err(DENIED)}
    let stamp = version(tx, code, key).await?;
    Ok(
        json!({"code":code,"service":id,"version":stamp,"eligible":op!=Op::Add&&args["expected_version"]==stamp}),
    )
}

pub(super) async fn apply(
    tx: &mut Tx<'_>,
    caller: i32,
    op: Op,
    args: &Value,
    before: &Value,
    key: &Encryption,
) -> Result<Value, InferenceError> {
    if before["eligible"] != true {
        return Err(DENIED);
    }
    let data = prepared(op, args, caller, key)?;
    let code = match &data {
        Some(data) => data.definition["code"].as_str().ok_or(DENIED)?,
        None => code(op, args)?,
    };
    let id = || serde_json::from_value::<i32>(before["service"].clone()).map_err(|_| DENIED);
    let outcome = match op {
        Op::Add => definition_update::create_locked(
            tx,
            data.as_ref()
                .map_or(&args["definition"], |c| &c.definition)
                .clone(),
            Some(key),
        )
        .await
        .map_err(storage)?,
        Op::Edit => definition_update::write_locked(tx, id()?, args["changes"].clone(), Some(key))
            .await
            .map_err(storage)?,
        Op::Remove => {
            if sqlx::query("DELETE FROM public.services WHERE id=$1 AND code=$2 AND can_disable")
                .bind(id()?)
                .bind(code)
                .execute(&mut **tx)
                .await
                .map_err(storage)?
                .rows_affected()
                != 1
            {
                return Err(DENIED);
            }
            crate::core::store::stage(tx, &["services"]).await.map_err(storage)?;
            return Ok(
                json!({"success":true,"persisted":true,"deleted":true,"service_code":code,"refresh":{"complete":true}}),
            );
        }
        _ => return Err(DENIED),
    };
    let Outcome::Updated {
        definition,
        publish_roots: _, // File Share and existing observed roots are excluded by snapshot.
        changed,
    } = outcome
    else {
        return Err(DENIED);
    };
    if let Some(candidate) = &data
        && !candidate.params.is_empty()
    {
        use crate::app::connection::parameters;
        let service: i32 = serde_json::from_value(definition["id"].clone()).map_err(|_| DENIED)?;
        let settings = management_read::connection_configuration(tx, service)
            .await
            .map_err(storage)?
            .ok_or(DENIED)?;
        let previous = serde_json::from_value(settings.globals).map_err(|_| DENIED)?;
        let saved = parameters::update_globals(
            &settings.schema,
            &previous,
            candidates::updates(candidate),
            Some(key),
        )
        .map_err(|_| DENIED)?;
        super::administration::persist_globals(tx, service, &settings.schema, saved)
            .await
            .map_err(|_| InferenceError::Storage)?;
    }
    if changed {
        crate::core::store::stage(tx, &["services"]).await.map_err(storage)?;
    }
    Ok(
        json!({"success":true,"persisted":true,"service_code":code,"version":version(tx,code,key).await?,
 "tool":{"code":code,"label":definition["label"],"description":definition["description"]},
 "refresh":{"complete":false,"message":"Metadata is read on demand. No remote catalogue refreshed."}}),
    )
}
