//! Present only definitions admitted to this exact execution. In particular,
//! never join an agent-wide list of known tool names to an arbitrary account.
use super::native_capabilities as caps;
use crate::app::{
    connection::delegated_catalogue::mail_addresses, harness::contracts::InferenceError,
};
use sqlx::{Postgres, Transaction};
use std::collections::BTreeMap;

pub(crate) async fn admit(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<(i32, i32), InferenceError> {
    caps::lock_active_manager(tx, agent).await?;
    caps::lock_internal_execute(tx).await?;
    let account = caps::lock_native_account(tx, agent, super::service_catalogue::CODE).await?;
    caps::require_enabled(tx, account.0, account.1, &caps::SERVICES_LIST).await?;
    Ok(account)
}

pub(crate) struct Entry<'a> {
    pub name: &'a str,
    pub description: &'a str,
    /// External and Work catalogues carry the exact binding. A public native
    /// definition has already been checked against one active native account.
    pub connection: Option<i32>,
}

pub(crate) async fn render(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    entries: &[Entry<'_>],
    french: bool,
) -> Result<String, InferenceError> {
    let accounts = sqlx::query_as::<_, (i32, String, String, bool)>(
        "SELECT c.id,s.code,s.label,s.mail_config IS NOT NULL
       FROM public.connections c JOIN public.services s ON s.id=c.service_id
       WHERE c.agent_id=$1 AND c.active ORDER BY s.code,c.id",
    )
    .bind(agent)
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let mut groups = Vec::new();
    let mut mail = Vec::new();
    for (connection, code, label, is_mail) in accounts {
        let mut tools = BTreeMap::new();
        for entry in entries {
            if match entry.connection {
                Some(bound) => bound == connection,
                None => caps::for_configuration(&code, false).any(|tool| tool.name == entry.name),
            } {
                tools.insert(entry.name, entry.description);
            }
        }
        if !tools.is_empty() {
            if is_mail {
                mail.push(connection);
            }
            groups.push((connection, code, label, tools));
        }
    }
    let addresses = mail_addresses(tx, &mail)
        .await
        .map_err(|_| InferenceError::Storage)?;
    let (heading, active, hint) = if french {
        (
            "Vos outils MCP, classés par service applicatif",
            "présent dans cette exécution",
            "Ce catalogue contient uniquement les fonctions autorisées de cette exécution. Une autorisation ne crée aucun outil supplémentaire.",
        )
    } else {
        (
            "Your MCP tools, grouped by application service",
            "present in this run",
            "This catalog contains only tools authorized in this run. An approval does not add tools to an existing run.",
        )
    };
    let mut output = format!("{heading}\n\n");
    for (connection, code, label, tools) in groups {
        output.push_str(&format!("## {label} (`service_code={code}`)"));
        if let Some(email) = addresses.get(&connection) {
            output.push_str(&format!(" — account_email={email}"));
        }
        output.push('\n');
        for (name, description) in tools {
            let single = description.split_whitespace().collect::<Vec<_>>().join(" ");
            output.push_str(&format!("• **{name}** [{active}] — {single}\n"));
            if output.len() > 512 * 1024 {
                return Err(InferenceError::Unavailable("Service catalogue too large."));
            }
        }
        output.push('\n');
    }
    output.push_str(hint);
    Ok(output)
}
