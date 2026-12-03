//! Carry historical MCP tool policies to their canonical names without broadening access.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use galaris_database::{Connection, Error, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_data::Catalogue;
use serde::Deserialize;
use serde_json::{Map, Number, Value};

use crate::function_policy::State;

const CHAT: &str = "app.services.rename_chat_tools";
const DOMAINS: &str = "app.services.rename_domain_tools";
const TASK_MARKER: &str = "services.task_run_policies_merged";
type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Deserialize)]
struct ToolNames {
    chat: BTreeMap<String, String>,
    builtin_retirement: BuiltinRetirementNames,
    conversation_merge: ConversationMergeNames,
    domains: Vec<ServiceNames>,
    persisted_arguments: PersistedArguments,
    retired_task_tools: Vec<String>,
}

#[derive(Deserialize)]
struct PersistedArguments {
    service_code: BTreeSet<String>,
    service_id: BTreeSet<String>,
}

#[derive(Deserialize)]
pub(super) struct BuiltinRetirementNames {
    pub management_scope_param: String,
    pub sources: Vec<RetiredBuiltin>,
    pub tools: BTreeMap<String, LegacyTool>,
}

#[derive(Deserialize)]
pub(super) struct RetiredBuiltin {
    pub code: String,
    pub routes: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
pub(super) struct LegacyTool {
    pub approval: State,
    pub available: bool,
}

#[derive(Deserialize)]
pub(super) struct ConversationMergeNames {
    pub legacy_tools: Vec<String>,
    pub chat_channel_param: String,
    pub voice_auto_answer_param: String,
}

#[derive(Deserialize)]
struct ServiceNames {
    service: String,
    names: BTreeMap<String, String>,
}

fn names() -> Result<&'static ToolNames, String> {
    static RESULT: OnceLock<Result<ToolNames, String>> = OnceLock::new();
    RESULT.get_or_init(|| serde_json::from_str(include_str!("tool_rename_catalog.json"))
        .map_err(|error| format!("invalid compiled Service tool names: {error}")))
        .as_ref().map_err(Clone::clone)
}

fn json_numbers_equal(left: &Number, right: &Number) -> bool {
    if left == right {
        return true;
    }
    let decimal = |number: &Number| number.to_string().contains(['.', 'e', 'E']);
    match (decimal(left), decimal(right)) {
        (false, false) => left.to_string() == "-0" && right.to_string() == "0"
            || right.to_string() == "-0" && left.to_string() == "0",
        (true, true) => left.as_f64().zip(right.as_f64()).is_some_and(|(a, b)| a == b),
        (true, false) | (false, true) => {
            let (float, integer) = if decimal(left) { (left, right) } else { (right, left) };
            float.as_f64().is_some_and(|value| {
                value.fract() == 0.0 && (integer.to_string() == format!("{value:.0}")
                    || value == 0.0 && matches!(integer.to_string().as_str(), "0" | "-0"))
            })
        }
    }
}

fn legacy_json_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => json_numbers_equal(a, b),
        (Value::Bool(flag), Value::Number(number)) | (Value::Number(number), Value::Bool(flag)) => {
            json_numbers_equal(number, &Number::from(u8::from(*flag)))
        }
        (Value::Array(a), Value::Array(b)) =>
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| legacy_json_equal(a, b)),
        (Value::Object(a), Value::Object(b)) =>
            a.len() == b.len() && a.iter().all(|(key, value)| b.get(key).is_some_and(|other| legacy_json_equal(value, other))),
        _ => left == right,
    }
}

/// Read a persisted tool reference. This does not resolve an account,
/// grant authority, change an argument expression or invoke the tool.
pub fn canonical_persisted_tool_call(
    name: &str,
    arguments: Option<&mut Map<String, Value>>,
) -> Result<String, String> {
    let catalogue = names()?;
    let canonical = match name.strip_prefix("tool_admin_") {
        Some(suffix) => format!("service_admin_{suffix}"),
        None => match name {
            "tools_list" => "services_list".into(),
            "agent_tool_list" => "agent_service_list".into(),
            name => name.into(),
        },
    };
    let canonical = catalogue.domains.iter().find_map(|domain| domain.names.get(&canonical))
        .map_or(canonical.as_str(), String::as_str);
    let canonical = if canonical == "task_stop" { "task_cancel" } else { canonical };
    let alias = if catalogue.persisted_arguments.service_id.contains(canonical) {
        Some(("tool_id", "service_id"))
    } else if catalogue.persisted_arguments.service_code.contains(canonical) {
        Some(("tool_code", "service_code"))
    } else {
        None
    };
    if let Some((old, new)) = alias
        && let Some(arguments) = arguments.filter(|values| !values.contains_key("$expr"))
        && let Some(value) = arguments.get(old)
    {
        if arguments.get(new).is_some_and(|current| !legacy_json_equal(current, value)) {
            return Err("Conflicting legacy and current service references".into());
        }
        let value = arguments.remove(old).expect("checked historical argument");
        arguments.insert(new.into(), value);
    }
    Ok(canonical.into())
}

