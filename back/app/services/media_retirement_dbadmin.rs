//! Preserve effective authority while retiring Audio, Image and Search Services.

use std::collections::{BTreeMap, BTreeSet};

use galaris_database::{Connection, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::{native_action::sql_diagnostic, native_data::Catalogue};
use serde::Deserialize;

use crate::function_policy::State;
use crate::policy_transfer_dbadmin::rebind_action_history;
use crate::retirement_guard::{Policies, ReferenceGuards, policies, require_plain};

const KEY: &str = "app.services.merge_media_and_search";
// Match the historical transaction order. Failure in Search must also roll
// back any Media projection already made within this reconciler.
const DESTINATIONS: [&str; 2] = ["multimedia", "browser"];
type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Deserialize)]
struct Family {
    sources: BTreeMap<String, Vec<String>>,
    current: BTreeMap<String, State>,
    older: BTreeMap<String, State>,
}

fn families() -> Result<BTreeMap<String, Family>, String> {
    let catalogue: BTreeMap<String, Family> = serde_json::from_str(include_str!("media_retirement_catalog.json"))
        .map_err(|error| format!("invalid compiled Service retirement catalogue: {error}"))?;
    if catalogue.len() != DESTINATIONS.len() || !DESTINATIONS.iter().all(|code| catalogue.contains_key(*code)) {
        return Err("invalid compiled Service retirement destinations".into());
    }
    for (destination, family) in &catalogue {
        let mut names = BTreeSet::new();
        if family.sources.is_empty() || family.sources.iter().any(|(source, names_in_source)| {
            source == destination || names_in_source.is_empty()
                || !names_in_source.iter().all(|name| names.insert(name) && family.current.contains_key(name))
        }) || family.older.keys().any(|name| !names.contains(name)) {
            return Err("invalid or ambiguous compiled Service retirement routes".into());
        }
    }
    Ok(catalogue)
}

#[derive(Clone, Copy)]
struct Account {
    id: i32,
    active: bool,
    live: bool,
}

struct OldService<'a> {
    id: i32,
    code: &'a str,
    names: &'a [String],
}

struct Plan<'a> {
    catalogue: &'a Family,
    local: Policies,
    globals: Policies,
    destination_globals: BTreeMap<&'a str, State>,
    add: Vec<(i32, &'a str, State)>,
}

impl<'a> Plan<'a> {
    fn preserve(&mut self, account: i32, name: &'a str, state: State, explicit: bool) -> Result<(), String> {
        if let Some(existing) = self.local.get(&(account, name.into(), "tool".into())) {
            if existing.state != state {
                return Err(format!("Conflicting local policies for {name} on the destination connection"));
            }
        } else if explicit || state != self.destination_globals.get(name).copied().unwrap_or(self.catalogue.current[name]) {
            self.add.push((account, name, state));
        }
        Ok(())
    }

