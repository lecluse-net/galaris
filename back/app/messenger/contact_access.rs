//! Resolve inbound contact from the canonical journal, not from caller metadata.

use std::collections::{HashMap, HashSet};

use galaris_agent::dialogue;
use galaris_connection::directory;
use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use galaris_services::effective_parameters::{Fernet, Resolution, global_match};
use serde::Deserialize;
use serde_json::Value;

type Tx<'a> = Transaction<'a, Postgres>;

/// Bridge capabilities registered by composition. This contains no identities,
/// grants or credentials. All of those are read under the caller's transaction.
#[derive(Deserialize)]
pub struct ContactCatalog {
    bridges: HashMap<String, Bridge>,
    delegated_platforms: HashSet<String>,
}

#[derive(Deserialize)]
struct Bridge {
    identity_param: Option<String>,
    external_contacts: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboundVerdict {
    Allowed,
    Denied,
    Delegate,
}

struct Destination {
    agent: i32,
    connection: i32,
    service: i32,
    scope: String,
    config: Option<Value>,
    has_mail: bool,
}

impl Destination {
    fn kind(&self) -> Option<String> {
        let configured = self
            .config
            .as_ref()
            .and_then(|value| value["service"].as_str())
            .filter(|value| !value.is_empty())
            .or(self.has_mail.then_some("mail"))?;
        let normalized = configured.trim().to_lowercase().replace(['-', ' '], "_");
        let normalized = normalized.strip_prefix("messenger.").unwrap_or(&normalized);
        Some(
            match normalized {
                "nextcloud" | "talk" => "nextcloud_talk",
                "wa" => "whatsapp",
                "onebot" => "one_bot",
                _ => normalized,
            }
            .to_owned(),
        )
    }

    fn mapped_parameter(&self, canonical: &str) -> Option<&str> {
        self.config
            .as_ref()
            .and_then(|config| config["param_map"][canonical].as_str())
            .filter(|value| !value.is_empty())
    }
}

async fn peer(tx: &mut Tx<'_>, destination: &Destination, sender: i32) -> Result<bool, Error> {
    let rows = query(
        "SELECT c.active, coalesce(p.param_value, 'team') AS scope
         FROM public.connections c LEFT JOIN public.connection_params p ON p.connection_id = c.id
           AND p.param_name = 'services.management_scope'
         WHERE c.service_id = $1 AND c.agent_id = $2 LIMIT 2",
    )
    .bind(destination.service)
    .bind(sender)
    .fetch_all(&mut **tx)
    .await?;
    let [row] = rows.as_slice() else {
        return Ok(false);
    };
    if !row.try_get::<bool, _>("active")? {
        return Ok(false);
    }
    dialogue::allows_peer(
        tx,
        sender,
        destination.agent,
        row.try_get("scope")?,
        &destination.scope,
    )
    .await
}

async fn external_grant(
    tx: &mut Tx<'_>,
    destination: &Destination,
    identity: &str,
) -> Result<bool, Error> {
    query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.agents a
         JOIN public.permission_decisions p ON p.agent_id = a.id AND p.approver_user_id = a.user_id
         WHERE a.id = $1 AND a.deleted_at IS NULL AND p.permission_key = $2
           AND p.allowed IS TRUE AND p.deleted_at IS NULL)",
    )
    .bind(destination.agent)
    .bind(format!(
        "messenger-contact:{}:{identity}",
        destination.connection
    ))
    .fetch_one(&mut **tx)
    .await
}

