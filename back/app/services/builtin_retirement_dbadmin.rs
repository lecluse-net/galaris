//! Transfer legacy Administration/Voice access and the former Galaris scope.

use std::collections::{BTreeMap, BTreeSet};

use galaris_database::{Connection, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::{native_action::sql_diagnostic, native_data::Catalogue};

use crate::function_policy::State;
use crate::retirement_guard::{ReferenceGuards, policies, require_plain};
use crate::tool_rename_dbadmin::{BuiltinRetirementNames, builtin_retirement_names, conversation_merge_names};

const KEY: &str = "app.services.merge_builtin_services";
type Tx<'a> = Transaction<'a, Postgres>;

pub(super) fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_reconciler(
        "app.services.builtin_retirement", KEY, &["app.services.mandatory.connections"], true,
        async |ctx| {
            let db = ctx.database;
            let mut connection = db.connect_for_write("galaris-dbadmin").await?;
            let mut tx = connection.begin().await
                .map_err(|error| sql_diagnostic(db, "begin historical built-in Service transfers", &error))?;
            match reconcile(&mut tx, db).await {
                Ok(()) => tx.commit().await.map_err(|error| sql_diagnostic(db, "commit historical built-in Service transfers", &error)),
                Err(error) => match tx.rollback().await {
                    Ok(()) => Err(error),
                    Err(rollback) => Err(format!("{error}\n{}", sql_diagnostic(db, "rollback historical built-in Service transfers", &rollback))),
                },
            }
        },
    )
}

#[derive(Clone, Copy)]
struct Account {
    id: i32,
    agent: i32,
    active: bool,
    live: bool,
}

type Destinations = BTreeMap<(i32, i32), Account>;
type Rules = BTreeMap<(i32, String), State>;

async fn reconcile(tx: &mut Tx<'_>, db: &Settings) -> Result<(), String> {
    let catalogue = builtin_retirement_names()?;
    let params = conversation_merge_names()?;
    let services: BTreeMap<String, i32> = query("SELECT id, code FROM public.services
        WHERE code IN ('galaris', 'service', 'conversation', 'chat', 'platform_admin', 'voice') ORDER BY id FOR UPDATE")
        .fetch_all(&mut **tx).await.and_then(|rows| rows.iter()
            .map(|r| Ok((r.try_get("code")?, r.try_get("id")?))).collect())
        .map_err(|error| sql_diagnostic(db, "lock historical built-in Services by identity", &error))?;
    if catalogue.sources.iter().any(|source| services.contains_key(&source.code)) {
        let guards = ReferenceGuards::load(tx, db).await?;
        let &galaris = services.get("galaris").ok_or("Cannot retire historical built-in Services without Galaris")?;
        for source in &catalogue.sources {
            let Some(&id) = services.get(&source.code) else { continue; };
            let mut routes = BTreeMap::new();
            for (code, names) in &source.routes {
                let target = services.get(code).or_else(|| if code == "conversation" { services.get("chat") } else { None })
                    .ok_or("Cannot retire a historical built-in Service without its compiled destination")?;
                routes.extend(names.iter().map(|name| (name.as_str(), *target)));
            }
            Retirement { id, code: &source.code, galaris, routes, catalogue,
                auto_answer_param: &params.voice_auto_answer_param }
                .transfer(tx, db, &guards).await?;
        }
    }
    if let (Some(&origin), Some(&destination)) = (services.get("galaris"), services.get("service")) {
        move_management_scope(tx, db, origin, destination, &catalogue.management_scope_param).await?;
    }
    Ok(())
}

fn read_account(row: &galaris_database::PgRow) -> Result<Account, galaris_database::Error> {
    Ok(Account { id: row.try_get("id")?, agent: row.try_get("agent_id")?, active: row.try_get("active")?,
        live: row.try_get("live")? })
}

async fn create_account(tx: &mut Tx<'_>, db: &Settings, service: i32, origin: Account, active: bool) -> Result<Account, String> {
    let id = query_scalar("INSERT INTO public.connections (service_id, agent_id, active, singleton_key)
        VALUES ($1, $2, $3, 0) RETURNING id")
        .bind(service).bind(origin.agent).bind(active).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "create a historical scope or policy destination connection", &error))?;
    Ok(Account { id, active, ..origin })
}

