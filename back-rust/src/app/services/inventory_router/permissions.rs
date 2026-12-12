use super::*;
use crate::app::connection::parameters::{MANAGEMENT_SCOPE, WORK_DELEGATION_SCOPE};
use futures_util::{StreamExt, stream};
use std::time::Duration;

const READ: &[&str] = &[
    "PERMISSION_ACCESS",
    "PERMISSION_DECIDE",
    "PERMISSION_REVOKE",
];

#[derive(Deserialize)]
pub(super) struct Scope {
    connection_id: Option<i32>,
}

fn agent_missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Agent not found")
}

async fn check(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    agent: i32,
) -> Result<String, ApiError> {
    if !authorize::check_any_in(&mut **tx, actor, READ).await? {
        return Err(denied());
    }
    let global = authorize::check_any_in(&mut **tx, actor, &["AGENT_MANAGE_ALL"]).await?;
    sqlx::query_scalar("SELECT agent_driver FROM public.agents WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3)")
        .bind(agent).bind(actor.user.id).bind(global).fetch_optional(&mut **tx).await?.ok_or_else(agent_missing)
}

fn connection(
    service: &Service,
    account: &Metadata,
    public: &Value,
    local: &management_read::LocalParameters,
) -> Value {
    let mut row = json!({"service_id":service.id,"service_code":service.code,"service_label":service.label,
        "description":service.description,"connection_id":account.id,"active":account.active,"can_disable":service.can_disable,
        "parameters":{},"parameter_sources":{},"management_scope":null,"work_delegation_scope":null,
        "voice_auto_answer":if service.code=="chat"{Some(local.values.get("voice.auto_answer").and_then(|v|v.as_deref())==Some("true"))}else{None}});
    let schema = &public["connection_schema"]["params"];
    for (name, field, inactive) in [
        (MANAGEMENT_SCOPE, "management_scope", "usage"),
        (WORK_DELEGATION_SCOPE, "work_delegation_scope", "personal"),
    ] {
        let d = &schema[name];
        if (name == WORK_DELEGATION_SCOPE && service.code != "work")
            || d["type"] == "password"
            || d["options"].as_array().is_none_or(Vec::is_empty)
        {
            continue;
        }
        let configured = local.values.get(name).and_then(|v| v.as_deref());
        let default = d["default"].as_str().unwrap_or_default();
        let mut value = if account.active {
            configured.unwrap_or(default)
        } else {
            inactive
        };
        if name == WORK_DELEGATION_SCOPE
            && !d["options"]
                .as_array()
                .is_some_and(|options| options.iter().any(|option| option["value"] == value))
        {
            value = "personal"
        }
        row[field] = json!({"value":value,"configured":configured,"default":default,"options":d["options"],"description":d["description"].as_str().unwrap_or_default()});
        row["parameters"][name] = json!(value);
        row["parameter_sources"][name] = json!(if configured.is_some() {
            "connection"
        } else {
            "software"
        });
    }
    for name in [
        "public_access_mode",
        "allow_local_network",
        "network_filter_mode",
        "network_filter",
        "permission_methods",
    ] {
        let d = &schema[name];
        let global = &public["global_params"][name];
        if d.is_null()
            || d["type"] == "password"
            || global["secret"] == true
            || local.configured.iter().any(|key| key == name)
        {
            continue;
        }
        let local_value = local
            .values
            .get(name)
            .and_then(|v| v.as_deref())
            .filter(|v| !v.is_empty());
        let shared = global["value"].as_str().filter(|v| !v.is_empty());
        let (source, value) = match (global["forced"] == true, local_value, shared) {
            (true, _, Some(v)) => ("tool", Some(v)),
            (_, Some(v), _) => ("connection", Some(v)),
            (_, _, Some(v)) => ("tool", Some(v)),
            _ => ("software", d["default"].as_str().filter(|v| !v.is_empty())),
        };
        row["parameters"][name] = json!(value);
        row["parameter_sources"][name] = json!(source);
    }
    row
}

type Offers = Vec<(Kind, String, String)>;
async fn probe(pool: sqlx::PgPool, id: i32, target: Inventory) -> (i32, Inventory, Option<Offers>) {
    let result = tokio::time::timeout(Duration::from_secs(10), target.list(&pool, true))
        .await
        .ok()
        .flatten()
        .map(|items| {
            items
                .into_iter()
                .filter(|(kind, name, description)| {
                    *kind != Kind::Resource
                        && target.safe_metadata(name)
                        && target.safe_metadata(description)
                })
                .collect()
        });
    (id, target, result)
}

