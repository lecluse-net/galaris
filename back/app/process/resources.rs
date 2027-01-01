//! Agent-facing Process catalogue. Only the canonical definition can grant a
//! read. A workflow ID, catalogue hit or previous receipt is never authority.
use super::run_access::{LOCKED_NATIVE_ACL, PRINCIPALS, SHARE_CONFIG};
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
    format!("FROM public.process_definitions d {SHARE_CONFIG}
        WHERE d.deleted_at IS NULL AND (NOT d.archived OR $6)
            AND NOT starts_with(d.engine_process_id,'agent_admin:')
            AND ((d.code IS NULL AND d.agent_id=$4) OR
                (d.code IS NOT NULL AND d.bpmn_xml IS NOT NULL AND ({LOCKED_NATIVE_ACL}
                 OR (($6 OR $1::text IS NULL) AND ($7::int[] IS NULL OR d.agent_id=ANY($7))))))")
}

pub async fn authorize_definitions(
    tx: &mut Tx<'_>, agent: i32, keys: &[String], native: bool, listing: bool,
) -> Result<(), CapabilityError> {
    let delegated = delegation(tx, agent).await?;
    let engines = super::capabilities::engines::catalogue(tx, true).await.map_err(storage)?;
    let scope = definition_scope();
    let sql = format!("{PRINCIPALS}
        SELECT CASE WHEN $9 THEN d.code ELSE d.engine_process_id END AS key
        {scope} AND $10::jsonb ? d.service_id::text AND (CASE WHEN $9 THEN d.code ELSE d.engine_process_id END)=ANY($8)
        ORDER BY d.id FOR SHARE OF d");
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
    let sql=format!("{PRINCIPALS}
        SELECT CASE WHEN $1::text IS NOT NULL AND d.code IS NOT NULL THEN d.bpmn_xml END AS xml,
            jsonb_build_object('workflow_id',d.engine_process_id,'definition_id',d.id,'native_code',d.code,
                'label',d.label,'description',d.description,'service_id',d.service_id,
                'service_code',CASE WHEN $11::jsonb->d.service_id::text->>'code' IN ('galaris','fake','n8n')
                    THEN $11::jsonb->d.service_id::text->>'code' ELSE '' END,
                'created_at',d.created_at,'updated_at',d.updated_at)
            || CASE WHEN d.code IS NOT NULL AND $1 IS NOT NULL THEN
                jsonb_build_object('id',d.id,'code',d.code,'title',d.label,'revision',d.revision,'archived',d.archived)
               ELSE '{{}}'::jsonb END AS metadata
        {scope}
            AND $11::jsonb ? d.service_id::text AND ($1 IS NULL OR CASE WHEN $6 THEN d.code ELSE d.engine_process_id END=$1)
            AND ($8::text='' OR strpos(lower(d.engine_process_id),lower($8))>0
                OR strpos(lower(d.label),lower($8))>0 OR strpos(lower(d.description),lower($8))>0)
        ORDER BY d.label,d.engine_process_id,d.id OFFSET $9 LIMIT $10 FOR SHARE OF d");
    let mut rows = sqlx::query_as::<_, Definition>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(key).bind(None::<i32>).bind(false).bind(agent).bind(false)
        .bind(native).bind(delegated).bind(query).bind(offset).bind(limit).bind(engines)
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
