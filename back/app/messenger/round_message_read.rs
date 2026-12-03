//! Canonical Messenger input snapshots authorized by a Conversation supervisor.

use std::collections::{BTreeMap, HashSet};

use galaris_connection::directory;
use galaris_database::{Acquire, Error, PgConnection, Row, query};
use galaris_services::effective_parameters::{Fernet, Resolution, global_match};
use serde_json::{Value, json};

pub struct Message {
    pub rendered: Value,
    pub participant_key: String,
    pub contact_profile: Value,
}

/// Read only references the caller already admitted against the parent room.
/// Preserve the caller's ordering without hydrating file contents, storage
/// paths, bridge credentials, or raw message metadata.
pub async fn read(
    db: &mut PgConnection,
    ids: &[String],
    key: Option<&Fernet>,
) -> Result<Vec<Message>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = query(INPUTS).bind(ids).fetch_all(&mut *db).await?;
    let mut identities = BTreeMap::<(i32, String), Option<i32>>::new();
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let sender: Option<&str> = row.try_get("sender_id")?;
        let recipient: Option<&str> = row.try_get("recipient_id")?;
        if (row.try_get::<bool, _>("needs_sender")? && sender.is_none())
            || (row.try_get::<bool, _>("needs_recipient")? && recipient.is_none())
        {
            return Err(Error::Protocol(
                "unresolved stored Messenger identity".into(),
            ));
        }
        let service: Option<i32> = row.try_get("service_id")?;
        let service_code: Option<&str> = row.try_get("service_code")?;
        let external: Option<&str> = row.try_get("sender_external")?;
        let mut agent: Option<i32> = row.try_get("sender_agent")?;
        if agent.is_none()
            && service_code.is_some()
            && let (Some(service), Some(external)) = (service, external)
        {
            let cache = (service, external.to_owned());
            agent = match identities.get(&cache) {
                Some(agent) => *agent,
                None => {
                    let config = decode(row.try_get("messenger_config")?)?;
                    let parameter = identity_parameter(&config);
                    let mut tx = db.begin().await?;
                    let Resolution::Known(inherited) =
                        global_match(&mut tx, service, parameter, external, key).await?
                    else {
                        return Err(Error::Protocol(
                            "unresolved service account identity".into(),
                        ));
                    };
                    let agent =
                        directory::unique_agent(&mut tx, service, parameter, external, inherited)
                            .await?;
                    tx.commit().await?;
                    identities.insert(cache, agent);
                    agent
                }
            }
        }
        let is_ai = row
            .try_get::<Option<bool>, _>("sender_is_ai")?
            .unwrap_or(false)
            || agent.is_some();
        let profile = decode(row.try_get("profile")?)?;
        let profile = profile
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, item)| item.is_string() || item.is_boolean())
            .map(|(key, value)| (key.to_owned(), value.clone()))
            .collect();
        let resources = decode(row.try_get("resource_uris")?)?;
        let resources: Vec<_> = resources
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let room_external: Option<&str> = row.try_get("room_external")?;
        let attachments = decode(row.try_get("attachments")?)?;
        let mut file_ids = Vec::new();
        let mut files = Vec::new();
        let mut seen = HashSet::new();
        for item in attachments.as_array().into_iter().flatten() {
            let Some(id) = item["id"].as_str().filter(|id| seen.insert(*id)) else {
                continue;
            };
            file_ids.push(id);
            files.push(json!({"id":id, "uri":uri(service_code.unwrap_or_default(),room_external.unwrap_or_default(),id),
                "name":item["name"], "mime":item["mime"], "size":item["size"], "kind":item["kind"]}));
        }
        result.push(Message {
            rendered: json!({
                "messenger_message_id": row.try_get::<&str,_>("id")?,
                "external_message_id": row.try_get::<&str,_>("remote_message_id")?,
                "platform": row.try_get::<&str,_>("platform")?,
                "service_id": service, "service_code": service_code.unwrap_or_default(),
                "sender_id": sender, "sender_external_id": external.unwrap_or_default(),
                "sender_display_name": row.try_get::<Option<&str>,_>("sender_name")?.unwrap_or_default(),
                "sender_contact_id": if is_ai { None } else { row.try_get::<Option<&str>,_>("contact")? },
                "sender_contact_label": null,
                "sender_agent_id": agent, "sender_is_ai": is_ai,
                "recipient_id": recipient,
                "recipient_external_id": row.try_get::<Option<&str>,_>("recipient_external")?.unwrap_or_default(),
                "room_id": row.try_get::<Option<&str>,_>("room_id")?,
                "room_external_id": room_external.unwrap_or_default(),
                "room_kind": row.try_get::<Option<&str>,_>("room_kind")?.unwrap_or("group"),
                "text": row.try_get::<&str,_>("text")?,
                "resource_uris": resources, "file_ids": file_ids, "attachments": files,
                "reply_to_external_id": row.try_get::<Option<&str>,_>("reply_to")?,
                "timestamp": row.try_get::<i64,_>("timestamp")?,
            }),
            participant_key: row.try_get::<Option<String>,_>("user_id")?.unwrap_or_default(),
            contact_profile: Value::Object(profile),
        });
    }
    Ok(result)
}

