//! Move historical Administration policies without changing their meaning.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use sqlx::PgConnection;

use crate::{app::connection::runtime::MANAGEMENT_SCOPE, core::dbadmin::DbAdminError};

#[derive(Deserialize)]
struct Catalogue {
    builtin_retirement: BuiltInRetirement,
    chat: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct BuiltInRetirement {
    sources: Vec<Origin>,
    tools: BTreeMap<String, Tool>,
}

#[derive(Deserialize)]
struct Origin {
    code: String,
    routes: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
struct Tool {
    approval: Policy,
    available: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Policy {
    Enabled,
    Ask,
    Disabled,
}

impl Policy {
    fn stored(state: Option<&str>, enabled: bool) -> Self {
        match state {
            Some("enabled") => Self::Enabled,
            Some("ask") => Self::Ask,
            Some("disabled") => Self::Disabled,
            _ if enabled => Self::Enabled,
            _ => Self::Disabled,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::Ask => "ask",
            Self::Disabled => "disabled",
        }
    }
}

#[derive(sqlx::FromRow)]
struct FunctionState {
    owner: i32,
    function_name: String,
    capability_kind: String,
    state: Option<String>,
    enabled: bool,
}

impl FunctionState {
    fn policy(&self) -> Policy {
        Policy::stored(self.state.as_deref(), self.enabled)
    }
}

#[derive(sqlx::FromRow)]
struct Account {
    id: i32,
    service_id: i32,
    agent_id: i32,
    active: bool,
    singleton_key: Option<i32>,
}

struct Destination {
    service: i32,
    name: String,
    default: Policy,
    available: bool,
}

#[derive(sqlx::FromRow)]
struct Scope {
    id: i32,
    agent_id: i32,
    singleton_key: Option<i32>,
    active: bool,
    archived: bool,
    param_value: Option<String>,
}

#[derive(sqlx::FromRow)]
struct History {
    id: uuid::Uuid,
    agent_id: i32,
    connection_id: Option<i32>,
    capability_kind: String,
    capability_name: String,
    ongoing: bool,
}

pub(super) async fn synchronize(db: &mut PgConnection) -> Result<(), DbAdminError> {
    let rows: Vec<(String, i32)> = sqlx::query_as(
        "SELECT code,id FROM public.services
         WHERE code IN ('galaris_admin','platform_admin','galaris','service','conversation','chat')
         ORDER BY id FOR UPDATE",
    )
    .fetch_all(&mut *db)
    .await?;
    let ids: BTreeMap<_, _> = rows.into_iter().collect();
    let origin = match (ids.get("galaris_admin"), ids.get("platform_admin")) {
        (Some(_), Some(_)) => return Err(DbAdminError::Message(
            "Conflicting historical Administration Service identities",
        )),
        (older, newer) => older.or(newer).copied(),
    };
    if let Some(origin) = origin {
        let galaris = service(&ids, "galaris")?;
        let routes = destinations(&ids)?;
        retire(db, origin, galaris, &routes).await?;
    }
    if let Some(&galaris) = ids.get("galaris") {
        move_galaris_scopes(db, galaris, ids.get("service").copied()).await?;
    }
    Ok(())
}

fn service(services: &BTreeMap<String, i32>, code: &str) -> Result<i32, DbAdminError> {
    services.get(code).copied().ok_or_else(|| {
        DbAdminError::Plan(format!("Missing {code} Service for historical Administration migration"))
    })
}

fn destinations(ids: &BTreeMap<String, i32>) -> Result<BTreeMap<String, Destination>, DbAdminError> {
    let catalogue: Catalogue = serde_json::from_str(include_str!("tool_rename_catalog.json"))
        .map_err(|_| DbAdminError::Message("Invalid historical Administration tool catalogue"))?;
    let origin = catalogue.builtin_retirement.sources.iter()
        .find(|source| source.code == "platform_admin")
        .ok_or(DbAdminError::Message("Missing historical Administration tool catalogue"))?;
    let mut routes = BTreeMap::new();
    for (code, tools) in &origin.routes {
        let directly_to_chat = code == "conversation" && !ids.contains_key("conversation");
        let id = service(ids, if directly_to_chat { "chat" } else { code })?;
        for name in tools {
            let tool = catalogue.builtin_retirement.tools.get(name)
                .ok_or(DbAdminError::Message("Missing historical Administration tool policy"))?;
            let new_name = if directly_to_chat { catalogue.chat.get(name).unwrap_or(name) } else { name };
            routes.insert(name.clone(), Destination {
                service: id, name: new_name.clone(), default: tool.approval, available: tool.available,
            });
        }
    }
    Ok(routes)
}

async fn retire(
    db: &mut PgConnection,
    source: i32,
    galaris: i32,
    routes: &BTreeMap<String, Destination>,
) -> Result<(), DbAdminError> {
    check_plain_service(db, source).await?;
    let target_services: Vec<i32> = routes.values().map(|route| route.service)
        .collect::<BTreeSet<_>>().into_iter().collect();
    let origins: Vec<Account> = sqlx::query_as(
        "SELECT id,service_id,agent_id,active,singleton_key
         FROM public.connections WHERE service_id=$1 ORDER BY id FOR UPDATE",
    ).bind(source).fetch_all(&mut *db).await?;
    if origins.iter().any(|account| account.singleton_key != Some(0)) {
        return Err(DbAdminError::Message("Cannot move Administration: ambiguous connection slot"));
    }
    let origin_ids: Vec<_> = origins.iter().map(|account| account.id).collect();
    check_references(db, source, &origin_ids).await?;
    let history: Vec<History> = sqlx::query_as(
        "SELECT id,agent_id,connection_id,capability_kind,capability_name,
                (status='executing' OR (status IN ('pending','approved')
                    AND (expires_at IS NULL OR expires_at>statement_timestamp()))) AS ongoing
         FROM public.service_action_authorizations
         WHERE service_id=$1 OR connection_id=ANY($2) ORDER BY id FOR UPDATE",
    ).bind(source).bind(&origin_ids).fetch_all(&mut *db).await?;
    if history.iter().any(|item| item.ongoing) {
        return Err(DbAdminError::Message("Cannot move Administration while an authorization is in progress"));
    }
    if history.iter().any(|item| item.capability_kind != "tool" || !routes.contains_key(&item.capability_name)) {
        return Err(DbAdminError::Message("An Administration authorization has no known destination"));
    }
    if history.iter().any(|item| item.connection_id.is_some_and(|id|
        !origins.iter().any(|account| account.id == id && account.agent_id == item.agent_id))) {
        return Err(DbAdminError::Message("An Administration authorization references a different account"));
    }
    let unknown_parameter: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.connection_params
             WHERE connection_id=ANY($1) AND param_name<>$2)",
    ).bind(&origin_ids).bind(MANAGEMENT_SCOPE).fetch_one(&mut *db).await?;
    if unknown_parameter {
        return Err(DbAdminError::Message("An Administration connection parameter has no known destination"));
    }
    sqlx::query(
        "INSERT INTO public.connections(service_id,agent_id,active)
         SELECT destination.id,o.agent_id,a.deleted_at IS NULL
         FROM public.connections o JOIN public.agents a ON a.id=o.agent_id
         CROSS JOIN unnest($2::integer[]) AS destination(id)
         WHERE o.service_id=$1
         ON CONFLICT(service_id,agent_id,singleton_key) DO NOTHING",
    ).bind(source).bind(&target_services).execute(&mut *db).await?;
    let targets: BTreeMap<_, _> = sqlx::query_as::<_, Account>(
        "SELECT id,service_id,agent_id,active,singleton_key FROM public.connections
         WHERE service_id=ANY($1) AND singleton_key=0 ORDER BY id FOR UPDATE",
    ).bind(&target_services).fetch_all(&mut *db).await?.into_iter()
        .map(|account| ((account.service_id, account.agent_id), account.id)).collect();
    transfer_policies(db, source, routes, &target_services, &origins, &targets).await?;
    for scope in scopes(db, source).await? {
        if !scope.active && !matches!(scope.param_value.as_deref(), None | Some("usage")) {
            return Err(DbAdminError::Message("An inactive Administration connection has a delegated scope"));
        }
        let target = targets.get(&(galaris, scope.agent_id))
            .ok_or(DbAdminError::Message("An Administration scope has no Galaris connection"))?;
        if !scope.archived && !matches!(scope.param_value.as_deref(), None | Some("" | "usage")) {
            let active: bool = sqlx::query_scalar("SELECT active FROM public.connections WHERE id=$1")
                .bind(target).fetch_one(&mut *db).await?;
            if active != scope.active {
                return Err(DbAdminError::Message("Administration and Galaris activate a management scope differently"));
            }
        }
        rebind_scope(db, &scope, *target, false).await?;
    }
    for item in history {
        let route = &routes[&item.capability_name];
        let connection = targets.get(&(route.service, item.agent_id)).copied();
        sqlx::query("UPDATE public.service_action_authorizations SET service_id=$2, connection_id=$3 WHERE id=$1")
            .bind(item.id).bind(route.service).bind(connection).execute(&mut *db).await?;
    }
    sqlx::query("DELETE FROM public.connections WHERE service_id=$1")
        .bind(source).execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.services WHERE id=$1").bind(source).execute(db).await?;
    Ok(())
}

async fn transfer_policies(
    db: &mut PgConnection,
    source: i32,
    routes: &BTreeMap<String, Destination>,
    target_services: &[i32],
    origins: &[Account],
    targets: &BTreeMap<(i32, i32), i32>,
) -> Result<(), DbAdminError> {
    let mut services = target_services.to_vec();
    services.push(source);
    let rows: Vec<FunctionState> = sqlx::query_as(
        "SELECT service_id AS owner,function_name,capability_kind,state,enabled
         FROM public.service_function_state WHERE service_id=ANY($1) ORDER BY id FOR UPDATE",
    ).bind(&services).fetch_all(&mut *db).await?;
    let mut inherited = BTreeMap::new();
    let globals: BTreeMap<_, _> = rows.iter().filter(|row| row.owner != source && row.capability_kind == "tool")
        .map(|row| ((row.owner, row.function_name.as_str()), row.policy())).collect();
    for row in rows.iter().filter(|row| row.owner == source) {
        let Some(route) = routes.get(&row.function_name).filter(|_| row.capability_kind == "tool") else {
            return Err(DbAdminError::Message("Unknown global Administration function policy"));
        };
        let policy = row.policy();
        inherited.insert(row.function_name.as_str(), policy);
        if policy == Policy::Disabled {
            match globals.get(&(route.service, route.name.as_str())) {
                Some(Policy::Disabled) => {}
                Some(_) => return Err(DbAdminError::Message("Conflicting global Administration function policy")),
                None => {
                    sqlx::query(
                        "INSERT INTO public.service_function_state(service_id,function_name,capability_kind,state,enabled)
                         VALUES($1,$2,'tool','disabled',false)",
                    ).bind(route.service).bind(&route.name).execute(&mut *db).await?;
                }
            }
        } else if !origins.iter().any(|account| account.active) {
            return Err(DbAdminError::Message("An enabled Administration policy has no active connection"));
        }
    }
    let origin_ids: BTreeSet<_> = origins.iter().map(|account| account.id).collect();
    let account_ids: Vec<_> = origin_ids.iter().copied().chain(targets.values().copied()).collect();
    let locals: Vec<FunctionState> = sqlx::query_as(
        "SELECT connection_id AS owner,function_name,capability_kind,state,enabled
         FROM public.connection_function_state WHERE connection_id=ANY($1) ORDER BY id FOR UPDATE",
    ).bind(&account_ids).fetch_all(&mut *db).await?;
    if locals.iter().any(|row| origin_ids.contains(&row.owner)
        && (row.capability_kind != "tool" || !routes.contains_key(&row.function_name))) {
        return Err(DbAdminError::Message("Unknown local Administration function policy"));
    }
    let local: BTreeMap<_, _> = locals.iter().filter(|row| row.capability_kind == "tool")
        .map(|row| ((row.owner, row.function_name.as_str()), row.policy())).collect();
    let (mut connections, mut names, mut states, mut enabled) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for account in origins {
        for (name, route) in routes {
            let target = targets.get(&(route.service, account.agent_id))
                .ok_or(DbAdminError::Message("Missing destination for an Administration account"))?;
            let explicit = local.get(&(account.id, name.as_str())).copied();
            if !account.active && explicit.is_some_and(|policy| policy != Policy::Disabled) {
                return Err(DbAdminError::Message("An inactive Administration account has an enabled policy"));
            }
            let existing = local.get(&(*target, route.name.as_str())).copied();
            let global = globals.get(&(route.service, route.name.as_str())).copied();
            let inherited = inherited.get(name.as_str()).copied();
            let desired = if !account.active && explicit.is_none() {
                if !route.available || existing.is_some() || global.is_some() { continue; }
                Policy::Disabled
            } else {
                explicit.or(inherited).unwrap_or(route.default)
            };
            if existing.is_some_and(|policy| policy != desired) {
                return Err(DbAdminError::Message("Conflicting local Administration function policy"));
            }
            if existing.is_some() { continue; }
            if global.is_some_and(|policy| Some(policy) != inherited && policy != desired) {
                return Err(DbAdminError::Message("Conflicting inherited Administration function policy"));
            }
            connections.push(*target);
            names.push(route.name.as_str());
            states.push(desired.as_str());
            enabled.push(desired == Policy::Enabled);
        }
    }
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,capability_kind,state,enabled)
         SELECT connection_id,function_name,'tool',state,enabled
         FROM unnest($1::integer[],$2::text[],$3::text[],$4::boolean[])
           AS policy(connection_id,function_name,state,enabled)",
    ).bind(connections).bind(names).bind(states).bind(enabled).execute(db).await?;
    Ok(())
}

