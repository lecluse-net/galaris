//! Restore the participation of a Process from its frozen launch snapshot.

use std::collections::{BTreeMap, BTreeSet};

use galaris_database::{Row, query};
use galaris_dbadmin::{
    dataset_merge::{Counts, transactional}, native_action::sql_diagnostic,
    native_data::{Catalogue, ReconcileContext, ReconcileEvent},
};
use serde_json::{Map, Value};

const KEY: &str = "app.process.run_participants";

fn array<'a>(object: &'a Map<String, Value>, key: &str) -> Result<&'a [Value], String> {
    match object.get(key) {
        None => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        _ => Err(format!("invalid frozen Process {key}")),
    }
}

fn agent(value: Option<&Value>) -> Option<i64> {
    value.and_then(Value::as_i64).filter(|id| *id > 0)
}

fn participants(snapshot: &Value, launcher: i32) -> Result<Vec<i64>, String> {
    let snapshot = snapshot.as_object().ok_or("invalid Process launch snapshot")?;
    let mut ids = BTreeSet::from([i64::from(launcher)]);
    let Some(graph) = snapshot.get("definition").and_then(|value| value.get("graph")).and_then(Value::as_object) else {
        return Ok(ids.into_iter().collect());
    };
    let mut pending = vec![(graph, i64::from(launcher), BTreeMap::new())];
    while let Some((body, inherited, mut actors)) = pending.pop() {
        let default = agent(body.get("execution_agent_id")).unwrap_or(inherited);
        for actor in array(body, "actors")? {
            let id = actor.get("id").and_then(Value::as_str).ok_or("invalid frozen Process actor identity")?;
            actors.insert(id, actor);
        }
        for node in array(body, "nodes")? {
            let node = node.as_object().ok_or("invalid frozen Process node")?;
            let assignment = match node.get("config") {
                None => None,
                Some(Value::Object(config)) => match config.get("actor") {
                    Some(Value::Array(_) | Value::Object(_)) => return Err("invalid frozen Process actor assignment".into()),
                    assignment => assignment.and_then(Value::as_str),
                },
                _ => return Err("invalid frozen Process node configuration".into()),
            };
            let actor = assignment.and_then(|id| actors.get(id)).copied();
            let kind = match node.get("kind") {
                Some(Value::Array(_) | Value::Object(_)) => return Err("invalid frozen Process node kind".into()),
                kind => kind.and_then(Value::as_str),
            };
            if matches!(kind,
                Some("task" | "code" | "tool_call" | "rest" | "program" | "call" | "if"))
                && actor.and_then(|actor| actor.get("kind")).and_then(Value::as_str) != Some("human")
            {
                ids.insert(agent(actor.and_then(|actor| actor.get("agent_id"))).unwrap_or(default));
            }
            if let Some(nested) = node.get("body").and_then(Value::as_object) {
                pending.push((nested, default, actors.clone()));
            }
        }
    }
    Ok(ids.into_iter().collect())
}

async fn reconcile(context: ReconcileContext<'_>) -> Result<(), String> {
    let database = context.database;
    transactional(database, async |tx| {
        loop {
            let candidates = query(
                "SELECT id::text, launch_snapshot::text, launcher_agent_id
                 FROM public.process_runs AS run
                 WHERE engine_code = 'galaris' AND launch_snapshot->>'participant_agents' IS NULL
                 ORDER BY run.id LIMIT 200 FOR UPDATE",
            ).fetch_all(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "read missing Process participants", &error))?;
            if candidates.is_empty() {
                return Ok(Counts::default());
            }
            let mut ids = Vec::with_capacity(candidates.len());
            let mut assignments = Vec::with_capacity(candidates.len());
            let decode = |error| sql_diagnostic(database, "decode Process launch snapshot", &error);
            for candidate in candidates {
                let id: String = candidate.try_get("id").map_err(decode)?;
                let frozen: &str = candidate.try_get("launch_snapshot").map_err(decode)?;
                let launcher: i32 = candidate.try_get("launcher_agent_id").map_err(decode)?;
                let frozen = serde_json::from_str(frozen)
                    .map_err(|_| format!("invalid frozen JSON for Process run {id}"))?;
                let values = participants(&frozen, launcher)
                    .map_err(|reason| format!("Process run {id}: {reason}"))?;
                assignments.push(serde_json::to_string(&values)
                    .map_err(|_| "encode frozen Process participants")?);
                ids.push(id);
            }
            query(
                "UPDATE public.process_runs AS run
                 SET launch_snapshot = jsonb_set(run.launch_snapshot, '{participant_agents}', frozen.agents::jsonb),
                     updated_at = now()
                 FROM unnest($1::text[], $2::text[]) AS frozen(id, agents)
                 WHERE run.id = frozen.id::uuid",
            ).bind(&ids).bind(&assignments).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "save frozen Process participants", &error))?;
            (context.report)(ReconcileEvent::Progress)?;
        }
    }).await.map(|_| ())
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_reconciler("app.process.participants", KEY, &[], true, async |ctx| reconcile(ctx).await)
}