pub(super) fn conversation_merge_names() -> Result<&'static ConversationMergeNames, String> {
    let catalogue = names()?;
    let merge = &catalogue.conversation_merge;
    let unique = merge.legacy_tools.iter().map(String::as_str).collect::<BTreeSet<_>>();
    if unique.is_empty() || unique.len() != merge.legacy_tools.len() || unique.contains("")
        || !catalogue.chat.keys().all(|name| unique.contains(name.as_str()))
        || merge.chat_channel_param.is_empty() || merge.voice_auto_answer_param.is_empty()
        || merge.chat_channel_param == merge.voice_auto_answer_param
    {
        return Err("invalid compiled Conversation merge names".into());
    }
    Ok(merge)
}

pub(super) fn builtin_retirement_names() -> Result<&'static BuiltinRetirementNames, String> {
    let catalogue = names()?;
    let retired = &catalogue.builtin_retirement;
    let mut names = BTreeSet::new();
    if retired.management_scope_param.is_empty()
        || retired.sources.iter().map(|source| source.code.as_str()).ne(["platform_admin", "voice"])
        || retired.sources.iter().any(|source| source.routes.is_empty() || source.routes.iter().any(|(target, tools)| {
            !matches!(target.as_str(), "galaris" | "conversation")
                || tools.is_empty() || tools.iter().any(|name| !names.insert(name) || !retired.tools.contains_key(name))
        }))
        || names.len() != retired.tools.len()
        || retired.tools.values().any(|tool| tool.approval == State::Disabled)
    {
        return Err("invalid compiled historical built-in Service projection".into());
    }
    Ok(retired)
}

pub(super) fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_reconciler(
        "app.services.tool_renames", CHAT, &["app.services.merge_conversation_into_chat"], true,
        async |ctx| reconcile(ctx.database, false).await,
    )?;
    catalogue.register_reconciler(
        "app.services.tool_renames", DOMAINS, &[CHAT], true,
        async |ctx| reconcile(ctx.database, true).await,
    )
}