async fn scopes(db: &mut PgConnection, service: i32) -> Result<Vec<Scope>, sqlx::Error> {
    sqlx::query_as(
        "SELECT p.id,c.agent_id,c.singleton_key,c.active,a.deleted_at IS NOT NULL AS archived,p.param_value
         FROM public.connection_params p JOIN public.connections c ON c.id=p.connection_id
         JOIN public.agents a ON a.id=c.agent_id
         WHERE c.service_id=$1 AND p.param_name=$2 ORDER BY p.id FOR UPDATE OF p,c",
    ).bind(service).bind(MANAGEMENT_SCOPE).fetch_all(db).await
}

async fn move_galaris_scopes(db: &mut PgConnection, galaris: i32, service: Option<i32>) -> Result<(), DbAdminError> {
    for scope in scopes(db, galaris).await? {
        let Some(value) = scope.param_value.as_deref().filter(|value| !value.is_empty()) else {
            sqlx::query("DELETE FROM public.connection_params WHERE id=$1")
                .bind(scope.id).execute(&mut *db).await?;
            continue;
        };
        if scope.singleton_key != Some(0) || !matches!(value, "usage" | "personal" | "team" | "all") {
            return Err(DbAdminError::Message("A Galaris management scope is ambiguous"));
        }
        let service = service.ok_or(DbAdminError::Message("The Services destination for Galaris management is missing"))?;
        sqlx::query(
            "INSERT INTO public.connections(service_id,agent_id,active) VALUES($1,$2,$3)
             ON CONFLICT(service_id,agent_id,singleton_key) DO NOTHING",
        ).bind(service).bind(scope.agent_id).bind(!scope.archived && scope.active).execute(&mut *db).await?;
        let (target, active): (i32, bool) = sqlx::query_as(
            "SELECT id,active FROM public.connections WHERE service_id=$1 AND agent_id=$2 AND singleton_key=0 FOR UPDATE",
        ).bind(service).bind(scope.agent_id).fetch_one(&mut *db).await?;
        if !scope.archived && value != "usage" && scope.active != active {
            return Err(DbAdminError::Message("Galaris and Services activate a management scope differently"));
        }
        rebind_scope(db, &scope, target, true).await?;
    }
    Ok(())
}