struct Parameter { id: i32, value: Option<String> }

async fn parameter(tx: &mut Tx<'_>, db: &Settings, connection: i32, name: &str) -> Result<Option<Parameter>, String> {
    query("SELECT id, param_value FROM public.connection_params
        WHERE connection_id = $1 AND param_name = $2 FOR UPDATE")
        .bind(connection).bind(name).fetch_optional(&mut **tx).await
        .and_then(|row| row.map(|r| Ok(Parameter { id: r.try_get("id")?, value: r.try_get("param_value")? })).transpose())
        .map_err(|error| sql_diagnostic(db, "read historical destination connection parameter", &error))
}

async fn insert_parameter(tx: &mut Tx<'_>, db: &Settings, connection: i32, name: &str, value: Option<&str>) -> Result<(), String> {
    query("INSERT INTO public.connection_params(connection_id, param_name, param_value) VALUES ($1, $2, $3)")
        .bind(connection).bind(name).bind(value).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "preserve historical connection parameter", &error))?;
    Ok(())
}

async fn move_management_scope(tx: &mut Tx<'_>, db: &Settings, source: i32, target: i32, name: &str) -> Result<(), String> {
    let rows = query("SELECT p.id AS param_id, p.param_value, c.id, c.agent_id, c.active, a.deleted_at IS NULL AS live
        FROM public.connection_params p JOIN public.connections c ON c.id = p.connection_id
        JOIN public.agents a ON a.id = c.agent_id
        WHERE c.service_id = $1 AND p.param_name = $2 ORDER BY p.id FOR UPDATE OF p, c FOR SHARE OF a")
        .bind(source).bind(name).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "lock former Galaris management scope", &error))?;
    for row in rows {
        let decode = |e| sql_diagnostic(db, "read former Galaris management scope", &e);
        let origin = read_account(&row).map_err(decode)?;
        let id: i32 = row.try_get("param_id").map_err(decode)?;
        let value: Option<&str> = row.try_get("param_value").map_err(decode)?;
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            let current = query("SELECT c.id, c.agent_id, c.active, a.deleted_at IS NULL AS live
                FROM public.connections c JOIN public.agents a ON a.id = c.agent_id
                WHERE c.service_id = $1 AND c.agent_id = $2 AND singleton_key = 0 FOR UPDATE OF c")
                .bind(target).bind(origin.agent).fetch_optional(&mut **tx).await
                .and_then(|row| row.as_ref().map(read_account).transpose())
                .map_err(|error| sql_diagnostic(db, "lock the destination Services management connection", &error))?;
            let account = if let Some(current) = current { current } else {
                create_account(tx, db, target, origin, origin.live && origin.active).await?
            };
            let scope = parameter(tx, db, account.id, name).await?;
            if scope.as_ref().and_then(|param| param.value.as_deref()).is_some_and(|old| !old.is_empty() && old != value) {
                return Err(format!("Conflicting Galaris and Services management scopes for agent {}", origin.agent));
            }
            if origin.live && value != "usage" && origin.active != account.active {
                return Err(format!("Conflicting Galaris and Services activation for the management scope of agent {}", origin.agent));
            }
            if let Some(scope) = scope {
                query("UPDATE public.connection_params SET param_value = $2 WHERE id = $1 AND param_value IS DISTINCT FROM $2")
                    .bind(scope.id).bind(value).execute(&mut **tx).await
                    .map_err(|error| sql_diagnostic(db, "update the retained Services management scope", &error))?;
            } else {
                query("UPDATE public.connection_params SET connection_id = $2 WHERE id = $1")
                    .bind(id).bind(account.id).execute(&mut **tx).await
                    .map_err(|error| sql_diagnostic(db, "move the original Galaris scope row to Services", &error))?;
                continue;
            }
        }
        query("DELETE FROM public.connection_params WHERE id = $1").bind(id).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "remove the replaced or empty Galaris scope", &error))?;
    }
    Ok(())
}

