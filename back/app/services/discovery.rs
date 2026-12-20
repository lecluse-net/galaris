//! Present only definitions admitted to this exact execution. In particular,
//! never join an agent-wide list of known tool names to an arbitrary account.
use super::native_capabilities as caps;
use crate::app::{
    connection::delegated_catalogue::mail_addresses, harness::contracts::InferenceError,
};
use sqlx::{Postgres, Transaction};
use std::collections::{BTreeMap, BTreeSet};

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
        let native: BTreeSet<_> = caps::for_configuration(&code, false).map(|tool| tool.name).collect();
        for entry in entries {
            if match entry.connection {
                Some(bound) => bound == connection,
                None => native.contains(entry.name),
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
    // Resource locators identify the grant. Credentials and unrelated account
    // parameters never enter the tool catalogue.
    let grants = sqlx::query_as::<_, (i32,String,String,String,bool,Option<i32>,Option<String>)>(
        "SELECT c.id,s.code,r.resource_kind,r.locator,e.can_write,ev.calendar_id,ev.uid
         FROM connection_resource_shares r JOIN share_effective_access e USING(share_id)
         JOIN connections c ON c.id=r.connection_id AND c.active
         JOIN users u ON u.id=c.user_id AND u.is_active JOIN services s ON s.id=c.service_id
         LEFT JOIN calendar_events ev ON r.resource_kind='calendar_event' AND ev.id::text=r.locator
           AND ev.deleted_at IS NULL AND EXISTS (SELECT FROM calendar_feeds f WHERE f.id=ev.calendar_id
             AND f.connection_id=c.id AND f.active AND f.deleted_at IS NULL)
         WHERE e.agent_id=$1 AND (r.resource_kind<>'calendar_event' OR ev.id IS NOT NULL)
         ORDER BY c.id,r.resource_kind,r.locator LIMIT 500")
        .bind(agent).fetch_all(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
    // Resolve only the admitted account IDs, including shared mailboxes.
    mail.extend(grants.iter().filter(|r| r.2.starts_with("mail_")).map(|r| r.0));
    mail.sort_unstable();
    mail.dedup();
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
    for (id, code, kind, key, write, feed, uid) in grants {
        let prefix = match kind.as_str() {
            "contact" | "address_book" => "contact_",
            "calendar" | "calendar_event" => "calendar_",
            "mail_folder" | "mail_message" => "mail_",
            _ => "file_",
        };
        if !entries.iter().any(|e| e.name.starts_with(prefix)) {
            continue;
        }
        let mut item =
            serde_json::json!({"service_code":code,"resource_kind":kind,"can_write":write});
        match prefix {
            "contact_" => {
                item["address_book_connection_id"] = id.into();
                if kind == "contact" {
                    item["contact_id"] = key.into();
                }
            }
            "calendar_" => {
                item["calendar_id"] = serde_json::json!(feed.or_else(|| key.parse().ok()));
                item["uid"] = serde_json::json!(uid);
            }
            "mail_" => {
                let Some(email) = addresses.get(&id) else {
                    continue;
                };
                item["account_email"] = serde_json::json!(email);
                item[if kind == "mail_folder" {
                    "mailbox"
                } else {
                    "message_ref"
                }] = key.into();
            }
            _ => {
                let path = if key == "/" { "" } else { &key };
                item["uri"] =
                    crate::app::file_share::personal_uri(&code, id, path, kind == "file_folder")
                        .into();
            }
        }
        output.push_str(&format!("{item}\n"));
        if output.len() > 512 * 1024 {
            return Err(InferenceError::Unavailable("Service catalogue too large."));
        }
    }
    output.push_str(hint);
    Ok(output)
}