async fn rebind_scope(db: &mut PgConnection, scope: &Scope, target: i32, galaris_to_service: bool) -> Result<(), DbAdminError> {
    let target_scope: Option<(i32, Option<String>)> = sqlx::query_as(
        "SELECT id,param_value FROM public.connection_params WHERE connection_id=$1 AND param_name=$2 FOR UPDATE",
    ).bind(target).bind(MANAGEMENT_SCOPE).fetch_optional(&mut *db).await?;
    let value = |value: Option<&str>| value.filter(|value| !value.is_empty()).unwrap_or("usage").to_owned();
    if let Some((id, existing)) = target_scope {
        if !(galaris_to_service && existing.as_deref().is_none_or(str::is_empty))
            && value(existing.as_deref()) != value(scope.param_value.as_deref())
        {
            return Err(DbAdminError::Message("Source and destination Administration management scopes differ"));
        }
        if galaris_to_service {
            sqlx::query("UPDATE public.connection_params SET param_value=$2 WHERE id=$1")
                .bind(id).bind(&scope.param_value).execute(&mut *db).await?;
        }
        sqlx::query("DELETE FROM public.connection_params WHERE id=$1")
            .bind(scope.id).execute(&mut *db).await?;
    } else {
        sqlx::query("UPDATE public.connection_params SET connection_id=$2 WHERE id=$1")
            .bind(scope.id).bind(target).execute(db).await?;
    }
    Ok(())
}