enum Failure {
    Database(Error),
    Conflict { table: &'static str, from: String, to: String },
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

impl Failure {
    fn diagnostic(&self, database: &Settings) -> String {
        match self {
            Self::Database(error) => database.diagnostic(error),
            Self::Conflict { table, from, to } => format!("Conflicting {table} policies for {from} and {to}"),
        }
    }
}

async fn reconcile(database: &Settings, domains: bool) -> Result<(), String> {
    let catalogue = names()?;
    let mut connection = database.connect_for_write("galaris-dbadmin").await?;
    let mut tx = connection.begin().await
        .map_err(|error| format!("begin Service tool policy reconciliation: {}", database.diagnostic(&error)))?;
    let result = if domains {
        rename_domains(&mut tx, catalogue).await
    } else {
        rename_service_tools(&mut tx, "chat", &catalogue.chat).await
    };
    match result {
        Ok(()) => tx.commit().await
            .map_err(|error| format!("commit Service tool policy reconciliation: {}", database.diagnostic(&error))),
        Err(error) => {
            let primary = error.diagnostic(database);
            match tx.rollback().await {
                Ok(()) => Err(primary),
                Err(error) => Err(format!("{primary}\nrollback Service tool policy reconciliation: {}", database.diagnostic(&error))),
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Level {
    Service,
    Connection,
}

impl Level {
    fn table(self) -> &'static str {
        match self {
            Self::Service => "service_function_state",
            Self::Connection => "connection_function_state",
        }
    }

    fn owner(self) -> &'static str {
        match self {
            Self::Service => "service_id",
            Self::Connection => "connection_id",
        }
    }

    fn scope(self) -> &'static str {
        match self {
            Self::Service => "service_id = $1",
            Self::Connection => "connection_id IN (SELECT id FROM public.connections WHERE service_id = $1)",
        }
    }
}

struct Policy {
    id: i32,
    owner: i32,
    name: String,
    state: State,
}

fn policy_state(state: Option<&str>, enabled: bool) -> State {
    match state {
        Some("ask") => State::Ask,
        Some("enabled") => State::Enabled,
        Some("disabled") => State::Disabled,
        _ if enabled => State::Enabled,
        _ => State::Disabled,
    }
}

fn priority(state: State) -> u8 {
    match state {
        State::Enabled => 0,
        State::Ask => 1,
        State::Disabled => 2,
    }
}

async fn service_id(tx: &mut Tx<'_>, code: &str) -> Result<Option<i32>, Error> {
    query_scalar("SELECT id FROM public.services WHERE code = $1 FOR UPDATE")
        .bind(code).fetch_optional(&mut **tx).await
}

async fn policy_rows(tx: &mut Tx<'_>, service: i32, level: Level, names: &[&str]) -> Result<Vec<Policy>, Error> {
    let sql = format!(
        "SELECT id, {} AS owner, function_name, state, enabled FROM public.{}
         WHERE {} AND capability_kind = 'tool' AND function_name = ANY($2) ORDER BY id FOR UPDATE",
        level.owner(), level.table(), level.scope(),
    );
    query(&sql).bind(service).bind(names).fetch_all(&mut **tx).await?
        .iter().map(|row| Ok(Policy {
            id: row.try_get("id")?,
            owner: row.try_get("owner")?,
            name: row.try_get("function_name")?,
            state: policy_state(row.try_get("state")?, row.try_get("enabled")?),
        })).collect()
}

async fn delete_policy(tx: &mut Tx<'_>, level: Level, id: i32) -> Result<(), Error> {
    query(&format!("DELETE FROM public.{} WHERE id = $1", level.table()))
        .bind(id).execute(&mut **tx).await.map(|_| ())
}

async fn rename_service_tools(
    tx: &mut Tx<'_>, service: &str, renames: &BTreeMap<String, String>,
) -> Result<(), Failure> {
    let Some(service) = service_id(tx, service).await? else { return Ok(()) };
    let names = renames.keys().chain(renames.values()).map(String::as_str).collect::<Vec<_>>();
    for level in [Level::Service, Level::Connection] {
        let rows = policy_rows(tx, service, level, &names).await?;
        let by_name = rows.iter().map(|row| ((row.owner, row.name.as_str()), row)).collect::<BTreeMap<_, _>>();
        for row in &rows {
            let Some(current) = renames.get(&row.name) else { continue };
            match by_name.get(&(row.owner, current.as_str())) {
                None => {
                    query(&format!("UPDATE public.{} SET function_name = $2 WHERE id = $1", level.table()))
                        .bind(row.id).bind(current).execute(&mut **tx).await?;
                }
                Some(replacement) if replacement.state == row.state => delete_policy(tx, level, row.id).await?,
                Some(_) => return Err(Failure::Conflict {
                    table: level.table(), from: row.name.clone(), to: current.clone(),
                }),
            }
        }
    }
    let retired = renames.keys().map(String::as_str).collect::<Vec<_>>();
    invalidate_approvals(tx, service, &retired).await?;
    Ok(())
}

async fn invalidate_approvals(tx: &mut Tx<'_>, service: i32, names: &[&str]) -> Result<(), Error> {
    // Historical approvals cannot authorize a different name/fingerprint.
    // Executing/terminal rows are immutable, including their receipts.
    query(
        "WITH boundary AS (SELECT clock_timestamp() AS at)
         UPDATE public.service_action_authorizations AS approval SET status = 'invalidated',
             encrypted_arguments = NULL, notification_due_at = NULL,
             wake_due_at = boundary.at, finished_at = boundary.at
         FROM boundary
         WHERE (approval.service_id = $1 OR approval.connection_id IN (
             SELECT id FROM public.connections WHERE service_id = $1
         )) AND approval.capability_kind = 'tool' AND approval.capability_name = ANY($2)
             AND approval.status IN ('pending', 'approved')",
    ).bind(service).bind(names).execute(&mut **tx).await.map(|_| ())
}

struct TaskFamily {
    target: &'static str,
    defaults: &'static [(&'static str, State)],
    initial_destination_only: bool,
}

const TASK_FAMILIES: &[TaskFamily] = &[
    TaskFamily { target: "task_run", defaults: &[("task_run", State::Enabled), ("task_submit", State::Ask)], initial_destination_only: true },
    TaskFamily { target: "task_get", defaults: &[("task_get", State::Enabled), ("task_status", State::Enabled)], initial_destination_only: false },
    TaskFamily { target: "task_resume", defaults: &[("task_resume", State::Enabled), ("task_retry", State::Enabled)], initial_destination_only: false },
    TaskFamily { target: "task_cancel", defaults: &[("task_stop", State::Ask), ("task_stop_conversation", State::Ask)], initial_destination_only: false },
];

async fn rename_domains(tx: &mut Tx<'_>, catalogue: &ToolNames) -> Result<(), Failure> {
    for domain in &catalogue.domains {
        rename_service_tools(tx, &domain.service, &domain.names).await?;
    }
    let Some(task) = service_id(tx, "task").await? else { return Ok(()) };
    let marker: Option<Option<String>> = query_scalar("SELECT value FROM public.params WHERE name = $1 FOR UPDATE")
        .bind(TASK_MARKER).fetch_optional(&mut **tx).await?;
    let initial = marker.as_ref().and_then(Option::as_deref) != Some("true");
    for family in TASK_FAMILIES {
        merge_task_family(tx, task, family, initial && family.initial_destination_only).await?;
    }
    let mut retired = catalogue.retired_task_tools.iter().map(String::as_str).collect::<Vec<_>>();
    if initial {
        retired.push("task_run");
    }
    invalidate_approvals(tx, task, &retired).await?;
    if initial {
        query("INSERT INTO public.params(name, value) VALUES ($1, 'true') ON CONFLICT(name) DO UPDATE SET value = 'true'")
            .bind(TASK_MARKER).execute(&mut **tx).await?;
    }
    Ok(())
}

async fn store_policy(
    tx: &mut Tx<'_>, level: Level, owner: i32, target: &str, current: Option<&Policy>, state: State,
) -> Result<(), Error> {
    if let Some(current) = current {
        query(&format!("UPDATE public.{} SET state = $2, enabled = $3 WHERE id = $1", level.table()))
            .bind(current.id).bind(state.label()).bind(state == State::Enabled).execute(&mut **tx).await?;
    } else {
        query(&format!(
            "INSERT INTO public.{}({}, function_name, capability_kind, state, enabled) VALUES ($1, $2, 'tool', $3, $4)",
            level.table(), level.owner(),
        )).bind(owner).bind(target).bind(state.label()).bind(state == State::Enabled).execute(&mut **tx).await?;
    }
    Ok(())
}

fn strictest(policies: &BTreeMap<&str, State>) -> State {
    policies.values().copied().max_by_key(|state| priority(*state)).expect("Task merge has declared defaults")
}

async fn merge_task_family(
    tx: &mut Tx<'_>, service: i32, family: &TaskFamily, include_destination_only: bool,
) -> Result<(), Error> {
    let retired = family.defaults.iter().map(|(name, _)| *name)
        .filter(|name| *name != family.target).collect::<BTreeSet<_>>();
    let names = retired.iter().copied().chain([family.target]).collect::<Vec<_>>();
    let global = policy_rows(tx, service, Level::Service, &names).await?;
    let local = policy_rows(tx, service, Level::Connection, &names).await?;
    let mut locals = BTreeMap::<i32, Vec<&Policy>>::new();
    for row in &local {
        locals.entry(row.owner).or_default().push(row);
    }
    let has_retired_global = global.iter().any(|row| retired.contains(row.name.as_str()));
    let global_target = global.iter().find(|row| row.name == family.target);
    let mut old_globals: BTreeMap<&str, State> = family.defaults.iter().copied().collect();
    old_globals.extend(global.iter().map(|row| (row.name.as_str(), row.state)));
    if has_retired_global || (include_destination_only && global_target.is_some()) {
        store_policy(tx, Level::Service, service, family.target, global_target, strictest(&old_globals)).await?;
        for row in &global {
            if retired.contains(row.name.as_str()) {
                delete_policy(tx, Level::Service, row.id).await?;
            }
        }
    }
    for (owner, rows) in locals {
        if !include_destination_only && !has_retired_global && !rows.iter().any(|row| retired.contains(row.name.as_str())) {
            continue;
        }
        // Local overrides inherit the original, not already merged, global states.
        let mut old_effective = old_globals.clone();
        old_effective.extend(rows.iter().map(|row| (row.name.as_str(), row.state)));
        let current = rows.iter().find(|row| row.name == family.target).copied();
        store_policy(tx, Level::Connection, owner, family.target, current, strictest(&old_effective)).await?;
        for row in rows {
            if retired.contains(row.name.as_str()) {
                delete_policy(tx, Level::Connection, row.id).await?;
            }
        }
    }
    Ok(())
}