    fn previous(&self, source: &OldService<'_>, name: &str, account: Option<Account>, active: bool)
        -> Result<(State, bool), String>
    {
        let rule = account.and_then(|account| self.local.get(&(account.id, name.into(), "tool".into())));
        let inherited = self.globals.get(&(source.id, name.into(), "tool".into())).map(|rule| rule.state)
            .unwrap_or_else(|| self.catalogue.older.get(name).copied().unwrap_or(self.catalogue.current[name]));
        let state = if account.is_some_and(|account| account.active) {
            rule.map(|rule| rule.state).unwrap_or(inherited)
        } else if let Some(rule) = rule && rule.state != State::Disabled {
            if active {
                return Err(format!("Cannot merge {}: activating an inactive function rule for {name}", source.code));
            }
            rule.state
        } else {
            State::Disabled
        };
        Ok((state, rule.is_some()))
    }
}

async fn merge_family(
    tx: &mut Tx<'_>, db: &Settings, guards: &ReferenceGuards, destination: i32,
    sources: &[OldService<'_>], family: &Family,
) -> Result<(), String> {
    let service_ids: Vec<_> = std::iter::once(destination).chain(sources.iter().map(|row| row.id)).collect();
    let rows = query("
        SELECT c.id, c.service_id, c.agent_id, c.active, c.singleton_key, a.deleted_at IS NULL AS live
        FROM public.connections c JOIN public.agents a ON a.id = c.agent_id
        WHERE c.service_id = ANY($1::integer[]) ORDER BY c.id FOR UPDATE OF c FOR SHARE OF a")
        .bind(&service_ids).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "lock accounts before Service retirement", &error))?;
    let decode = |e| sql_diagnostic(db, "decode locked Service retirement accounts", &e);
    let mut connections = BTreeMap::new();
    let mut accounts = BTreeMap::new();
    let mut connection_ids = Vec::new();
    for row in rows {
        let agent: i32 = row.try_get("agent_id").map_err(decode)?;
        let service: i32 = row.try_get("service_id").map_err(decode)?;
        let account = Account { id: row.try_get("id").map_err(decode)?, active: row.try_get("active").map_err(decode)?,
            live: row.try_get("live").map_err(decode)? };
        if row.try_get::<Option<i32>, _>("singleton_key").map_err(decode)? != Some(0)
            || connections.insert((service, agent), account).is_some()
        {
            return Err("Cannot retire a Service: more than one connection slot may apply to an agent".into());
        }
        accounts.insert(agent, account.live);
        connection_ids.push(account.id);
    }
    let local = policies(tx, db, &connection_ids, true).await?;
    let globals = policies(tx, db, &service_ids, false).await?;
    let mut plan = Plan {
        catalogue: family, local, globals, destination_globals: BTreeMap::new(), add: Vec::new(),
    };
    // Key by the compiled name rather than accepting an unrecognized tool as a default.
    for name in family.current.keys() {
        if let Some(rule) = plan.globals.get(&(destination, name.to_owned(), "tool".into())) {
            plan.destination_globals.insert(name.as_str(), rule.state);
        }
    }
    let moved: BTreeSet<_> = sources.iter().flat_map(|source| source.names.iter().map(String::as_str)).collect();
    let mut all_origins = BTreeMap::new();
    for source in sources {
        require_plain(tx, db, source.id, source.code).await?;
        let origin_ids = connections.iter().filter(|((service, _), _)| *service == source.id)
            .map(|(_, account)| account.id).collect::<Vec<_>>();
        guards.require_no_dependents(tx, db, source.code, source.id, &origin_ids).await?;
        let configured: bool = query_scalar("
            SELECT EXISTS(SELECT 1 FROM public.connection_params WHERE connection_id = ANY($1::integer[]))")
            .bind(&origin_ids).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "check parameters of retired Service accounts", &error))?;
        if configured {
            return Err(format!("Cannot merge {}: a connection parameter requires an explicit destination", source.code));
        }
        let origin_set = origin_ids.iter().copied().collect::<BTreeSet<_>>();
        if plan.local.keys().any(|(account, name, kind)| origin_set.contains(account)
            && (kind != "tool" || !source.names.contains(name))) {
            return Err(format!("Cannot merge {}: an unknown local policy would be lost", source.code));
        }
        for ((service, name, kind), policy) in &plan.globals {
            if *service != source.id { continue; }
            let Some(name) = source.names.iter().find(|candidate| *candidate == name).filter(|_| kind == "tool") else {
                return Err(format!("Cannot merge {}: an unknown global policy would be lost", source.code));
            };
            if let Some(existing) = plan.destination_globals.get(name.as_str()) && *existing != policy.state {
                return Err(format!("Cannot merge {}: conflicting global policy for {name}", source.code));
            }
            // Audio was opt-in. Non-denial software defaults must not become global for new agents.
            if source.code == "audio" && policy.state != State::Disabled { continue; }
            if !plan.destination_globals.contains_key(name.as_str()) {
                query("UPDATE public.service_function_state SET service_id = $2 WHERE id = $1")
                    .bind(policy.id).bind(destination).execute(&mut **tx).await
                    .map_err(|error| sql_diagnostic(db, "preserve an inherited Service function policy", &error))?;
                plan.destination_globals.insert(name, policy.state);
            }
        }
        all_origins.insert(source.id, origin_ids);
    }