pub(super) async fn catalog(
    State(state): State<AppState>,
    Extension(worker): Extension<Worker>,
    actor: Actor,
    headers: HeaderMap,
    Path(agent): Path<i32>,
    Query(scope): Query<Scope>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    check(&mut tx, &actor, agent).await?;
    let ids=sqlx::query_as::<_,(i32,i32,bool)>("SELECT c.id,c.service_id,c.active FROM public.connections c
        JOIN public.services s ON s.id=c.service_id WHERE c.agent_id=$1 AND ($2::int IS NULL OR c.id=$2)
        AND s.mcp_config <> 'null'::jsonb AND (c.active OR $2::int IS NOT NULL) ORDER BY c.id")
        .bind(agent).bind(scope.connection_id).fetch_all(&mut *tx).await?;
    let mut requests = Vec::new();
    for (id, service_id, active) in ids {
        let account = Metadata {
            id,
            agent_id: agent,
            service_id,
            active,
            managed: true,
        };
        if let Some(target) = diagnostics::saved(&mut tx, &state, &account).await? {
            requests.push(probe(state.pool.clone(), id, target));
        }
    }
    tx.commit().await?;
    let mut remote = BTreeMap::new();
    let mut responses = stream::iter(requests).buffer_unordered(4);
    while let Some((id, target, items)) = responses.next().await {
        remote.insert(id, (target, items));
    }

    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    actor.lock_identity(&mut tx, &headers).await?;
    let driver = check(&mut tx, &actor, agent).await?;
    let runtime = worker.capabilities(&mut tx, &driver).await?;
    let accounts=sqlx::query_as::<_,(i32,i32,bool)>("SELECT c.id,c.service_id,c.active FROM public.connections c
        JOIN public.services s ON s.id=c.service_id WHERE c.agent_id=$1 AND ($2::int IS NULL OR c.id=$2) ORDER BY s.code,c.id")
        .bind(agent).bind(scope.connection_id).fetch_all(&mut *tx).await?.into_iter()
        .map(|(id,service_id,active)|Metadata{id,agent_id:agent,service_id,active,managed:true}).collect::<Vec<_>>();
    let ids = accounts.iter().map(|a| a.service_id).collect::<Vec<_>>();
    let channels = read::configured_channels(&mut tx).await?;
    let services = sqlx::query_as::<_, Service>(&format!("{SELECT} WHERE id=ANY($1)"))
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|s| (s.id, s))
        .collect::<BTreeMap<_, _>>();
    let mut public = BTreeMap::new();
    for row in sqlx::query(&format!("{} WHERE id=ANY($1)", read::COLUMNS))
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await?
    {
        let entry = read::project(&row, &channels)?;
        public.insert(entry.id, entry.public);
    }
    let mut locals = management_read::local_parameters(&mut tx, &accounts).await?;
    let mut connections = Vec::new();
    let mut capabilities = Vec::new();
    let mut unavailable = Vec::new();
    for account in accounts {
        let service = &services[&account.service_id];
        let local = locals.remove(&account.id).unwrap_or_default();
        connections.push(connection(service, &account, &public[&service.id], &local));
        let native = service.native(&channels);
        let chat = service.code != "chat"
            || crate::app::messenger::native_input::connection_channel_enabled(
                &mut tx, service.id, account.id,
            )
            .await?;
        let mut items = BTreeMap::new();
        for d in native.values() {
            items.insert(
                ("tool".to_owned(), d.name.clone()),
                (d.description.clone(), chat || d.service != "messenger"),
            );
        }
        if service.external {
            let mut ok = false;
            if (account.active || scope.connection_id.is_some())
                && let Some((target, Some(rows))) = remote.remove(&account.id)
                && diagnostics::saved(&mut tx, &state, &account)
                    .await?
                    .as_ref()
                    == Some(&target)
            {
                ok = true;
                for (kind, name, description) in rows {
                    items.insert((kind.as_str().to_owned(), name), (description, true));
                }
            }
            if !ok {
                unavailable.push(service.label.clone());
            }
        }
        let policies=sqlx::query_as::<_,(bool,String,String,Policy)>(
            "SELECT true,capability_kind,function_name,coalesce(state,case enabled when true then 'enabled' else 'disabled' end)::text
             FROM public.connection_function_state WHERE connection_id=$1 AND capability_kind<>'resource'
             UNION ALL SELECT false,capability_kind,function_name,coalesce(state,case enabled when true then 'enabled' else 'disabled' end)::text
             FROM public.service_function_state WHERE service_id=$2 AND capability_kind<>'resource'")
             .bind(account.id).bind(service.id).fetch_all(&mut *tx).await?;
        let mut overrides = BTreeMap::new();
        for (local, kind, name, policy) in policies {
            items
                .entry((kind.clone(), name.clone()))
                .or_insert((String::new(), false));
            overrides.insert((local, kind, name), policy);
        }
        for ((kind, name), (description, available)) in items {
            let definition = native.get(name.as_str()).filter(|_| kind == "tool");
            let supported = definition
                .is_none_or(|d| d.requires.iter().all(|cap| runtime.contains(cap.as_str())));
            let enabled = account.active && supported && (definition.is_none() || available);
            let default = definition.map_or(Policy::Enabled, |d| d.default);
            let cap = capabilities::Capability {
                name: &name,
                kind: if kind == "prompt" {
                    Kind::Prompt
                } else {
                    Kind::Tool
                },
                default,
                native: definition.is_some(),
            };
            let lookup = |local| overrides.get(&(local, kind.clone(), name.clone())).copied();
            let policy = capabilities::project(cap, lookup(true), lookup(false), 0);
            let effective = if enabled {
                policy.effective_state
            } else {
                Policy::Disabled
            };
            let policy = serde_json::to_value(policy).map_err(|_| ApiError::internal())?;
            capabilities.push(json!({"id":format!("{}:{kind}:{name}",service.id),"service_id":service.id,"service_label":service.label,
                "connection_id":account.id,"name":name,"description":description,"capability_kind":kind,"available":available,
                "runtime_supported":supported,"connection_state":policy["connection_state"],"global_state":policy["global_state"],
                "default_state":default,"policy_state":policy["effective_state"],"effective_state":effective,"policy_source":policy["policy_source"]}));
        }
    }
    tx.commit().await?;
    Ok(Json(
        json!({"connections":connections,"capabilities":capabilities,"unavailable_catalogs":unavailable}),
    ))
}
