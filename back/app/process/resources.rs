//! Agent-facing Process catalogue. Only the canonical definition can grant a
//! read. A workflow ID, catalogue hit or previous receipt is never authority.
use crate::app::process::persistence::resources as statements;
use crate::{
    app::{
        process::capabilities::CapabilityError,
    },
    core::util::redact_secrets,
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use std::fmt::Write;

pub mod attachments;
pub mod provenance;
pub mod runs;

type Tx<'a> = Transaction<'a, Postgres>;

fn storage(_: sqlx::Error) -> CapabilityError {
    CapabilityError::Storage
}

/// Personal access is already handled by the ownership and sharing predicates.
/// Keep the distinction between no delegation and a one-person team.
async fn delegation(tx: &mut Tx<'_>, agent: i32) -> Result<Option<Vec<i32>>, CapabilityError> {
    super::capabilities::engines::SCOPE.emit((tx, agent)).await.map_err(|_| CapabilityError::Storage)?
}

// Pin the matching share in the visibility predicate. A concurrent insert
// outside the requested IDs must never invalidate a page already returned.
fn definition_scope() -> String {
    statements::definition_scope_scope_definitions()
}

pub async fn authorize_definitions(
    tx: &mut Tx<'_>, agent: i32, keys: &[String], native: bool, listing: bool,
) -> Result<(), CapabilityError> {
    let delegated = delegation(tx, agent).await?;
    let engines = super::capabilities::engines::catalogue(tx, true).await.map_err(storage)?;
    let scope = definition_scope();
    let sql = statements::authorize_definitions_select(&scope);
    let mut visible = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(keys.first().filter(|_| !listing)).bind(None::<i32>).bind(false)
        .bind(agent).bind(false).bind(native && !listing).bind(delegated)
        .bind(keys).bind(native).bind(engines)
        .fetch_all(&mut **tx).await.map_err(storage)?;
    let mut expected = keys.to_vec();
    visible.sort_unstable();
    expected.sort_unstable();
    (visible == expected).then_some(()).ok_or(CapabilityError::Forbidden)
}

pub async fn fetch(
    tx: &mut Tx<'_>,
    agent: i32,
    key: &str,
    native: bool,
) -> Result<Value, CapabilityError> {
    let mut rows = definitions(tx, agent, Some(key), native, "", 0, 2).await?;
    if rows.len() != 1 {
        return Err(CapabilityError::Forbidden);
    }
    let mut definition = rows.pop().ok_or(CapabilityError::Forbidden)?;
    if let Some(xml) = definition.xml.take() {
        let compiled =
            tokio::task::spawn_blocking(move || super::definition_detail::compiled(&xml))
                .await
                .map_err(|_| CapabilityError::Storage)?;
        if let Some(detail) = compiled {
            launch_schema(&mut definition.metadata, &detail["graph"]);
        }
    }
    Ok(definition.metadata)
}

pub async fn matching(
    tx: &mut Tx<'_>,
    agent: i32,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>, CapabilityError> {
    let rows = definitions(
        tx,
        agent,
        None,
        false,
        query.trim(),
        offset.max(0),
        limit.max(1),
    )
    .await?;
    Ok(rows.into_iter().map(|d| d.metadata).collect())
}

#[derive(sqlx::FromRow)]
struct Definition {
    xml: Option<String>,
    metadata: Value,
}

async fn definitions(
    tx: &mut Tx<'_>,
    agent: i32,
    key: Option<&str>,
    native: bool,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Definition>, CapabilityError> {
    let delegated = delegation(tx, agent).await?;
    // Resolving an engine ID always requires assignment or ordinary read
    // permission. Only a native code or catalogue can use administration.
    let engines = super::capabilities::engines::catalogue(tx, true).await.map_err(storage)?;
    let scope = definition_scope();
    let sql=statements::definitions_select(&scope);
    let mut rows = sqlx::query_as::<_, Definition>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(key).bind(None::<i32>).bind(false).bind(agent).bind(false)
        .bind(native).bind(delegated).bind(query).bind(offset).bind(limit).bind(engines)
        .bind(crate::app::process::capabilities::external::service_code())
        .fetch_all(&mut **tx).await.map_err(storage)?;
    for d in &mut rows {
        let code = d.metadata["native_code"].as_str();
        let name = code
            .or_else(|| d.metadata["workflow_id"].as_str())
            .ok_or(CapabilityError::Storage)?;
        d.metadata["resource_uri"] = json!(uri(name, code.is_some()));
        for field in ["title", "label", "description"] {
            if let Some(value) = d.metadata[field].as_str() {
                d.metadata[field] = json!(safe(value));
            }
        }
    }
    Ok(rows)
}

fn uri(key: &str, native: bool) -> String {
    let mut uri = String::from(if native {
        "galaris://processes/"
    } else {
        "galaris://process/"
    });
    for b in key.bytes() {
        if b.is_ascii_alphanumeric()
            || b"-._~".contains(&b)
            || (!native && b"!$&'()*+,;=@:".contains(&b))
        {
            uri.push(char::from(b));
        } else {
            write!(uri, "%{b:02X}").expect("writing to a String");
        }
    }
    uri
}

fn safe(text: &str) -> String {
    redact_secrets(text).unwrap_or_else(|| "[REDACTED]".into())
}

/// Only expose launch-facing structure. Compiled configuration, variable
/// defaults, fixed identities, source XML and imports stay in Process.
fn launch_schema(metadata: &mut Value, graph: &Value) {
    let Some(nodes) = graph["nodes"].as_array() else {
        return;
    };
    let mut activities = Vec::new();
    let mut starts = Vec::new();
    let mut inputs = Vec::<Value>::new();
    let mut outputs = Vec::<Value>::new();
    let mut roles = Vec::new();
    for node in nodes {
        let title = safe(node["title"].as_str().unwrap_or_default());
        let ports = match node["kind"].as_str() {
            Some("start") => {
                if node["start_event"].is_null() {
                    starts.push(json!({"id":node["id"],"title":title,"inputs":node["inputs"]}));
                }
                Some((&mut inputs, "inputs"))
            }
            Some("end") => Some((&mut outputs, "outputs")),
            _ => {
                activities.push(json!({"id":node["id"],"kind":node["kind"],"title":title,
                    "inputs":node["inputs"],"outputs":node["outputs"]}));
                None
            }
        };
        if let Some((names, port)) = ports {
            for name in node[port].as_array().into_iter().flatten() {
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }
    }
    for role in graph["actors"].as_array().into_iter().flatten() {
        if role["user_id"].is_null()
            && role["agent_id"].is_null()
            && nodes.iter().any(|node| {
                node["config"]["actor"] == role["id"]
                    && !matches!(
                        node["kind"].as_str(),
                        Some("tool_call" | "rest" | "program")
                    )
                    && !(node["kind"] == "if" && node["config"]["mode"] == "code")
            })
        {
            roles.push(json!({"id":role["id"],"name":safe(role["name"].as_str().unwrap_or_default()),"kind":role["kind"]}));
        }
    }
    metadata["schema_version"] = graph["schema_version"].clone();
    metadata["activities"] = Value::Array(activities);
    metadata["start_events"] = Value::Array(starts);
    metadata["roles_to_assign"] = Value::Array(roles);
    if graph["schema_version"] == "galaris.bpmn/v2" {
        let variables = graph["variables"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|field| {
                let mut variable =
                    json!({"name":field["name"],"type":field["type"],"nullable":field["nullable"]});
                for attr in ["label", "description", "mime_type"] {
                    if let Some(s) = field[attr].as_str() {
                        variable[attr] = json!(safe(s));
                    }
                }
                variable
            })
            .collect();
        metadata["variables"] = Value::Array(variables);
        metadata["inputs"] = Value::Array(inputs);
        metadata["outputs"] = Value::Array(outputs);
    }
}

#[cfg(all(test, galaris_server))]
#[path = "tests/resources/mod.rs"]
mod tests;
