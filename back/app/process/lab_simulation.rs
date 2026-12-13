//! Saved Process evaluations. Synthetic responses never enter launch or effect dispatch.
use super::{
    bpmn_linear_compiler::validation,
    run_access::{NATIVE_ACL, PRINCIPALS, SHARE_CONFIG},
};
use crate::core::{authorize, http::ApiError, user::Actor};
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use std::collections::{HashMap, HashSet};

type Tx<'a> = Transaction<'a, Postgres>;
const MAX_DEFINITIONS: usize = 500;

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Process unavailable for simulation",
    )
}

fn forbidden() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Process read access denied")
}

struct Scope {
    viewer: i32,
    global: bool,
    admin: bool,
}

impl Scope {
    async fn read(tx: &mut Tx<'_>, actor: &Actor) -> Result<Self, ApiError> {
        Ok(Self {
            viewer: actor.user.id,
            global: authorize::check_any_in(&mut **tx, actor, &["AGENT_MANAGE_ALL"]).await?,
            admin: authorize::check_any_in(&mut **tx, actor, &["PROCESS_ADMIN"]).await?,
        })
    }

    /// Fetch one dependency level per query. Never return an inaccessible
    /// definition's source, even if a draft refers to it by its exact code.
    async fn load(&self, tx: &mut Tx<'_>, codes: &[String]) -> Result<Vec<Saved>, ApiError> {
        Ok(sqlx::query_as(&format!(
            "{PRINCIPALS}
             SELECT d.code, d.archived, d.revision,
                    CASE WHEN {NATIVE_ACL} THEN d.bpmn_xml END AS xml
             FROM public.process_definitions d {SHARE_CONFIG}
             WHERE d.code=ANY($1) AND d.deleted_at IS NULL AND d.bpmn_xml IS NOT NULL
               AND EXISTS (SELECT FROM public.users u WHERE u.id=$2 AND u.is_active)"
        ))
        .bind(codes)
        .bind(self.viewer)
        .bind(self.global)
        .bind(None::<i32>)
        .bind(self.admin)
        .fetch_all(&mut **tx)
        .await?)
    }
}

#[derive(sqlx::FromRow)]
struct Saved {
    code: String,
    archived: bool,
    revision: i32,
    xml: Option<String>,
}

impl Saved {
    fn graph(&self) -> Result<Value, ApiError> {
        let xml = self.xml.as_deref().ok_or_else(forbidden)?;
        if self.archived {
            return Err(invalid());
        }
        let mut compiled = validation::simulation(xml).ok_or_else(invalid)?;
        if compiled["declared_executable"] == false || !compiled["graph"].is_object() {
            return Err(invalid());
        }
        Ok(compiled["graph"].take())
    }
}

async fn current(tx: &mut Tx<'_>, actor: &Actor, code: &str) -> Result<(i32, Value), ApiError> {
    // Campaign admission and worker runs are writable transactions. Stabilize
    // the current revision and sharing policy before evaluating the ACL.
    sqlx::query(
        "SELECT d.id FROM public.process_definitions d
        JOIN public.share_configs c ON c.id=d.share_id
        WHERE d.code=$1 AND d.deleted_at IS NULL FOR SHARE OF d,c",
    )
    .bind(code)
    .fetch_optional(&mut **tx)
    .await?;
    let saved = Scope::read(tx, actor)
        .await?
        .load(tx, &[code.to_owned()])
        .await?
        .pop()
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Process not found"))?;
    let revision = saved.revision;
    let graph = tokio::task::spawn_blocking(move || saved.graph())
        .await
        .map_err(|_| ApiError::internal())??;
    Ok((revision, graph))
}

pub(crate) async fn lab_definition(
    tx: &mut Tx<'_>,
    actor: &Actor,
    code: &str,
) -> Result<(), ApiError> {
    current(tx, actor, code).await.map(|_| ())
}

fn enqueue(
    graph: &Value,
    seen: &mut HashSet<String>,
    pending: &mut Vec<String>,
) -> Result<(), ApiError> {
    for node in graph["nodes"].as_array().into_iter().flatten() {
        if node["kind"] == "call" && node["config"]["direct_call"] == true {
            if let Some(target) = call_code(node)
                && seen.insert(target.to_owned())
            {
                if seen.len() > MAX_DEFINITIONS {
                    return Err(invalid());
                }
                pending.push(target.to_owned());
            }
        }
        if node["body"].is_object() {
            enqueue(&node["body"], seen, pending)?;
        }
    }
    Ok(())
}

pub(super) async fn current_call_graphs(
    tx: &mut Tx<'_>,
    actor: &Actor,
    code: &str,
    roots: &[&Value],
) -> Result<HashMap<String, Value>, ApiError> {
    let mut seen = HashSet::from([code.to_owned()]);
    let mut pending = Vec::new();
    let mut graphs = HashMap::new();
    for graph in roots {
        enqueue(graph, &mut seen, &mut pending)?;
    }
    if pending.is_empty() {
        return Ok(graphs);
    }
    let scope = Scope::read(tx, actor).await?;
    while !pending.is_empty() {
        let level = std::mem::take(&mut pending);
        let rows = scope.load(tx, &level).await?;
        let compiled = tokio::task::spawn_blocking(move || {
            // A missing or unreadable child matters only if the simulation
            // actually follows its branch.
            rows.into_iter()
                .filter_map(|saved| {
                    let graph = saved.graph().ok()?;
                    Some((saved.code, graph))
                })
                .collect::<Vec<_>>()
        })
        .await
        .map_err(|_| ApiError::internal())?;
        for (target, graph) in compiled {
            enqueue(&graph, &mut seen, &mut pending)?;
            graphs.insert(target, graph);
        }
    }
    Ok(graphs)
}

