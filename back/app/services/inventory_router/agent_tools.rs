//! Human administration catalog. The UI needs dormant services and disabled
//! functions as well as the per-account tools available to an active agent.
use super::{visibility::Visibility, *};
use crate::app::connection::delegated_catalogue::mail_addresses;
use crate::core::http::localized;
use futures_util::{StreamExt, stream};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

type Tx<'a> = Transaction<'a, Postgres>;

struct Account {
    metadata: Metadata,
    channel: bool,
}

struct Group {
    service: Service,
    tools: BTreeMap<&'static str, &'static Definition>,
    accounts: Vec<Account>,
}

struct Projection {
    groups: Vec<Group>,
    overrides: BTreeMap<(bool, i32), BTreeMap<String, Policy>>,
    visibility: Visibility,
}

impl Projection {
    async fn read(
        tx: &mut Tx<'_>,
        state: &AppState,
        agent: i32,
        driver: &str,
        include_inactive: bool,
        worker: Worker,
    ) -> Result<Self, ApiError> {
        let channels = read::configured_channels(tx).await?;
        let services = sqlx::query_as::<_, Service>(&format!(
            "{SELECT} WHERE $1 OR id IN (SELECT service_id FROM public.connections
               WHERE agent_id=$2 AND active) ORDER BY code"
        ))
        .bind(include_inactive)
        .bind(agent)
        .fetch_all(&mut **tx)
        .await?;
        let mut accounts = BTreeMap::<i32, Vec<Account>>::new();
        let connections = sqlx::query_as::<_, (i32, i32, bool)>(
            "SELECT c.id,c.service_id,s.code='chat'
             FROM public.connections c JOIN public.services s ON s.id=c.service_id
             WHERE c.agent_id=$1 AND c.active ORDER BY c.id",
        )
        .bind(agent)
        .fetch_all(&mut **tx)
        .await?;
        let mut ids = Vec::new();
        for (id, service_id, chat) in connections {
            let channel = !chat
                || crate::app::messenger::native_input::connection_channel_enabled(
                    tx, service_id, id,
                )
                .await?;
            let metadata = Metadata {
                id,
                service_id,
                agent_id: agent,
                active: true,
                managed: true,
            };
            accounts
                .entry(service_id)
                .or_default()
                .push(Account { metadata, channel });
            ids.push(id);
        }
        let policies = sqlx::query_as::<_,(bool,i32,String,Policy)>(
            "SELECT true,connection_id,function_name,
                coalesce(state,case enabled when true then 'enabled' else 'disabled' end)::text
             FROM public.connection_function_state WHERE connection_id=ANY($1) AND capability_kind='tool'
             UNION ALL
             SELECT false,service_id,function_name,
                coalesce(state,case enabled when true then 'enabled' else 'disabled' end)::text
             FROM public.service_function_state WHERE service_id=ANY($2) AND capability_kind='tool'")
            .bind(ids).bind(accounts.keys().copied().collect::<Vec<_>>()).fetch_all(&mut **tx).await?;
        let mut overrides = BTreeMap::<_, BTreeMap<_, _>>::new();
        for (local, id, name, policy) in policies {
            overrides
                .entry((local, id))
                .or_default()
                .insert(name, policy);
        }
        let visibility = Visibility::load(tx, state, agent, driver, &services, worker).await?;
        let mut groups = Vec::new();
        for service in services {
            let tools = service.native(&channels);
            if tools.is_empty() && !service.external {
                continue;
            }
            groups.push(Group {
                accounts: accounts.remove(&service.id).unwrap_or_default(),
                service,
                tools,
            });
        }
        Ok(Self {
            groups,
            overrides,
            visibility,
        })
    }

    fn permitted(&self, group: &Group, account: &Account, name: &str) -> bool {
        // Python's default blocked set is bound to the exact Service code.
        // Protocol families mounted on a custom service use its own overrides.
        let definition = group
            .tools
            .get(name)
            .filter(|d| d.service == group.service.code);
        let capability = capabilities::Capability {
            name,
            kind: Kind::Tool,
            default: definition.map_or(Policy::Enabled, |d| d.default),
            native: definition.is_some(),
        };
        let lookup = |local, id| {
            self.overrides
                .get(&(local, id))
                .and_then(|rows| rows.get(name))
                .copied()
        };
        capabilities::project(
            capability,
            lookup(true, account.metadata.id),
            lookup(false, group.service.id),
            0,
        )
        .effective_state
            != Policy::Disabled
    }