struct Retirement<'a> {
    id: i32,
    code: &'a str,
    galaris: i32,
    routes: BTreeMap<&'a str, i32>,
    catalogue: &'a BuiltinRetirementNames,
    auto_answer_param: &'a str,
}

impl Retirement<'_> {
    async fn transfer(&self, tx: &mut Tx<'_>, db: &Settings, guards: &ReferenceGuards) -> Result<(), String> {
        require_plain(tx, db, self.id, self.code).await?;
        let target_ids = self.routes.values().copied().collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>();
        let rows = query("SELECT c.id, c.service_id, c.agent_id, c.active, a.deleted_at IS NULL AS live
            FROM public.connections c JOIN public.agents a ON a.id = c.agent_id
            WHERE c.service_id = $1 OR (c.service_id = ANY($2::int[]) AND c.singleton_key = 0)
            ORDER BY c.id FOR UPDATE OF c FOR SHARE OF a")
            .bind(self.id).bind(&target_ids).fetch_all(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "lock historical built-in and destination connections", &error))?;
        let mut origins = BTreeMap::new();
        let mut destinations = Destinations::new();
        for row in rows {
            let decode = |e| sql_diagnostic(db, "read locked historical built-in connections", &e);
            let service: i32 = row.try_get("service_id").map_err(decode)?;
            let account = read_account(&row).map_err(decode)?;
            if service == self.id { origins.insert(account.id, account); }
            else { destinations.insert((service, account.agent), account); }
        }
        let source_ids = origins.keys().copied().collect::<Vec<_>>();
        if origins.values().map(|account| account.agent).collect::<BTreeSet<_>>().len() != origins.len() {
            return Err(format!("Cannot merge {}: more than one historical account applies to an agent", self.code));
        }
        guards.require_no_dependents(tx, db, self.code, self.id, &source_ids).await?;
        for service in &target_ids {
            for origin in origins.values() {
                if let std::collections::btree_map::Entry::Vacant(slot) = destinations.entry((*service, origin.agent)) {
                    slot.insert(create_account(tx, db, *service, *origin, origin.live).await?);
                }
            }
        }

        let local_ids = source_ids.iter().copied().chain(destinations.values().map(|account| account.id)).collect::<Vec<_>>();
        let global_ids = std::iter::once(self.id).chain(target_ids.iter().copied()).collect::<Vec<_>>();
        let (old_global, target_global) = self.rules(tx, db, &global_ids, true, |id| id == self.id).await?;
        let (old_local, target_local) = self.rules(tx, db, &local_ids, false, |id| origins.contains_key(&id)).await?;
        for ((_, name), &old) in &old_global {
            let target = self.routes[name.as_str()];
            if old == State::Disabled {
                match target_global.get(&(target, name.clone())) {
                    None => {
                        query("INSERT INTO public.service_function_state (service_id, function_name, enabled, state, capability_kind)
                            VALUES ($1, $2, false, 'disabled', 'tool')")
                            .bind(target).bind(name).execute(&mut **tx).await
                            .map_err(|error| sql_diagnostic(db, "preserve a historical global denial", &error))?;
                    },
                    Some(State::Disabled) => {},
                    _ => return Err(format!("Cannot merge {}: conflicting global policies for {name}", self.code)),
                }
            } else if !origins.values().any(|account| account.active) {
                return Err(format!("Cannot merge {}: an enabled global policy has no active connection", self.code));
            }
        }

        self.transfer_parameters(tx, db, &source_ids, &origins, &destinations).await?;
        let mut projected = Vec::new();
        for origin in origins.values() {
            for (&name, &service) in &self.routes {
                let key = name.to_owned();
                let explicit = old_local.get(&(origin.id, key.clone())).copied();
                if !origin.active && explicit.is_some_and(|state| state != State::Disabled) {
                    return Err(format!("Cannot merge {}: an inactive connection retains an enabled function policy", self.code));
                }
                let target = destinations[&(service, origin.agent)];
                let existing = target_local.get(&(target.id, key.clone())).copied();
                let global = target_global.get(&(service, key.clone())).copied();
                let inherited = old_global.get(&(self.id, key)).copied();
                let software = &self.catalogue.tools[name];
                let state = if !origin.active && explicit.is_none() {
                    if !software.available || existing.is_some() || global.is_some() { continue; }
                    State::Disabled
                } else { explicit.or(inherited).unwrap_or(software.approval) };
                if let Some(old) = existing {
                    if old != state { return Err(format!("Cannot merge {}: conflicting policies for {name}", self.code)); }
                    continue;
                }
                if global.is_some_and(|old| Some(old) != inherited && old != state) {
                    return Err(format!("Cannot merge {}: conflicting global policies for {name}", self.code));
                }
                projected.push((target.id, name, state));
            }
        }
        if !projected.is_empty() {
            let owners = projected.iter().map(|(id, _, _)| *id).collect::<Vec<_>>();
            let names = projected.iter().map(|(_, name, _)| *name).collect::<Vec<_>>();
            let states = projected.iter().map(|(_, _, state)| state.label()).collect::<Vec<_>>();
            query("INSERT INTO public.connection_function_state (connection_id, function_name, enabled, state, capability_kind)
                SELECT account, tool, state = 'enabled', state, 'tool'
                FROM unnest($1::int[], $2::text[], $3::text[]) AS projected(account, tool, state)")
                .bind(&owners).bind(&names).bind(&states).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(db, "preserve historical effective local tool policies", &error))?;
        }

        self.rebind_history(tx, db, &source_ids, &destinations).await?;
        query("DELETE FROM public.connections WHERE id = ANY($1::int[])")
            .bind(&source_ids).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "retire transferred built-in connections", &error))?;
        query("DELETE FROM public.services WHERE id = $1").bind(self.id).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "retire transferred built-in Service", &error))?;
        Ok(())
    }

    async fn rules(&self, tx: &mut Tx<'_>, db: &Settings, ids: &[i32], global: bool,
        is_origin: impl Fn(i32) -> bool,
    ) -> Result<(Rules, Rules), String> {
        let mut origin = Rules::new();
        let mut target = Rules::new();
        for ((owner, name, kind), rule) in policies(tx, db, ids, !global).await? {
            if kind != "tool" || !self.routes.contains_key(name.as_str()) {
                if is_origin(owner) {
                    let scope = if global { "global" } else { "connection" };
                    return Err(format!("Cannot merge {}: an unknown {scope} function policy would be lost", self.code));
                }
                continue;
            }
            (if is_origin(owner) { &mut origin } else { &mut target }).insert((owner, name), rule.state);
        }
        Ok((origin, target))
    }

    async fn transfer_parameters(&self, tx: &mut Tx<'_>, db: &Settings, source_ids: &[i32],
        origins: &BTreeMap<i32, Account>, destinations: &Destinations,
    ) -> Result<(), String> {
        let management = &self.catalogue.management_scope_param;
        let rows = query("SELECT connection_id, param_name, CASE WHEN param_name = $2 THEN param_value END AS value
            FROM public.connection_params WHERE connection_id = ANY($1::int[]) ORDER BY id FOR UPDATE")
            .bind(source_ids).bind(management).fetch_all(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "lock historical built-in connection parameters", &error))?;
        for row in rows {
            let decode = |e| sql_diagnostic(db, "read historical built-in connection parameter", &e);
            let name: &str = row.try_get("param_name").map_err(decode)?;
            if self.code != "platform_admin" || name != management {
                return Err(format!("Cannot merge {}: a connection parameter requires an explicit destination", self.code));
            }
            let origin = origins[&row.try_get::<i32, _>("connection_id").map_err(decode)?];
            let value: Option<&str> = row.try_get("value").map_err(decode)?;
            if !origin.active && !matches!(value, None | Some("usage")) {
                return Err("Cannot merge Administration: an inactive connection retains a delegated scope".into());
            }
            let target = destinations.get(&(self.galaris, origin.agent))
                .ok_or("Cannot merge Administration: a configured connection has no Galaris destination")?;
            if let Some(current) = parameter(tx, db, target.id, name).await? {
                let scope = |value: Option<&str>| value.filter(|value| !value.is_empty()).unwrap_or("usage").to_owned();
                if scope(current.value.as_deref()) != scope(value) {
                    return Err("Cannot merge Administration: the source and destination management scopes differ".into());
                }
            } else { insert_parameter(tx, db, target.id, name, value).await?; }
        }
        if self.code == "voice" {
            let &service = self.routes.values().next().ok_or("Cannot merge Voice without its compiled destination")?;
            for origin in origins.values().filter(|origin| origin.active) {
                let target = destinations.get(&(service, origin.agent))
                    .ok_or("Cannot merge Voice: an active connection has no destination")?;
                match parameter(tx, db, target.id, self.auto_answer_param).await? {
                    None => insert_parameter(tx, db, target.id, self.auto_answer_param, Some("true")).await?,
                    Some(param) if param.value.as_deref() == Some("true") => {},
                    _ => return Err("Cannot merge Voice: conflicting auto-answer settings".into()),
                }
            }
        }
        Ok(())
    }

    async fn rebind_history(&self, tx: &mut Tx<'_>, db: &Settings, source_ids: &[i32], destinations: &Destinations) -> Result<(), String> {
        // Unlike the policy transfers, the historical built-in retirement selected
        // every kind and never created a destination solely for authorization history.
        let history = query("WITH selected AS MATERIALIZED (
                SELECT id, agent_id, capability_name, status, expires_at FROM public.service_action_authorizations
                WHERE service_id = $1 OR connection_id = ANY($2::int[]) ORDER BY id FOR UPDATE
            ) SELECT id::text AS identity, agent_id, capability_name, status = 'executing' OR
                (status IN ('pending', 'approved') AND (expires_at IS NULL OR expires_at > clock_timestamp())) AS open
            FROM selected ORDER BY id")
            .bind(self.id).bind(source_ids).fetch_all(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "lock historical built-in action authorizations", &error))?;
        for row in history {
            let decode = |e| sql_diagnostic(db, "read historical built-in action authorization links", &e);
            if row.try_get::<bool, _>("open").map_err(decode)? {
                return Err(format!("Cannot merge {}: an action authorization is still in progress", self.code));
            }
            let name: &str = row.try_get("capability_name").map_err(decode)?;
            let Some(&service) = self.routes.get(name) else {
                // Do not let ON DELETE SET NULL detach unmapped audit history.
                return Err(format!("Cannot merge {}: an unknown action authorization needs an explicit destination", self.code));
            };
            let agent = row.try_get::<i32, _>("agent_id").map_err(decode)?;
            let account = destinations.get(&(service, agent)).map(|target| target.id);
            query("UPDATE public.service_action_authorizations SET service_id = $2, connection_id = $3 WHERE id = $1::text::uuid")
                .bind(row.try_get::<&str, _>("identity").map_err(decode)?).bind(service).bind(account).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(db, "rebind historical built-in evidence without changing the decision", &error))?;
        }
        Ok(())
    }
}