const INPUTS: &str = r#"
SELECT m.id::text, m.remote_message_id, m.platform, m.service_id, s.code AS service_code,
       s.messenger_config::text, sender.id::text AS sender_id, sender.external_id AS sender_external,
       sender.display_name AS sender_name, sender.agent_id AS sender_agent, sender.is_ai AS sender_is_ai,
       recipient.id::text AS recipient_id, recipient.external_id AS recipient_external,
       coalesce(ids.sender,'') <> '' AS needs_sender, coalesce(ids.recipient,'') <> '' AS needs_recipient,
       r.id::text AS room_id, r.external_id AS room_external, r.kind AS room_kind,
       m.text, m.user_id, m.reply_to, trunc(extract(epoch FROM m.created_at))::bigint AS timestamp,
       m.contact_memory_item_id::text AS contact, (m.metadata->'resource_uris')::text AS resource_uris,
       (m.metadata->'sender_profile')::text AS profile, files.attachments
FROM unnest($1::text[]) WITH ORDINALITY AS selected(id,position)
JOIN public.messenger_messages m ON m.id=selected.id::uuid AND m.deleted_at IS NULL
LEFT JOIN public.services s ON s.id=m.service_id
LEFT JOIN public.messenger_rooms r ON r.id=m.messenger_room_id
CROSS JOIN LATERAL (
    SELECT CASE WHEN m.direction='inbound' THEN m.user_id ELSE m.metadata->>'sender_id' END AS sender,
           CASE WHEN m.direction='inbound' THEN m.metadata->>'recipient_id' ELSE m.user_id END AS recipient
) ids
LEFT JOIN public.messenger_users sender ON sender.service_id=m.service_id AND sender.external_id=nullif(ids.sender,'')
LEFT JOIN public.messenger_users recipient ON recipient.service_id=m.service_id AND recipient.external_id=nullif(ids.recipient,'')
LEFT JOIN LATERAL (
    SELECT jsonb_agg(jsonb_build_object('id',f.id,'name',coalesce(stored.name,f.name),
             'mime',f.mime_type,'size',f.size_bytes,'kind',f.kind) ORDER BY link.position)::text AS attachments
    FROM public.messenger_message_files link
    JOIN public.messenger_files f ON f.id=link.file_id AND f.deleted_at IS NULL
    LEFT JOIN public.files stored ON stored.id=f.id AND stored.deleted_at IS NULL
    WHERE link.message_id=m.id AND f.connection_id=m.connection_id
) files ON true
ORDER BY selected.position
"#;

fn decode(value: Option<&str>) -> Result<Value, Error> {
    value.map_or(Ok(Value::Null), |raw| {
        serde_json::from_str(raw).map_err(|error| Error::Decode(Box::new(error)))
    })
}

fn identity_parameter(config: &Value) -> &str {
    // Of the registered built-in bridges only Nextcloud Talk declares a
    // canonical identity other than user_id. Service parameter names can map it.
    let kind = config["service"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_lowercase()
        .replace(['-', ' '], "_");
    let canonical = match kind.strip_prefix("messenger.").unwrap_or(&kind) {
        "nextcloud_talk" | "nextcloud" | "talk" => "login",
        _ => "user_id",
    };
    config["param_map"][canonical]
        .as_str()
        .filter(|name| !name.is_empty())
        .unwrap_or(canonical)
}

fn uri(service: &str, room: &str, id: &str) -> String {
    let (service, room) = (service.trim(), room.trim());
    if room.is_empty()
        || !service
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase())
        || !service.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"+.-".contains(&byte)
        })
        || matches!(
            service,
            "console" | "document" | "galaris" | "memory" | "messenger" | "resource" | "workspace"
        )
    {
        return String::new();
    }
    let mut escaped = String::new();
    for byte in room.bytes() {
        if byte.is_ascii_alphanumeric() || b"!$&'()*+,-.;=@_~:".contains(&byte) {
            escaped.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(escaped, "%{byte:02X}");
        }
    }
    format!("{service}://{escaped}/{id}")
}