    fn enabled(&self, group: &Group, account: &Account, tool: &Definition) -> bool {
        self.visibility.supported(tool)
            && self.visibility.allowed(tool)
            && (tool.service != "messenger" || account.channel)
            && self.permitted(group, account, &tool.name)
    }
}

/// Work discovery shares the live per-account predicates but exposes only
/// enabled, work-capable declarations. An account must satisfy all predicates
/// on its own before its function name can be deduplicated.
pub(crate) async fn native(
    tx: &mut Tx<'_>,
    state: &AppState,
    agent: i32,
    driver: &str,
    python: bool,
) -> Result<Vec<&'static Definition>, ApiError> {
    let projection = Projection::read(tx, state, agent, driver, false, Worker { python }).await?;
    let mut entries = BTreeMap::new();
    for group in &projection.groups {
        for &tool in group.tools.values() {
            if tool.work
                && projection.visibility.visible(tool)
                && group
                    .accounts
                    .iter()
                    .any(|account| projection.enabled(group, account, tool))
            {
                entries.insert((&tool.service, &tool.name), tool);
            }
        }
    }
    Ok(entries.into_values().collect())
}

async fn authorize_agent(
    tx: &mut Tx<'_>,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
) -> Result<(String, i32), ApiError> {
    actor.lock_identity(tx, headers).await?;
    if !authorize::check_any_in(&mut **tx, actor, read::READ_PRIVILEGES).await? {
        return Err(authorize::missing_privileges(
            headers,
            read::READ_PRIVILEGES,
        ));
    }
    let global = authorize::check_any_in(&mut **tx, actor, &["AGENT_MANAGE_ALL"]).await?;
    let scope: (String, i32) = sqlx::query_as(
        "SELECT lower(trim(agent_driver)),authorization_version
         FROM public.agents WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3)",
    )
    .bind(agent)
    .bind(actor.user.id)
    .bind(global)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                headers,
                [
                    "Access denied by assertion rule",
                    "Accès refusé par la règle d’autorisation",
                    "断言规则拒绝访问",
                ],
            ),
        )
    })?;
    crate::app::dispatch::DriverPolicy::for_driver(Some(&scope.0))
        .map_err(|_| ApiError::internal())?;
    Ok(scope)
}

type Tools = Vec<(Kind, String, String)>;
type Results = BTreeMap<i32, (Inventory, Option<Tools>)>;

async fn probe(
    pool: sqlx::PgPool,
    id: i32,
    target: Inventory,
) -> (i32, (Inventory, Option<Tools>)) {
    let tools = target.public_list(&pool, false).await;
    (id, (target, tools))
}

async fn remote(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
) -> Result<(i32, Results), ApiError> {
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let (_, version) = authorize_agent(&mut tx, actor, headers, agent).await?;
    let ids = sqlx::query_as::<_, (i32, i32)>(
        "SELECT c.id,c.service_id FROM public.connections c
         JOIN public.services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND c.active AND s.mcp_config<>'null'::jsonb ORDER BY c.id",
    )
    .bind(agent)
    .fetch_all(&mut *tx)
    .await?;
    let mut pending = Vec::new();
    for (id, service_id) in ids {
        let account = Metadata {
            id,
            service_id,
            agent_id: agent,
            active: true,
            managed: true,
        };
        if let Some(target) = diagnostics::saved(&mut tx, state, &account).await? {
            pending.push(probe(state.pool.clone(), id, target));
        }
    }
    tx.commit().await?;
    let results = stream::iter(pending).buffer_unordered(4).collect().await;
    Ok((version, results))
}