// Python compares JSON values recursively, including integral floats and
// booleans. Never round an integer through f64 when comparing a large count.
fn equal(left: &Value, right: &Value) -> bool {
    fn integer(value: &Value) -> Option<i128> {
        value
            .as_i64()
            .map(i128::from)
            .or_else(|| value.as_u64().map(i128::from))
            .or_else(|| value.as_bool().map(i128::from))
            .or_else(|| {
                value
                    .as_f64()
                    .filter(|n| n.fract() == 0.0 && n.abs() < 2f64.powi(65))
                    .map(|n| n as i128)
            })
    }
    match (left, right) {
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, v)| b.get(k).is_some_and(|other| equal(v, other)))
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| equal(a, b))
        }
        _ => left == right || integer(left).is_some_and(|n| Some(n) == integer(right)),
    }
}

pub(super) fn exact_check(result: &Value, expected: &Value, error: &Value) -> Value {
    if !error.is_null() {
        json!(result["status"] == "error" && result["error_code"] == *error)
    } else if !expected.is_null() {
        json!(result["status"] == "success" && equal(&result["output"], expected))
    } else {
        Value::Null
    }
}

pub(crate) async fn simulate_lab_case(
    tx: &mut Tx<'_>,
    actor: &Actor,
    code: &str,
    case: &Value,
    delegated: Option<i32>,
) -> Result<Value, ApiError> {
    if case["files"]
        .as_array()
        .is_some_and(|files| !files.is_empty())
    {
        return Err(invalid());
    }
    let (revision, graph) = current(tx, actor, code).await?;
    let mut definitions = current_call_graphs(tx, actor, code, &[&graph]).await?;
    if let Some(agent) = delegated
        && !definitions.is_empty()
    {
        let accessible = super::scheduled_definition::options(tx, agent, None).await?;
        let codes: HashSet<_> = accessible.into_iter().filter_map(|row| row.code).collect();
        definitions.retain(|name, _| codes.contains(name));
    }
    definitions.insert(code.to_owned(), graph);
    let code = code.to_owned();
    let data = case.clone();
    let mut result =
        tokio::task::spawn_blocking(move || super::simulate(&code, &definitions, &data))
            .await
            .map_err(|_| ApiError::internal())?;
    result["exact_check"] = exact_check(
        &result,
        &case["expected"],
        &case["simulation_context"]["expected_error"],
    );
    result["definition_revision"] = json!(revision);
    result["simulation"] = Value::Bool(true);
    Ok(result)
}

pub(super) fn call_code(node: &Value) -> Option<&str> {
    let called = &node["called_element"];
    node["config"]["process_code"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let name = called["name"].as_str()?;
            match called["namespace"].as_str() {
                None => Some(name),
                Some("https://galaris.ai/bpmn/v1") => {
                    name.strip_prefix("Process_").filter(|s| !s.is_empty())
                }
                _ => None,
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lab_process_simulation_covers_nested_direct_calls_without_revisiting_graphs() {
        let direct = |target: &str| json!({"kind":"call","config":{"direct_call":true,"process_code":target}});
        let root = json!({"nodes":[
            direct("root"), direct("leaf"),
            {"kind":"call","config":{"process_code":"indirect"}},
            {"kind":"subprocess","body":{"nodes":[direct("leaf"),direct("nested")]}}
        ]});
        let mut seen = HashSet::from(["root".to_owned()]);
        let mut pending = Vec::new();
        enqueue(&root, &mut seen, &mut pending).unwrap();
        assert_eq!(pending, ["leaf", "nested"]);
        let oversized = json!({"nodes":(0..MAX_DEFINITIONS).map(|id|direct(&format!("task{id}"))).collect::<Vec<_>>()});
        assert!(enqueue(&oversized, &mut seen, &mut pending).is_err());
    }

    #[test]
    fn lab_process_simulation_checks_expected_failure_before_expected_output() {
        let success = json!({"status":"success","output":{"total":12}});
        assert_eq!(
            exact_check(&success, &Value::Null, &Value::Null),
            Value::Null
        );
        let expected = json!({"total":12.0});
        assert_eq!(exact_check(&success, &expected, &Value::Null), true);
        let error = json!("out_of_stock");
        assert_eq!(exact_check(&success, &expected, &error), false);
        assert_eq!(
            exact_check(
                &json!({"status":"error","error_code":"out_of_stock"}),
                &expected,
                &error
            ),
            true
        );
        assert_eq!(
            exact_check(
                &json!({"status":"error","error_code":"unrelated"}),
                &expected,
                &error
            ),
            false
        );
        assert!(!equal(
            &json!(9007199254740993_u64),
            &json!(9007199254740992.0)
        ));
    }
}