    for (agent, live) in accounts {
        let current = connections.get(&(destination, agent)).copied();
        let activate = live && current.is_none_or(|target| !target.active)
            && sources.iter().any(|source| connections.get(&(source.id, agent)).is_some_and(|account| account.active));
        let diagnostic = |stage, error| sql_diagnostic(db, stage, &error);
        let (target, active) = if let Some(account) = current {
            if activate {
                query("UPDATE public.connections SET active = true WHERE id = $1")
                    .bind(account.id).execute(&mut **tx).await
                    .map_err(|error| diagnostic("activate the destination Service account", error))?;
            }
            (account.id, account.active || activate)
        } else {
            let target: i32 = query_scalar("
                INSERT INTO public.connections(service_id, agent_id, active, singleton_key) VALUES($1,$2,$3,0) RETURNING id")
                .bind(destination).bind(agent).bind(activate).fetch_one(&mut **tx).await
                .map_err(|error| diagnostic("create the destination Service account", error))?;
            (target, activate)
        };
        if activate {
            for name in family.current.keys().filter(|name| !moved.contains(name.as_str())) {
                plan.preserve(target, name, State::Disabled, false)?;
            }
        }
        for source in sources {
            let origin = connections.get(&(source.id, agent)).copied();
            if origin.is_none() && !live { continue; }
            for name in source.names {
                let (state, explicit) = plan.previous(source, name, origin, active)?;
                plan.preserve(target, name, state, explicit)?;
            }
        }
    }
    if !plan.add.is_empty() {
        let ids = plan.add.iter().map(|(id, _, _)| *id).collect::<Vec<_>>();
        let names = plan.add.iter().map(|(_, name, _)| *name).collect::<Vec<_>>();
        let states = plan.add.iter().map(|(_, _, state)| state.label()).collect::<Vec<_>>();
        query("
            INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state,capability_kind)
            SELECT account,tool,state='enabled',state,'tool'
            FROM unnest($1::integer[],$2::text[],$3::text[]) AS settings(account,tool,state)")
            .bind(ids).bind(names).bind(states).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "preserve independent access on destination Services", &error))?;
    }
    for source in sources {
        let origin_ids = &all_origins[&source.id];
        let targets = source.names.iter().map(|name| (name.as_str(), destination)).collect();
        rebind_action_history(tx, db, source.id, origin_ids, &targets).await?;
        let unknown: bool = query_scalar("
            SELECT EXISTS(SELECT 1 FROM public.service_action_authorizations
                WHERE service_id = $1 OR connection_id = ANY($2::integer[]))")
            .bind(source.id).bind(origin_ids).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "check whether authorization history lacks a destination", &error))?;
        if unknown {
            return Err(format!("Cannot merge {}: an unrecognized action authorization has no destination", source.code));
        }
        query("DELETE FROM public.connections WHERE id = ANY($1::integer[])")
            .bind(origin_ids).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "retire the migrated Service accounts", &error))?;
        query("DELETE FROM public.services WHERE id = $1").bind(source.id).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "retire the migrated Service", &error))?;
    }
    Ok(())
}

async fn merge(tx: &mut Tx<'_>, db: &Settings) -> Result<(), String> {
    let catalogue = families()?;
    let codes = catalogue.keys().chain(catalogue.values().flat_map(|family| family.sources.keys()))
        .map(String::as_str).collect::<Vec<_>>();
    let rows = query("SELECT id,code FROM public.services WHERE code = ANY($1::text[]) ORDER BY id FOR UPDATE")
        .bind(codes).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "lock media and search Services for retirement", &error))?;
    let ids: BTreeMap<String, i32> = rows.iter().map(|row| Ok((row.try_get("code")?, row.try_get("id")?)))
        .collect::<Result<_, _>>()
        .map_err(|error| sql_diagnostic(db, "decode Service identities for retirement", &error))?;
    if !catalogue.values().any(|family| family.sources.keys().any(|code| ids.contains_key(code))) {
        return Ok(());
    }
    let guards = ReferenceGuards::load(tx, db).await?;
    for code in DESTINATIONS {
        let family = &catalogue[code];
        let sources = family.sources.iter().filter_map(|(code, names)| ids.get(code)
            .map(|id| OldService { id: *id, code, names })).collect::<Vec<_>>();
        if sources.is_empty() { continue; }
        let destination = ids.get(code).ok_or_else(|| format!("Cannot merge retired Services: {code} is missing"))?;
        merge_family(tx, db, &guards, *destination, &sources, family).await?;
    }
    Ok(())
}

pub(super) fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_reconciler("app.services.media_retirement", KEY, &["app.services.mandatory.connections"], true, async |ctx| {
        let db = ctx.database;
        let mut connection = db.connect_for_write("galaris-dbadmin").await?;
        let mut tx = connection.begin().await.map_err(|error| sql_diagnostic(db, "begin media and search Service retirement", &error))?;
        match merge(&mut tx, db).await {
            Ok(()) => tx.commit().await.map_err(|error| sql_diagnostic(db, "commit media and search Service retirement", &error)),
            Err(error) => match tx.rollback().await {
                Ok(()) => Err(error),
                Err(rollback) => Err(format!("{error}\n{}", sql_diagnostic(db, "rollback media and search Service retirement", &rollback))),
            },
        }
    })
}