fn render(
    projection: &Projection,
    group: &Group,
    account: Option<&Account>,
    driver: &str,
    address: &str,
    external: Result<Tools, &str>,
) -> Value {
    let service = &group.service;
    let mut tools = Vec::new();
    for tool in group.tools.values() {
        if projection.visibility.visible(tool) {
            let enabled = account.is_some_and(|a| projection.enabled(group, a, tool));
            tools.push(json!({"name":tool.name,"description":tool.description,"enabled":enabled}));
        }
    }
    let mut error = "";
    match external {
        Ok(items) => {
            for (_, name, description) in items {
                let enabled = account.is_some_and(|a| projection.permitted(group, a, &name));
                tools.push(json!({"name":name,"description":description,"enabled":enabled}));
            }
        }
        Err(message) => error = message,
    }
    tools.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    let source = if group.tools.is_empty() {
        "external"
    } else if service.external {
        "mixed"
    } else {
        "native"
    };
    json!({
        "service_id":service.id,"service_code":service.code,"service_label":service.label,
        "service_description":service.description,
        "connection_id":account.map(|a|a.metadata.id),"mail_address":address,
        "active":account.is_some(),"source":source,"runtime":driver,"error":error,"mcp_tools":tools
    })
}

/// Capture the authorized local inventory without opening remote sessions
/// from an evidence read. Keep unobserved external tools explicit.
pub(crate) async fn local_catalog(
    tx: &mut Tx<'_>,
    state: &AppState,
    agent: i32,
    driver: &str,
) -> Result<(Vec<Value>, BTreeSet<&'static str>), ApiError> {
    let projection =
        Projection::read(tx, state, agent, driver, true, Worker { python: false }).await?;
    let tools = render_catalog(
        tx,
        state,
        driver,
        &projection,
        Results::new(),
        "External MCP tools were not inspected during capture.",
    )
    .await?;
    Ok((tools, projection.visibility.runtime))
}

pub(super) async fn catalog(
    State(state): State<AppState>,
    Extension(worker): Extension<Worker>,
    actor: Actor,
    headers: HeaderMap,
    Path(agent): Path<i32>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let (version, results) = remote(&state, &actor, &headers, agent).await?;
    // Network I/O happened outside SQL. Re-read all grants, active accounts,
    // credential bindings and policy before releasing any metadata.
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let (driver, current) = authorize_agent(&mut tx, &actor, &headers, agent).await?;
    if current != version {
        return Err(denied());
    }
    let projection = Projection::read(&mut tx, &state, agent, &driver, true, worker).await?;
    let failure = localized(
        &headers,
        [
            "The external MCP server could not be inspected.",
            "Le serveur MCP externe n’a pas pu être inspecté.",
            "无法检查外部 MCP 工具器。",
        ],
    );
    let groups = render_catalog(&mut tx, &state, &driver, &projection, results, failure).await?;
    tx.commit().await?;
    Ok(Json(groups))
}

async fn render_catalog(
    tx: &mut Tx<'_>,
    state: &AppState,
    driver: &str,
    projection: &Projection,
    mut results: Results,
    failure: &str,
) -> Result<Vec<Value>, ApiError> {
    let mail = projection
        .groups
        .iter()
        .filter(|g| g.service.mail)
        .flat_map(|group| group.accounts.iter().map(|account| account.metadata.id))
        .collect::<Vec<_>>();
    let addresses = mail_addresses(tx, &mail).await?;
    let mut groups = Vec::new();
    for group in &projection.groups {
        if group.accounts.is_empty() {
            groups.push(render(projection, group, None, driver, "", Ok(Vec::new())));
        }
        for account in &group.accounts {
            let id = account.metadata.id;
            let address = addresses.get(&id).map_or("", String::as_str);
            let external = if !group.service.external {
                Ok(Vec::new())
            } else if let Some((target, Some(rows))) = results.remove(&id)
                && diagnostics::saved(tx, state, &account.metadata)
                    .await?
                    .as_ref()
                    == Some(&target)
            {
                Ok(rows)
            } else {
                Err(failure)
            };
            groups.push(render(
                projection,
                group,
                Some(account),
                driver,
                address,
                external,
            ));
        }
    }
    Ok(groups)
}
