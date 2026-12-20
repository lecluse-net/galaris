use super::{native_capabilities as caps, service_detail::HUMAN_ONLY, service_reads::version};
use crate::app::connection::parameters::{self, GlobalParams, GlobalUpdate};
use crate::{
    app::{connection::capabilities, harness::contracts::InferenceError},
    core::params::crypto::Encryption,
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: InferenceError = InferenceError::Forbidden;
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}
pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    args: &Value,
    key: &Encryption,
) -> Result<Value, InferenceError> {
    let code = args["service_code"].as_str().ok_or(DENIED)?;
    if HUMAN_ONLY.contains(&code) || code.contains('\0') {
        return Err(DENIED);
    }
    let (id,calendar):(i32,bool)=sqlx::query_as("SELECT id,coalesce(jsonb_typeof(calendar_config)='object',false) FROM public.services WHERE code=$1 AND can_disable AND coalesce(mcp_config,'null')='null' AND coalesce(mail_config,'null')='null' AND coalesce(rest_config,'null')='null' AND coalesce(file_share_config,'null')='null' AND coalesce(listener_config,'null')='null' AND coalesce(work_config,'null')='null' AND coalesce(messenger_config,'null')='null' FOR UPDATE SKIP LOCKED")
 .bind(code).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    if args.get("params").is_some() {
        defaults(tx, id, args, key).await?;
    } else if !caps::for_service(code, calendar).any(|t| t.name == args["function_name"]) {
        return Err(DENIED);
    }
    let stamp = version(tx, code, key).await?;
    Ok(
        json!({"service":id,"eligible":args["expected_version"]==stamp,"version":stamp,"calendar":calendar}),
    )
}
pub(super) async fn apply(
    tx: &mut Tx<'_>,
    args: &Value,
    before: &Value,
    key: &Encryption,
) -> Result<Value, InferenceError> {
    if before["eligible"] != true {
        return Err(DENIED);
    }
    let id: i32 = serde_json::from_value(before["service"].clone()).map_err(|_| DENIED)?;
    let code = args["service_code"].as_str().ok_or(DENIED)?;
    if args.get("params").is_some() {
        let (schema, updates) = defaults(tx, id, args, key).await?;
        let (result, written) = super::administration::persist_globals(tx, id, &schema, updates)
            .await
            .map_err(|_| InferenceError::Storage)?;
        if written {
            crate::core::store::stage(tx, &["services"]).await.map_err(storage)?;
        }
        return Ok(
            json!({"success":true,"persisted":true,"service_code":code,"version":version(tx,code,key).await?,"global_params":result["params"],
            "refresh":{"complete":false,"message":"Native connections are read at invocation."}}),
        );
    }
    let tool = caps::for_service(code, before["calendar"] == true)
        .find(|t| t.name == args["function_name"])
        .ok_or(DENIED)?;
    let state = serde_json::from_value(args["state"].clone()).map_err(|_| DENIED)?;
    capabilities::write_global(tx, id, tool.capability(), state)
        .await
        .map_err(|_| DENIED)?;
    let (total,overrides):(i64,Value)=sqlx::query_as("WITH states AS (SELECT c.id,c.agent_id,coalesce(f.state,case when f.enabled then 'enabled' else 'disabled' end) AS state
 FROM public.connections c JOIN public.connection_function_state f ON f.connection_id=c.id
 WHERE c.service_id=$1 AND f.capability_kind='tool' AND f.function_name=$2)
 SELECT count(*),coalesce((SELECT jsonb_agg(jsonb_build_object('service_code',$3::text,'agent_id',agent_id,'state',state) ORDER BY id)
 FROM (SELECT * FROM states ORDER BY id LIMIT 500) limited),'[]') FROM states").bind(id).bind(tool.name).bind(code).fetch_one(&mut **tx).await.map_err(storage)?;
    Ok(
        json!({"service_code":code,"version":version(tx,code,key).await?,"success":true,"persisted":true,
    "function_name":tool.name,"global_state":state,"local_overrides":overrides,"local_override_count":total,"overrides_truncated":total>500,
    "refresh":{"complete":false,"message":"Native permissions are read on invocation."}}),
    )
}

/// Resolve only declared non-secret defaults. No destination selector or
/// inherited credential may be changed through the delegated endpoint.
async fn defaults(
    tx: &mut Tx<'_>,
    id: i32,
    args: &Value,
    key: &Encryption,
) -> Result<(Value, GlobalParams), InferenceError> {
    let config = super::management_read::connection_configuration(tx, id)
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    let current: GlobalParams = if config.globals.is_null() {
        GlobalParams::default()
    } else {
        serde_json::from_value(config.globals.clone()).map_err(|_| DENIED)?
    };
    let mut patch = std::collections::BTreeMap::new();
    for (name, item) in args["params"]
        .as_object()
        .filter(|o| !o.is_empty() && o.len() <= 100)
        .ok_or(DENIED)?
    {
        let definition = parameters::definition(&config.schema, name).ok_or(DENIED)?;
        if parameters::is_password(definition)
            || parameters::is_local_scope(name)
            || config.calendar["param_map"]["url"].as_str() == Some(name.as_str())
            || item.as_object().is_none_or(|o| {
                o.is_empty()
                    || o.keys()
                        .any(|k| !matches!(k.as_str(), "value" | "clear" | "forced"))
            })
        {
            return Err(DENIED);
        }
        let mut write: GlobalUpdate = serde_json::from_value(item.clone()).map_err(|_| DENIED)?;
        if write
            .value
            .as_ref()
            .is_some_and(|s| write.clear || s.contains('\0'))
        {
            return Err(DENIED);
        }
        if item.get("forced").is_none() {
            write.forced = config.globals[name]["forced"] == true;
        }
        patch.insert(name.clone(), write);
    }
    let updates = parameters::update_globals(&config.schema, &current, patch, Some(key))
        .map_err(|_| DENIED)?;
    Ok((config.schema, updates))
}
