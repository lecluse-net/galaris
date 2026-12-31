//! Delegated AgentAdmin catalogue. The caller must lock the specific managed
//! target first. Neither a ServiceAdmin role nor a grant on another agent is enough.
use super::{
    management_read as management,
    native_capabilities::{self as caps, AccountRead},
    service_detail::HUMAN_ONLY,
};
use crate::app::{connection::delegated_catalogue as accounts, agent::directory::DirectoryError};
use serde_json::{Value, json};
use sqlx::{Postgres, Row, Transaction};
use std::sync::LazyLock;

type Tx<'a> = Transaction<'a, Postgres>;
const INVALID: DirectoryError =
    DirectoryError::InvalidRequest("Invalid AgentAdmin connection request.");
fn storage(_: sqlx::Error) -> DirectoryError {
    DirectoryError::Storage
}

pub(crate) fn schema(read: AccountRead) -> Value {
    static INPUTS: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!("agent_connection_inputs.json"))
            .expect("AgentAdmin connection schemas")
    });
    INPUTS[read.tool().name].clone()
}

pub(crate) async fn authorize_observation(
    tx: &mut Tx<'_>, kind: AccountRead, agent: i32, args: &Value, result: &Value,
) -> Result<(), DirectoryError> {
    let denied = DirectoryError::Forbidden;
    match kind {
        AccountRead::Services => Ok(()),
        AccountRead::List => accounts::visible_accounts(tx, Some(&[agent]), &result["items"])
            .await.map_err(storage)?.then_some(()).ok_or(denied),
        _ => {
            let code = args["service_code"].as_str().ok_or(denied)?;
            let id = management::lock_by_code(tx, code).await.map_err(storage)?.ok_or(denied)?;
            accounts::selected(tx, agent, id, args["account_email"].as_str())
                .await.map_err(storage)?.ok_or(denied)?;
            Ok(())
        }
    }
}

pub(crate) async fn read(
    tx: &mut Tx<'_>,
    kind: AccountRead,
    agent: i32,
    args: Value,
) -> Result<Value, DirectoryError> {
    if !jsonschema::validator_for(&schema(kind))
        .map_err(|_| DirectoryError::Storage)?
        .is_valid(&args)
    {
        return Err(INVALID);
    }
    let skip = args["skip"].as_i64().unwrap_or(0);
    let limit = args["limit"].as_i64().unwrap_or(50);
    let code = args["service_code"].as_str();
    let filter = args["search"].as_str().unwrap_or("");
    if filter.contains('\0')
        || code.is_some_and(|s| s.contains('\0') || s.is_empty())
        || skip < 0
        || limit < 1
    {
        return Err(INVALID);
    }
    if kind == AccountRead::Services {
        let rows=sqlx::query(sqlx::AssertSqlSafe(format!("SELECT label,can_disable,{} FROM public.services WHERE strpos(lower(code||' '||label),lower($1))>0 ORDER BY code OFFSET $2 LIMIT $3 FOR SHARE",management::CONNECTION_COLUMNS)))
            .bind(filter).bind(skip).bind(limit).fetch_all(&mut **tx).await.map_err(storage)?;
        let total:i64=sqlx::query_scalar("SELECT count(*) FROM public.services WHERE strpos(lower(code||' '||label),lower($1))>0")
            .bind(filter).fetch_one(&mut **tx).await.map_err(storage)?;
        let mut items = Vec::new();
        for row in rows {
            let code: String = row.try_get("code").map_err(storage)?;
            let label: String = row.try_get("label").map_err(storage)?;
            let mandatory = !row.try_get::<bool, _>("can_disable").map_err(storage)?;
            let mut schema = management::field(&row, "connection_schema").map_err(storage)?;
            let effective = management::effective_parameter_schema(&row).map_err(storage)?;
            let executable =
                management::field(&row, "mcp_config").map_err(storage)?["type"] == "stdio";
            if !schema.is_object() {
                schema = json!({})
            }
            if let Some(params) = schema.get_mut("params").and_then(Value::as_object_mut) {
                for (key, param) in params {
                    if !param.is_object() {
                        return Err(INVALID);
                    }
                    if executable || effective["params"][key]["type"] == "password" {
                        param["default"] = json!("")
                    }
                }
                management::redact_parameter_defaults(&mut schema);
            }
            items.push(
                json!({"agent_id":null,"service_code":code,"label":label,"mandatory":mandatory,
                "human_only":HUMAN_ONLY.contains(&code.as_str()),"connection_schema":schema}),
            );
        }
        return Ok(json!({"agent_id":agent,"items":items,"total":total,"skip":skip,"limit":limit}));
    }
    if kind == AccountRead::List {
        let page = accounts::list(
            tx,
            Some(&[agent]),
            accounts::Filters {
                service_code: code,
                agent_id: Some(agent),
                active: (args["active_only"] == true).then_some(true),
                offset: skip,
                limit,
            },
        )
        .await
        .map_err(storage)?
        .ok_or(INVALID)?;
        return Ok(json!({"agent_id":agent,"items":page.items,"skip":skip,"limit":limit}));
    }
    let code = code.ok_or(INVALID)?;
    let locked = management::lock_configuration(tx, code).await.map_err(storage)?.ok_or(INVALID)?;
    let selected =
        accounts::selected(tx, agent, locked.id, args["account_email"].as_str())
            .await
            .map_err(storage)?
            .ok_or(INVALID)?;
    if kind == AccountRead::Functions {
        let (account, active, _) = selected;
        let tools: Vec<_> = caps::for_service(code, locked.config.calendar.is_object()).collect();
        if tools.is_empty() {
            return Err(INVALID);
        }
        let page: Vec<_> = tools.into_iter().skip(skip as usize).take(limit as usize).collect();
        let policies = caps::tool_policies(tx, locked.id, Some(account), &page).await.map_err(caps::directory_access_error)?;
        let mut functions = Vec::with_capacity(page.len());
        for (tool, policy) in page.into_iter().zip(policies) {
            let mut item = serde_json::to_value(policy).map_err(|_| DirectoryError::Storage)?;
            item["description"] = json!(tool.description);
            if !active {
                item["effective"] = Value::Bool(false)
            }
            functions.push(item);
        }
        return Ok(
            json!({"agent_id":agent,"success":true,"functions":functions,"skip":skip,"limit":limit}),
        );
    }
    account_details(tx, agent, locked, selected).await
}

