//! Service administration is delegated by the Services connection. Administrative
//! inspection never borrows the target agent's credentials for an outbound call.
use super::{
    agent_connections, management_read,
    native_capabilities::{self as caps, ServiceRead as Read},
    service_catalogue::{Grant, Scope, authorize_scope},
};
use crate::{
    app::{
        agent::directory::active_team_agent_ids,
        connection::delegated_catalogue as accounts,
        inference::contracts::InferenceError,
    },
    core::crypto::Encryption,
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use std::sync::LazyLock;
type Tx<'a> = Transaction<'a, Postgres>;
const INVALID: InferenceError =
    InferenceError::InvalidRequest("Invalid Service or account selection.");
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}
/// Delegated work must not disclose an agent's private settings to a
/// requester other than that agent's active owner.
pub(crate) async fn require_owner(
    tx: &mut Tx<'_>,
    agent: i32,
    requester: Option<i32>,
) -> Result<(), InferenceError> {
    let owner = requester.ok_or(InferenceError::Forbidden)?;
    crate::app::agent::lock_managed(tx, agent, owner, false)
        .await
        .map_err(storage)?
        .then_some(())
        .ok_or(InferenceError::Forbidden)
}

pub(crate) struct Permit {
    pub(crate) grant: Grant,
    caller: i32,
    op: Read,
}
pub(crate) fn schema(op: Read) -> Value {
    if matches!(op, Read::AccountFunctions | Read::Connection) {
        return crate::app::connection::delegated_catalogue::tool_schema(op.tool().name);
    }
    static INPUTS: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!("service_read_inputs.json"))
            .expect("Service read schemas")
    });
    INPUTS[op.tool().name].clone()
}
pub(crate) async fn authorize(
    tx: &mut Tx<'_>,
    caller: i32,
    op: Read,
) -> Result<Permit, InferenceError> {
    let grant = authorize_scope(tx, caller, op.tool()).await?;
    if op == Read::Impact && grant.scope != Scope::All {
        return Err(InferenceError::Forbidden);
    }
    Ok(Permit { grant, caller, op })
}

impl Permit {
    async fn target(&self, tx: &mut Tx<'_>, args: &Value) -> Result<Option<i32>, InferenceError> {
        let agent = if args["agent_id"].is_null() {
            if self.grant.scope != Scope::All || !args["account_email"].is_null() {
                return Err(InferenceError::Forbidden);
            }
            None
        } else {
            let target = args["agent_id"]
                .as_i64()
                .and_then(|v| i32::try_from(v).ok())
                .filter(|v| *v > 0)
                .ok_or(INVALID)?;
            let allowed = match self.grant.scope {
                Scope::All => true,
                Scope::Personal => target == self.caller,
                Scope::Team => active_team_agent_ids(tx, self.caller)
                    .await
                    .map_err(storage)?
                    .contains(&target),
            };
            if !allowed {
                return Err(InferenceError::Forbidden);
            }
            Some(target)
        };
        Ok(agent)
    }

    pub(crate) async fn authorize_observation(
        &self, tx: &mut Tx<'_>, args: &Value,
    ) -> Result<(), InferenceError> {
        let agent = self.target(tx, args).await?;
        let code = args["service_code"].as_str().ok_or(InferenceError::Forbidden)?;
        let service = management_read::lock_by_code(tx, code).await.map_err(storage)?
            .ok_or(InferenceError::Forbidden)?;
        if let Some(target) = agent {
            accounts::selected(tx, target, service, args["account_email"].as_str())
                .await.map_err(storage)?.ok_or(InferenceError::Forbidden)?;
        }
        Ok(())
    }