async fn check_plain_service(db: &mut PgConnection, service: i32) -> Result<(), DbAdminError> {
    let customized: bool = sqlx::query_scalar(
        "SELECT EXISTS(
           SELECT FROM public.services s
           CROSS JOIN LATERAL jsonb_each(to_jsonb(s)) AS item(name,value)
           WHERE s.id=$1 AND item.name IN (
             'global_params','icon','catalog','mcp_config','rest_config','file_share_config',
             'messenger_config','listener_config','mail_config','calendar_config','work_config'
           ) AND item.value NOT IN ('null','{}','[]','false','0','\"\"')
         ) OR EXISTS(
           SELECT FROM public.services s CROSS JOIN LATERAL jsonb_each(s.conversation_tools) AS item(name,value)
           WHERE s.id=$1 AND item.value <> '[]'
         )",
    ).bind(service).fetch_one(db).await?;
    if customized {
        return Err(DbAdminError::Message("An Administration Service has custom configuration with no destination"));
    }
    Ok(())
}

async fn check_references(db: &mut PgConnection, source: i32, accounts: &[i32]) -> Result<(), DbAdminError> {
    // PostgreSQL may have references outside the application's model registry.
    // Test unconsumed keys even when their FK would cascade or set them to null.
    let references: Vec<(String, String, String, bool, String)> = sqlx::query_as(
        "SELECT n.nspname::text,r.relname::text,a.attname::text,f.confrelid='public.services'::regclass,
                format('SELECT EXISTS(SELECT FROM %I.%I WHERE %I=ANY($1))',n.nspname,r.relname,a.attname)
         FROM pg_catalog.pg_constraint f
         JOIN pg_catalog.pg_class r ON r.oid=f.conrelid
         JOIN pg_catalog.pg_namespace n ON n.oid=r.relnamespace
         CROSS JOIN LATERAL unnest(f.conkey,f.confkey) AS key(child,parent)
         JOIN pg_catalog.pg_attribute a ON a.attrelid=f.conrelid AND a.attnum=key.child
         JOIN pg_catalog.pg_attribute p ON p.attrelid=f.confrelid AND p.attnum=key.parent
         WHERE f.contype='f' AND f.confrelid IN ('public.services'::regclass,'public.connections'::regclass)
           AND p.attname='id'",
    ).fetch_all(&mut *db).await?;
    for (schema, table, column, service, query) in references {
        let consumed = schema == "public" && match (table.as_str(), column.as_str(), service) {
            ("connections" | "service_function_state" | "service_action_authorizations", "service_id", true)
            | ("connection_params" | "connection_function_state" | "service_action_authorizations", "connection_id", false) => true,
            _ => false,
        };
        if consumed { continue; }
        let ids = if service { std::slice::from_ref(&source) } else { accounts };
        if !ids.is_empty() && sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(query.as_str())).bind(ids).fetch_one(&mut *db).await? {
            return Err(DbAdminError::Message("An unrelated table still references historical Administration data"));
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests/legacy_service_administration/mod.rs"]
mod tests;
