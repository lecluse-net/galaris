//! Build the authorized search projection. Recheck every external account after discovery.
use super::{ApiError, AppState, BTreeSet, Kind, Metadata, Postgres, Transaction, Value, diagnostics};
use crate::app::{
    connection::refresh::{Document, rest_description},
    services::external_mcp,
};

pub(crate) async fn catalogue(
    state: &AppState,
    id: i32,
    driver: &str,
) -> Result<(Vec<Document>, usize), ApiError> {
    let mut tx = state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ").await?;
    let expected=sqlx::query_scalar::<_,i64>("SELECT count(*) FROM public.connections c JOIN public.services s ON s.id=c.service_id
       WHERE c.agent_id=$1 AND c.active AND s.mcp_config IS NOT NULL AND s.mcp_config<>'null'::jsonb")
        .bind(id).fetch_one(&mut *tx).await? as usize;
    if expected == 0 {
        return Ok((native(&mut tx, state, id, driver).await?, 0));
    }
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let accounts = external_mcp::accounts(&mut tx, id, key, Kind::Tool).await?;
    tx.commit().await?;
    let batch = external_mcp::catalogue::start(state, id, &accounts);
    let mut tx = state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ").await?;
    let mut tools = native(&mut tx, state, id, driver).await?;
    let current = external_mcp::accounts(&mut tx, id, key, Kind::Tool).await?;
    let (found, count) = batch.ready(key, &current);
    // Keep discoveries whose own bindings still match. Changes to a different
    // account must not discard them or suppress native definitions.
    let unchanged = accounts
        .iter()
        .filter(|account| current.contains(account))
        .count();
    let failures = expected
        .saturating_sub(count)
        .max(accounts.len() - unchanged)
        .max(current.len().saturating_sub(unchanged));
    let mut skipped = BTreeSet::new();
    let mut requested = BTreeSet::new();
    let mut definitions = Vec::new();
    for tool in found {
        let name = tool["name"].as_str().ok_or_else(ApiError::internal)?;
        let connection =
            external_mcp::bound_account(&current, name).ok_or_else(ApiError::internal)?;
        requested.insert(connection);
        definitions.push((connection, tool));
    }
    let bindings = current
        .iter()
        .filter_map(|account| Some(Metadata {
            id: account.connection().filter(|id| requested.contains(id))?,
            agent_id: id,
            service_id: account.service(),
            active: true,
            managed: true,
        }))
        .collect::<Vec<_>>();
    let metadata = diagnostics::saved_many(&mut tx, state, &bindings).await?;
    let mut names = tools
        .iter()
        .map(|t| t.name.clone())
        .collect::<BTreeSet<_>>();
    for (connection, tool) in definitions {
        let name = tool["name"].as_str().ok_or_else(ApiError::internal)?;
        // A provider can reflect authorization material even inside an input
        // schema. Apply the same guard as the public diagnostic before writing
        // to the shared index or sending any text to an embedding service.
        if !metadata.get(&connection)
            .is_some_and(|target| public_metadata(target, &tool))
        {
            skipped.insert(connection);
            continue;
        }
        let entry = Document::new(
            driver,
            name,
            tool["description"].as_str().unwrap_or_default(),
            &tool["inputSchema"],
            None,
        );
        if !names.insert(entry.name.clone()) {
            return Err(ApiError::internal());
        }
        tools.push(entry)
    }
    Ok((tools, failures + skipped.len()))
}

fn public_metadata(target: &external_mcp::Inventory, value: &Value) -> bool {
    match value {
        Value::String(text) => target.safe_metadata(text),
        Value::Array(values) => values.iter().all(|v| public_metadata(target, v)),
        Value::Object(fields) => fields
            .iter()
            .all(|(k, v)| target.safe_metadata(k) && public_metadata(target, v)),
        _ => true,
    }
}

async fn native(
    tx: &mut Transaction<'_, Postgres>,
    state: &AppState,
    agent: i32,
    driver: &str,
) -> Result<Vec<Document>, ApiError> {
    let tools = super::agent_tools::native(tx, state, agent, driver).await?;
    let mut entries = Vec::new();
    for tool in tools {
        // The dashboard may advertise tools conditional on a live conversation
        // or a running retrospective. Neither exists during an index refresh.
        // Avatar and process engine checks have already run in Visibility.
        if tool.available_when.is_some() && !tool.admin {
            continue;
        }
        let description = if tool.name == "rest_request" {
            rest_description(tx, agent, &tool.name, &tool.description, tool.default).await?
        } else {
            tool.description.clone()
        };
        entries.push(Document::new(
            driver,
            &tool.name,
            &description,
            &tool.schema,
            tool.effect.as_ref(),
        ));
    }
    Ok(entries)
}
