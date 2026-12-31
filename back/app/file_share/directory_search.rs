//! Lexical search over authorized Galaris collections. Each domain filters
//! before applying the cursor and provides a public summary for the excerpt.
use super::{
    agent_directory, documentation_navigation as nav, goal_directory, process_directory,
    resource_directory, skill_directory,
};
use crate::app::inference::contracts::InferenceError;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};

const INVALID: InferenceError =
    InferenceError::InvalidRequest("Invalid Galaris collection search.");
const ROOT: &str = "galaris://";

async fn matching(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    uri: &str,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<(Value, Value)>, InferenceError> {
    match uri {
        _ if process_directory::handles(uri) => {
            Box::pin(process_directory::matching(
                tx, agent, uri, query, offset, limit,
            ))
            .await
        }
        _ if resource_directory::handles(uri) => {
            resource_directory::matching(tx, agent, uri, query, offset, limit).await
        }
        "galaris://agent/" => agent_directory::matching(tx, agent, query, offset, limit).await,
        _ if goal_directory::handles(uri) => {
            goal_directory::matching(tx, agent, uri, query, offset, limit).await
        }
        _ => Err(INVALID),
    }
}

/// The caller checks the file_search schema and connection policy.
pub(crate) async fn search(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    input: &Value,
    capabilities: &[&str],
) -> Result<String, InferenceError> {
    let uri = input["uri"].as_str().ok_or(INVALID)?;
    if uri.starts_with("galaris://skill/") {
        return Box::pin(skill_directory::search::search(
            tx,
            agent,
            input,
            capabilities,
        ))
        .await;
    }
    if input["mode"] == "semantic" || (uri == process_directory::RUNS && input["mode"] == "text") {
        return Err(INVALID);
    }
    let query = input["query"]
        .as_str()
        .map(str::trim)
        .filter(|q| !q.is_empty() && !q.contains('\0'))
        .ok_or(INVALID)?;
    let offset = i64::try_from(
        nav::root_offset(input["cursor"].as_str().unwrap_or_default()).map_err(|_| INVALID)?,
    )
    .map_err(|_| INVALID)?;
    let limit = input["max_results"].as_i64().unwrap_or(20).max(1);
    let rows = if uri == ROOT {
        // Keep the domain order stable when resuming across collections.
        let mut skip = offset;
        let mut rows = Vec::new();
        for collection in resource_directory::roots().chain(
            [
                "galaris://goal/",
                "galaris://goal_cycle/",
                "galaris://agent/",
                "galaris://processes/",
            ]
            .map(String::from),
        ) {
            let remaining = limit.saturating_add(1) - rows.len() as i64;
            if remaining <= 0 {
                break;
            }
            let batch = matching(
                tx,
                agent,
                &collection,
                query,
                0,
                remaining.saturating_add(skip),
            )
            .await?;
            let skipped = skip.min(batch.len() as i64);
            skip -= skipped;
            rows.extend(batch.into_iter().skip(skipped as usize));
        }
        rows
    } else {
        matching(tx, agent, uri, query, offset, limit.saturating_add(1)).await?
    };
    let more = rows.len() > limit as usize;
    let needle = query.to_lowercase();
    let mut hits = Vec::new();
    for (mut resource, row) in rows.into_iter().take(limit as usize) {
        if let Some(ops) = resource["capabilities"].as_array_mut() {
            ops.retain(|op| op.as_str().is_some_and(|s| capabilities.contains(&s)));
        }
        let source = nav::encode_resource(row)?;
        let folded = source.to_lowercase();
        let start = folded
            .find(&needle)
            .map_or(0, |i| folded[..i].chars().count().saturating_sub(120));
        let excerpt: String = source
            .chars()
            .skip(start)
            .take(360 + query.chars().count())
            .collect();
        hits.push(
            json!({"resource":resource,"excerpt":excerpt,"conflicts":[],"score":null,
            "retrieval_sources":["lexical"],"source_refs":[],"passages":[]}),
        );
    }
    Ok(
        json!({"uri":uri,"query":query,"mode":input["mode"].as_str().unwrap_or("name"),
        "indexing_status":"excluded","hits":hits,"truncated":more,
        "next_cursor":more.then(||offset.saturating_add(limit).to_string()),
        "retrieval_mode":"lexical","degraded":false,"candidate_window_exhausted":false})
        .to_string(),
    )
}