/// Verify every canonical input against the same active room/connection. The
/// caller selects message membership for its own domain. A delegated path may
/// consult Mail's protocol receipts or the composed Service parameter resolver.
pub async fn authorize_inbound(
    tx: &mut Tx<'_>,
    catalog: &ContactCatalog,
    room: &str,
    expected_agent: Option<i32>,
    inputs: &[String],
    key: Option<&Fernet>,
) -> Result<InboundVerdict, Error> {
    if inputs.is_empty() {
        return Ok(InboundVerdict::Denied);
    }
    let row = query(
        "SELECT c.id, c.agent_id, c.service_id, coalesce(p.param_value, 'team') AS scope,
                s.messenger_config, s.mail_config IS NOT NULL AS has_mail
         FROM public.messenger_rooms r JOIN public.connections c ON c.id = r.connection_id AND c.active
         JOIN public.services s ON s.id = c.service_id
         LEFT JOIN public.connection_params p ON p.connection_id = c.id AND p.param_name = 'services.management_scope'
         WHERE r.id = $1::text::uuid AND r.deleted_at IS NULL",
    )
    .bind(room)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        return Ok(InboundVerdict::Denied);
    };
    let destination = Destination {
        agent: row.try_get("agent_id")?,
        connection: row.try_get("id")?,
        service: row.try_get("service_id")?,
        scope: row.try_get("scope")?,
        config: row.try_get("messenger_config")?,
        has_mail: row.try_get("has_mail")?,
    };
    if expected_agent.is_some_and(|agent| agent != destination.agent) {
        return Ok(InboundVerdict::Denied);
    }
    let kind = destination.kind();
    let bridge = kind.as_ref().and_then(|kind| catalog.bridges.get(kind));
    let canonical = bridge
        .map_or(Some("user_id"), |bridge| bridge.identity_param.as_deref())
        .filter(|param| !param.is_empty());
    let parameter = canonical.map(|name| destination.mapped_parameter(name).unwrap_or(name));
    let can_request = kind.as_deref() != Some("internal")
        && bridge.is_some_and(|bridge| bridge.external_contacts);

    let messages = query(
        "SELECT m.platform, m.direction, i.id::text AS identity, i.external_id, i.agent_id, i.galaris_user_id, i.is_ai
         FROM unnest($1::text[]) ids(id)
         JOIN public.messenger_messages m ON m.id = ids.id::uuid AND m.deleted_at IS NULL
         LEFT JOIN public.messenger_users i ON i.service_id = m.service_id AND i.external_id = m.user_id
           AND (m.messenger_user_id IS NULL OR m.messenger_user_id = i.id)
         WHERE m.messenger_room_id = $2::text::uuid AND m.connection_id = $3 AND m.service_id = $4",
    )
    .bind(inputs)
    .bind(room)
    .bind(destination.connection)
    .bind(destination.service)
    .fetch_all(&mut **tx)
    .await?;
    if messages.len() != inputs.len() {
        return Ok(InboundVerdict::Denied);
    }
    let mut identities = HashMap::<(String, String), InboundVerdict>::new();
    let mut verdict = InboundVerdict::Allowed;
    for row in &messages {
        if row.try_get::<&str, _>("direction")? != "inbound" {
            // Legacy callers may have a projected sender for an outbound row.
            verdict = InboundVerdict::Delegate;
            continue;
        }
        let platform: &str = row.try_get("platform")?;
        let Some(identity) = row.try_get::<Option<&str>, _>("identity")? else {
            return Ok(InboundVerdict::Denied);
        };
        let identity_key = (identity.to_owned(), platform.to_owned());
        let permission = if let Some(permission) = identities.get(&identity_key) {
            *permission
        } else {
            let external: &str = row.try_get("external_id")?;
            let mut agent: Option<i32> = row.try_get("agent_id")?;
            let mut delegated = false;
            if agent.is_none()
                && !external.is_empty()
                && let Some(parameter) = parameter
            {
                match global_match(tx, destination.service, parameter, external, key).await? {
                    Resolution::Known(inherited) => {
                        agent = directory::unique_agent(
                            tx,
                            destination.service,
                            parameter,
                            external,
                            inherited,
                        )
                        .await?;
                    }
                    Resolution::Delegate => delegated = true,
                }
            }
            let permission = if delegated {
                InboundVerdict::Delegate
            } else {
                if let Some(sender) = agent {
                    if peer(tx, &destination, sender).await? {
                        InboundVerdict::Allowed
                    } else {
                        InboundVerdict::Denied
                    }
                } else if catalog.delegated_platforms.contains(platform) {
                    InboundVerdict::Delegate
                } else {
                    let human = row.try_get::<Option<i32>, _>("galaris_user_id")?;
                    let direct = if let Some(human) = human {
                        dialogue::allows_human(tx, destination.agent, human).await?
                    } else {
                        false
                    };
                    let granted = direct
                        || (can_request
                            && !row.try_get::<bool, _>("is_ai")?
                            && !external.is_empty()
                            && external_grant(tx, &destination, identity).await?);
                    if granted {
                        InboundVerdict::Allowed
                    } else {
                        InboundVerdict::Denied
                    }
                }
            };
            identities.insert(identity_key, permission);
            permission
        };
        match permission {
            InboundVerdict::Denied => return Ok(permission),
            InboundVerdict::Delegate => verdict = permission,
            InboundVerdict::Allowed => {}
        }
    }
    Ok(verdict)
}