    pub(crate) async fn read(
        self,
        tx: &mut Tx<'_>,
        args: Value,
        key: &Encryption,
        describe: fn(&str) -> Option<Value>,
    ) -> Result<String, InferenceError> {
        if !jsonschema::validator_for(&schema(self.op))
            .map_err(|_| InferenceError::Storage)?
            .is_valid(&args)
        {
            return Err(INVALID);
        }
        let code = args["service_code"].as_str().ok_or(INVALID)?;
        let offset = args["offset"].as_i64().unwrap_or(0);
        let limit = args["limit"].as_i64().unwrap_or(50);
        if code.is_empty()
            || code.chars().count() > 100
            || code.contains('\0')
            || offset < 0
            || limit < 1
            || args["runtime"].as_str().is_some_and(|s| s != "internal")
        {
            return Err(INVALID);
        }
        let agent = self.target(tx, &args).await?;
        let locked = if self.op == Read::Impact {
            None
        } else {
            Some(management_read::lock_configuration(tx, code).await.map_err(storage)?.ok_or(INVALID)?)
        };
        let service = match &locked {
            Some(locked) => locked.id,
            None => management_read::lock_by_code(tx, code).await.map_err(storage)?.ok_or(INVALID)?,
        };
        let selected = match agent {
            Some(target) => Some(accounts::selected(tx, target, service, args["account_email"].as_str())
                    .await
                    .map_err(storage)?
                    .ok_or(INVALID)?),
            None => None,
        };
        let mut body = match self.op {
            Read::Connection => {
                let selected = selected.ok_or(INVALID)?;
                let id = selected.0;
                let mut row = agent_connections::account_details(
                    tx,
                    agent.ok_or(INVALID)?,
                    locked.ok_or(INVALID)?,
                    selected,
                )
                .await?;
                row.as_object_mut().ok_or(INVALID)?.remove("resource_uri");
                json!({"connection":row,"version":account_version(tx,service,id,key).await?,
          "references":references(tx,service,Some(id)).await?})
            }
            Read::Impact => {
                let page = accounts::list(
                    tx,
                    None,
                    accounts::Filters {
                        service_code: Some(code),
                        agent_id: None,
                        active: None,
                        offset,
                        limit,
                    },
                )
                .await
                .map_err(storage)?
                .ok_or(INVALID)?;
                let (count,agents,personal):(i64,Vec<i32>,bool)=sqlx::query_as("WITH agents AS (SELECT DISTINCT agent_id FROM public.connections WHERE service_id=$1 AND agent_id IS NOT NULL)
           SELECT count(*),ARRAY(SELECT agent_id FROM agents ORDER BY agent_id OFFSET $2 LIMIT $3),
                  EXISTS(SELECT FROM public.connections WHERE service_id=$1 AND user_id IS NOT NULL) FROM agents")
            .bind(service).bind(offset).bind(limit).fetch_one(&mut **tx).await.map_err(storage)?;
                let refs = references(tx, service, None).await?;
                json!({"connections":page,"agents":{"items":agents,"total":count,"offset":offset,"limit":limit},
           "references":{"total":refs.len(),"offset":offset,"limit":limit,"items":refs.iter().skip(offset as usize).take(limit as usize).collect::<Vec<_>>()},
           "deletion_blocked":personal||count>0||!refs.is_empty(),"version":version(tx,code,key).await?})
            }
            _ => {
                let management_read::LockedConfiguration { external, config, .. } = locked.ok_or(INVALID)?;
                let account = selected.map(|(id, active, _)| (id, active));
                let conversation = args["conversation_only"] == true;
                let mut tools: Vec<_> =
                    caps::for_service(code, config.calendar.is_object()).collect();
                tools.sort_unstable_by_key(|tool| tool.name);
                let total = tools.len();
                let complete = !external
                    && !config.mail.is_object()
                    && super::assistant_installation::family_covered(code, &tools)
                    && tools.iter().all(|tool| describe(tool.name).is_some());
                if self.op == Read::Function {
                    let name = args["function_name"].as_str().ok_or(INVALID)?;
                    tools.retain(|tool| tool.name == name);
                }
                let page: Vec<_> = tools.into_iter().skip(offset as usize).take(limit as usize).collect();
                let policies = caps::tool_policies(tx, service, account.map(|(id, _)| id), &page).await?;
                let mut items = Vec::with_capacity(page.len());
                for (tool, policy) in page.into_iter().zip(policies) {
                    let mut item =
                        serde_json::to_value(policy).map_err(|_| InferenceError::Storage)?;
                    item.as_object_mut()
                        .ok_or(INVALID)?
                        .remove("local_override_count");
                    item["description"] = json!(tool.description);
                    item["source"] = json!("native");
                    item["conversation_enabled"] = json!(tool.conversation);
                    let detail = describe(tool.name);
                    item["available"] = json!(
                        account.is_some_and(|(_, active)| active)
                            && item["effective"] == true
                            && (!conversation || tool.conversation)
                            && detail.is_some()
                    );
                    if self.op == Read::Function {
                        let detail = detail.ok_or(INVALID)?;
                        item["input_schema"] = detail["inputSchema"].clone();
                        item["output_schema"] = detail["outputSchema"].clone();
                        item["annotations"] = detail["annotations"].clone();
                    }
                    items.push(item);
                }
                if self.op == Read::Function {
                    json!({"function":items.pop().ok_or(INVALID)?,"complete":complete})
                } else {
                    json!({"total":total,"offset":offset,"limit":limit,"items":items,"complete":complete,
           "runtime":"internal","conversation_only":conversation,"diagnostic":if complete{Value::Null}else{json!({"success":false,"message":"Only local native declarations are included."})}})
                }
            }
        };
        body["success"] = json!(true);
        body["service_code"] = json!(code);
        if let Some(agent) = agent {
            body["agent_id"] = json!(agent)
        }
        Ok(body.to_string())
    }
}

// Only PostgreSQL's public FK metadata contributes identifiers. Values are
// bound separately, and no record contents or private connection IDs leave.
pub(super) async fn references(
    tx: &mut Tx<'_>,
    service: i32,
    account: Option<i32>,
) -> Result<Vec<Value>, InferenceError> {
    let sources:Vec<(String,String,bool,Option<String>,String)>=sqlx::query_as(
 "SELECT r.relname::text,a.attname::text,f.confrelid='public.services'::regclass,
 CASE f.confdeltype WHEN 'c' THEN 'CASCADE' WHEN 'n' THEN 'SET NULL' WHEN 'r' THEN 'RESTRICT' WHEN 'd' THEN 'SET DEFAULT' END,
 format('SELECT count(*) FROM public.%I WHERE %I ',r.relname,a.attname)
 FROM pg_catalog.pg_constraint f JOIN pg_catalog.pg_class r ON r.oid=f.conrelid
 JOIN pg_catalog.pg_attribute a ON a.attrelid=f.conrelid AND a.attnum=f.conkey[1]
 WHERE f.contype='f' AND f.confrelid IN ('public.services'::regclass,'public.connections'::regclass)
   AND (NOT $1 OR f.confrelid='public.connections'::regclass)
   AND r.relnamespace='public'::regnamespace AND cardinality(f.conkey)=1
   AND r.relname NOT IN ('connections','connection_params','connection_function_state','service_function_state')
 ORDER BY r.relname,a.attname").bind(account.is_some()).fetch_all(&mut **tx).await.map_err(storage)?;
    if sources.is_empty() {
        return Ok(Vec::new());
    }
    // Keep all counts in one snapshot and one round trip. Only PostgreSQL's
    // format(%I) supplies identifiers and the sole user value remains bound.
    let queries = sources.iter().map(|(_, _, global, _, sql)| {
        let suffix = if *global || account.is_some() {
            "=$1"
        } else {
            " IN (SELECT id FROM public.connections WHERE service_id=$1)"
        };
        format!("({sql}{suffix})")
    }).collect::<Vec<_>>().join(",");
    let counts: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT ARRAY[{queries}]")))
        .bind(account.unwrap_or(service))
        .fetch_one(&mut **tx)
        .await
        .map_err(storage)?;
    let mut refs = vec![];
    for ((table, field, _, on_delete, _), count) in sources.into_iter().zip(counts) {
        if count > 0 {
            refs.push(json!({"table":table,"field":field,"count":count,"on_delete":on_delete}))
        }
    }
    Ok(refs)
}

pub(super) async fn account_version(
    tx: &mut Tx<'_>,
    service: i32,
    id: i32,
    key: &Encryption,
) -> Result<String, InferenceError> {
    locked_account_version(tx, service, id, key).await.map_err(storage)
}

pub(super) async fn locked_account_version(
    tx: &mut Tx<'_>,
    service: i32,
    id: i32,
    key: &Encryption,
) -> Result<String, sqlx::Error> {
    let digest:Vec<u8>=sqlx::query_scalar("SELECT sha256(convert_to(jsonb_build_array(to_jsonb(s),to_jsonb(c),
            (SELECT jsonb_agg(p ORDER BY p.id) FROM public.connection_params p WHERE p.connection_id=c.id),
            (SELECT jsonb_agg(f ORDER BY f.id) FROM public.connection_function_state f WHERE f.connection_id=c.id),
            (SELECT jsonb_agg(o ORDER BY o.connection_id) FROM public.connection_oauth o WHERE o.connection_id=c.id),
            (SELECT jsonb_agg(g ORDER BY g.id) FROM public.service_function_state g WHERE g.service_id=s.id))::text,'UTF8'))
            FROM public.connections c JOIN public.services s ON s.id=c.service_id WHERE c.id=$1 AND c.service_id=$2").bind(id).bind(service).fetch_one(&mut **tx).await?;

    Ok(hex::encode(key.authenticate(
        b"galaris-service-connection-read-v1\0",
        &digest,
    )))
}
pub(super) async fn version(
    tx: &mut Tx<'_>,
    code: &str,
    key: &Encryption,
) -> Result<String, InferenceError> {
    let sql = format!(
        "WITH projection AS (SELECT id FROM public.services WHERE code=$1) SELECT version_input FROM ({}) stamp",
        include_str!("service_detail_snapshot.sql")
            .trim()
            .trim_end_matches(';')
    );
    let digest: Vec<u8> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(code)
        .fetch_one(&mut **tx)
        .await
        .map_err(storage)?;

    Ok(hex::encode(key.authenticate(
        b"galaris-service-detail-read-v1\0",
        &digest,
    )))
}
