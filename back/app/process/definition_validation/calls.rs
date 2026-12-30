//! Reuse the picker permissions and the same output check as the impact
//! review. Each target is resolved once per request, never across revisions.
use super::*;
use crate::app::process::{
    definition_archive::impact, definition_detail, definition_store::Current,
    lab_simulation::call_code, run_access::Grants,
};
use sqlx::PgConnection;
use std::collections::{HashMap, HashSet};

fn nodes(graph: &Value) -> Vec<(Vec<&Value>, &Value)> {
    let mut result = Vec::new();
    let mut scopes = vec![(graph, vec![])];
    while let Some((scope, path)) = scopes.pop() {
        for node in scope["nodes"].as_array().into_iter().flatten() {
            if node["kind"] == "call" {
                result.push((path.clone(), node));
            }
            if node["body"].is_object() {
                let mut nested = path.clone();
                nested.push(&node["id"]);
                scopes.push((&node["body"], nested));
            }
        }
    }
    result
}

pub(in crate::app::process) fn has_calls(graph: &Value) -> bool {
    !nodes(graph).is_empty()
}

enum Step {
    Visit {
        caller: String,
        target: String,
        outputs: Value,
    },
    Leave(String),
}

fn visit(caller: &str, node: &Value) -> Step {
    Step::Visit {
        caller: caller.to_owned(),
        target: call_code(node).unwrap_or_default().to_owned(),
        outputs: node["outputs"].clone(),
    }
}

pub(super) async fn check(
    db: &mut PgConnection,
    actor: &Actor,
    code: &str,
    graph: &Value,
    saving: bool,
) -> Result<Option<Value>, ApiError> {
    if !has_calls(graph) {
        return Ok(None);
    }
    let scope = Grants::read(db, actor).await?.management();
    check_for(db, Caller::Human(actor, scope), code, graph, saving).await
}

enum Caller<'a> {
    Human(&'a Actor, (bool, bool)),
    Agent(i32, Option<&'a [i32]>),
}

pub(in crate::app::process) async fn check_agent(
    db: &mut PgConnection,
    agent: i32,
    administrative: Option<&[i32]>,
    code: &str,
    graph: &Value,
) -> Result<Option<Value>, ApiError> {
    check_for(db, Caller::Agent(agent, administrative), code, graph, true).await
}

impl Caller<'_> {
    async fn target(
        &self,
        db: &mut PgConnection,
        target: &str,
        saving: bool,
    ) -> Result<Option<String>, ApiError> {
        match self {
            Self::Human(actor, scope) => {
                Current::call_target(db, target, actor, *scope, saving).await
            }
            Self::Agent(agent, scope) => {
                use crate::app::process::run_access::{
                    LOCKED_NATIVE_ACL, PRINCIPALS, SHARE_CONFIG,
                };
                let query=format!("{PRINCIPALS} SELECT d.bpmn_xml FROM public.process_definitions d {SHARE_CONFIG}
                    WHERE d.code=$1 AND d.bpmn_xml IS NOT NULL AND d.deleted_at IS NULL AND NOT d.archived
                    AND ($6::integer[] IS NULL OR d.agent_id=ANY($6) OR {LOCKED_NATIVE_ACL}) FOR SHARE OF d");
                Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(query.as_str()))
                    .bind(target)
                    .bind(None::<i32>)
                    .bind(false)
                    .bind(agent)
                    .bind(false)
                    .bind(*scope)
                    .fetch_optional(db)
                    .await?)
            }
        }
    }
}

async fn check_for(
    db: &mut PgConnection,
    reader: Caller<'_>,
    code: &str,
    graph: &Value,
    saving: bool,
) -> Result<Option<Value>, ApiError> {
    let entries = nodes(graph);
    let mut models = HashMap::<String, Value>::new();
    let mut active = HashSet::from([code.to_owned()]);
    for (path, node) in entries {
        let diagnostic = |reason: &str| {
            let title = node["title"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| node["id"].as_str())
                .unwrap_or_default();
            Some(json!({
                "code": "invalid_call", "severity":"error", "node":node["id"],
                "body_path":path, "title":title, "message":format!("{title}: {reason}")
            }))
        };
        let mut stack = vec![visit(code, node)];
        while let Some(step) = stack.pop() {
            let (caller, target, outputs) = match step {
                Step::Leave(name) => {
                    active.remove(&name);
                    continue;
                }
                Step::Visit {
                    caller,
                    target,
                    outputs,
                } => (caller, target, outputs),
            };
            if active.contains(&target) {
                return Ok(diagnostic("Circular process call"));
            }
            if !models.contains_key(&target) {
                let Some(xml) = reader.target(db, &target,saving).await?
                else {
                    return Ok(diagnostic("Called process unavailable"));
                };
                let Some(child) =
                    tokio::task::spawn_blocking(move || definition_detail::compiled(&xml))
                        .await
                        .map_err(|_| ApiError::internal())?
                else {
                    return Ok(diagnostic("Called process unavailable"));
                };
                active.insert(target.clone());
                stack.push(Step::Leave(target.clone()));
                for (_, next) in nodes(&child["graph"]).into_iter().rev() {
                    stack.push(visit(&target, next));
                }
                models.insert(target.clone(), child);
            }
            let parent = if caller == code {
                graph
            } else {
                &models[&caller]["graph"]
            };
            if let Some(reason) = impact::incompatible(
                &models[&target],
                parent,
                outputs.as_array().map(Vec::as_slice).unwrap_or_default(),
            ) {
                return Ok(diagnostic(&reason));
            }
        }
    }
    Ok(None)
}
