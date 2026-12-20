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
    let global = management_access(tx, actor, READ).await?.ok_or_else(denied)?;
    crate::app::agent::managed_driver(tx, agent, actor.user.id, global)
        .await?
        .ok_or_else(agent_missing)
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
    actor: Actor,
    headers: HeaderMap,
    Path(agent): Path<i32>,
    Query(scope): Query<Scope>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ").await?;
    check(&mut tx, &actor, agent).await?;
    let targets = probe_targets(&mut tx, &state, agent, scope.connection_id).await?;
    tx.commit().await?;
    let requests = targets.into_iter().map(|(id, target)| probe(state.pool.clone(), id, target));
    let mut remote = BTreeMap::new();
    let mut responses = stream::iter(requests).buffer_unordered(4);
    while let Some((id, target, items)) = responses.next().await {
        remote.insert(id, (target, items));
    }

    let mut tx = state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ").await?;
    actor.lock_identity(&mut tx, &headers).await?;
    let driver = check(&mut tx, &actor, agent).await?;
    let runtime = super::capabilities_for_driver(&mut tx, &driver).await?;
    let accounts = account_sources(&mut tx, agent, scope.connection_id, false).await?;
    let ids = accounts.iter().map(|a| a.service_id).collect::<Vec<_>>();
    let channels = read::configured_channels(&mut tx).await?;
    let catalog = catalog_entries(&mut tx, &channels, Selection::Connected(&ids)).await?;
    let mut services = BTreeMap::new();
    let mut public = BTreeMap::new();
    let mut native_by_service = BTreeMap::new();
    for entry in catalog {
        let id = entry.service.id;
        native_by_service.insert(id, entry.service.native(&channels));
        services.insert(id, entry.service);
        public.insert(id, entry.public);
    }
    let mut locals = management_read::local_parameters(&mut tx, &accounts).await?;
    let checked = accounts.iter()
        .filter(|a| services[&a.service_id].external && (a.active || scope.connection_id.is_some()))
        .filter(|a| matches!(remote.get(&a.id), Some((_, Some(_)))))
        .cloned()
        .collect::<Vec<_>>();
    let mut current = diagnostics::saved_many(&mut tx, &state, &checked).await?;
    let chat_accounts = accounts.iter().filter(|a| services[&a.service_id].code == "chat")
        .map(|a| (a.service_id, a.id)).collect::<Vec<_>>();
    let channels_enabled = crate::app::messenger::native_input::enabled_connections(&mut tx, &chat_accounts).await?;
    let pairs = accounts.iter().map(|a| (a.id, a.service_id)).collect::<Vec<_>>();
    let mut policies = BTreeMap::<i32, Vec<_>>::new();
    for (id, local, kind, name, policy) in capabilities::account_policies(&mut tx, &pairs, None, None).await? {
        if kind != "resource" {
            policies.entry(id).or_default().push((local, kind, name, policy));
        }
    }
    let mut connections = Vec::new();
    let mut capabilities = Vec::new();
    let mut unavailable = Vec::new();
    for account in accounts {
        let service = &services[&account.service_id];
        let local = locals.remove(&account.id).unwrap_or_default();
        connections.push(connection(service, &account, &public[&service.id], &local));
        let native = &native_by_service[&account.service_id];
        let chat = service.code != "chat" || channels_enabled.contains(&(service.id, account.id));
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
                && current.remove(&account.id).as_ref() == Some(&target)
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
        let mut overrides = BTreeMap::new();
        for (local, kind, name, policy) in policies.remove(&account.id).unwrap_or_default() {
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