pub(crate) async fn details_by_id(
    tx: &mut Tx<'_>,
    agent: i32,
    code: &str,
    id: i32,
) -> Result<Value, DirectoryError> {
    let locked = management::lock_configuration(tx, code)
        .await
        .map_err(storage)?
        .ok_or(INVALID)?;
    let active = sqlx::query_scalar::<_, bool>(
        "SELECT active FROM public.connections WHERE id=$1 AND agent_id=$2 AND service_id=$3 FOR SHARE",
    )
    .bind(id)
    .bind(agent)
    .bind(locked.id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?
    .ok_or(DirectoryError::Forbidden)?;
    let address = accounts::mail_addresses(tx, &[id])
        .await
        .map_err(storage)?
        .remove(&id);
    account_details(tx, agent, locked, (id, active, address)).await
}

pub(super) async fn account_details(
    tx: &mut Tx<'_>,
    agent: i32,
    locked: management::LockedConfiguration,
    (account, active, address): (i32, bool, Option<String>),
) -> Result<Value, DirectoryError> {
    let management::LockedConfiguration { id: service, executable, config, .. } = locked;
    let code = &config.code;
    let (mut local, configured) = accounts::masked_locals(tx, agent, service, account, active)
        .await
        .map_err(storage)?;
    let mut schema = config.schema;
    management::redact_parameter_defaults(&mut schema);
    let globals = management::global_params(&schema, &config.globals);
    let mut effective = json!({});
    for (name, def) in schema["params"].as_object().into_iter().flatten() {
        let global = &globals[name];
        let forced = global["forced"] == true;
        let local_value = local
            .get(name)
            .and_then(|v| v.as_deref())
            .filter(|v| !v.is_empty());
        let local_secret = configured.contains(name);
        let inherited = forced || (local_value.is_none() && !local_secret);
        let secret = def["type"] == "password" || global["secret"] == true || local_secret;
        let (origin, value, has_value) = if !inherited {
            ("local", local_value, true)
        } else if global["configured"] == true {
            ("global", global["value"].as_str(), true)
        } else {
            let value = def["default"].as_str().filter(|v| !v.is_empty());
            ("default", value, value.is_some())
        };
        effective[name] = json!({"origin":origin,"value":if secret||executable{None}else{value},
            "forced":forced,"secret":secret,"configured":has_value});
    }
    if executable {
        local.values_mut().for_each(|v| *v = None);
    }
    let mut result = json!({"agent_id":agent,"resource_uri":format!("galaris://agent/{agent}"),"service_code":code,"active":active,
        "local_params":local,"configured_params":configured,"effective_params":effective});
    if config.mail.is_object() {
        result["account_email"] = json!(if executable {
            String::new()
        } else {
            address.unwrap_or_default()
        })
    }
    Ok(result)
}
