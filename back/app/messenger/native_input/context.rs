//! Model-visible attribution for messages already selected by Chat or Deep.
//! Only the journal reader determines roles and access to a message.
use super::{DateTime, FromRow, PromptMessage, PromptRole, Tx, Utc, Uuid, Value};
use chrono_tz::Tz;
use crate::app::contact::reference::labels;
use sha2::{Digest, Sha256};

fn zone() -> Tz {
    std::env::var("TZ").ok().and_then(|tz| tz.trim().parse().ok()).unwrap_or(chrono_tz::UTC)
}

fn compact(value: &str) -> String {
    value.replace('|', "/").replace(']', ")").split_whitespace().collect::<Vec<_>>().join(" ")
}

// Preserve the Python display convention without confusing escaped or long IDs.
fn identity(value: &str) -> String {
    let label = compact(value);
    if label == value && label.chars().count() <= 64 {
        return label;
    }
    let digest = hex::encode(Sha256::digest(value.as_bytes()));
    format!("{}…#{}", label.chars().take(47).collect::<String>(), &digest[..12])
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Audience {
    Internal,
    External,
}

#[derive(FromRow, Default)]
#[sqlx(default)]
struct Sender {
    created_at: DateTime<Utc>,
    name: Option<String>,
    external: Option<String>,
    agent: Option<i32>,
    user_id: Option<i32>,
    ai: Option<bool>,
    owner: Option<i32>,
    contact_label: Option<String>,
    contact_id: Option<Uuid>,
    locator: Option<String>,
    attachments: Option<Value>,
    resources: Option<Value>,
}

impl Sender {
    fn render(&self, message: &mut PromptMessage, zone: Tz, chars: Option<usize>) {
        if message.role == PromptRole::Assistant {
            crate::app::harness::inference::strip_history_headers(&mut message.content);
        }
        let mut body = message.content.trim().to_owned();
        if let (Some(room), Some(Value::Array(files))) = (&self.locator, &self.attachments) {
            let room = super::super::native_history::encode_locator(room);
            for file in files {
                let Some(id) = file["id"].as_str() else { continue };
                let name = file["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("file");
                if !body.is_empty() {
                    body.push('\n');
                }
                body.push_str(&format!("[file: {name}] chat://{room}/{id}"));
            }
        }
        if let Some(Value::Array(resources)) = &self.resources {
            for uri in resources.iter().filter_map(Value::as_str) {
                if !uri.is_empty() && !body.contains(uri) {
                    if !body.is_empty() {
                        body.push('\n');
                    }
                    body.push_str("[file] ");
                    body.push_str(uri);
                }
            }
        }
        if let Some(limit) = chars && let Some((end, _)) = body.char_indices().nth(limit) {
            body.truncate(end);
        }
        if body.is_empty() {
            return;
        }
        let mut author = if self.user_id.is_some() {
            self.name.as_deref().map(compact).filter(|name| !name.is_empty())
                .or_else(|| self.contact_label.as_deref().map(compact)).unwrap_or_else(|| "User".into())
        } else if let Some(label) = &self.contact_label {
            let mut name: String = compact(label).chars().take(128).collect();
            if name.is_empty() {
                name.push_str("Interlocutor");
            }
            if let Some(id) = self.contact_id {
                name.push_str(&format!(" (contact:{id})"));
            }
            name
        } else {
            compact(self.name.as_deref().filter(|n| !n.is_empty()).unwrap_or("unknown"))
                .chars().take(64).collect()
        };
        let mut ids = Vec::new();
        if let Some(id) = self.user_id {
            ids.push(format!("user:{id}"));
            if let Some(contact) = self.contact_id {
                ids.push(format!("contact:{contact}"));
            }
        }
        if let Some(id) = self.agent {
            ids.push(format!("agent:{id}"));
        }
        if self.contact_label.is_none() && let Some(id) = &self.external {
            ids.push(format!("id:{}", identity(id)));
        }
        if !ids.is_empty() {
            author.push_str(&format!(" ({})", ids.join("; ")));
        }
        let kind = if message.role == PromptRole::Assistant || self.agent.is_some() || self.ai == Some(true) {
            "AI"
        } else if self.ai == Some(false) || message.role == PromptRole::User {
            "human"
        } else {
            "unknown"
        };
        let date = if self.created_at.timestamp() > 0 {
            self.created_at.with_timezone(&zone).format("%Y-%m-%dT%H:%M%:z | ").to_string()
        } else {
            String::new()
        };
        if !date.is_empty() || self.name.is_some() || !ids.is_empty() || self.contact_label.is_some() {
            message.content = format!("[{date}{author} | {kind}] {body}");
        } else {
            message.content = body;
        }
    }
}

/// Resolve registered human names from the account linked to the recorded sender.
/// Old rows may lack a snapshot, in which case use the recorded sender, never the recipient.
pub(crate) async fn attributed(
    db: &mut Tx<'_>,
    room: Uuid,
    entries: Vec<(Uuid, PromptMessage)>,
    chars: Option<usize>,
    audience: Audience,
) -> Result<Vec<PromptMessage>, sqlx::Error> {
    let (ids, mut messages): (Vec<_>, Vec<_>) = entries.into_iter().unzip();
    if messages.is_empty() {
        return Ok(messages);
    }
    let query = match audience {
        Audience::External =>
        "SELECT m.created_at
         FROM unnest($1::uuid[]) WITH ORDINALITY AS selected(id,position)
         JOIN public.messenger_messages m ON m.id=selected.id AND m.messenger_room_id=$2
         ORDER BY selected.position",
        Audience::Internal =>
        "SELECT m.created_at, c.agent_id AS owner, r.external_id AS locator,
                CASE WHEN m.direction='outbound' THEN coalesce(nullif(m.metadata->>'sender_display_name',''),'Agent')
                     WHEN profile.id IS NOT NULL THEN profile.display_name
                     WHEN u.is_ai THEN coalesce(m.metadata->>'sender_display_name',u.display_name) END AS name,
                CASE WHEN m.direction='inbound' AND u.is_ai THEN u.external_id END AS external,
                coalesce(u.agent_id, CASE WHEN m.direction='outbound' THEN c.agent_id END) AS agent,
                u.is_ai AS ai,
                profile.id AS user_id,
                CASE WHEN m.direction='inbound' THEN m.contact_memory_item_id END AS contact_id,
                (SELECT jsonb_agg(jsonb_build_object('id', f.id, 'name', coalesce(stored.name,f.name))
                                  ORDER BY a.position)
                 FROM public.messenger_message_files a
                 JOIN public.messenger_files f ON f.id=a.file_id AND f.connection_id=m.connection_id AND f.deleted_at IS NULL
                 JOIN public.file_agent_access rights ON rights.file_id=f.id AND rights.agent_id=c.agent_id AND rights.in_chat
                 LEFT JOIN public.files stored ON stored.id=f.id AND stored.deleted_at IS NULL AND stored.purged_at IS NULL
                 WHERE a.message_id=m.id) AS attachments,
                CASE WHEN m.direction='inbound' THEN m.metadata->'resource_uris' END AS resources
         FROM unnest($1::uuid[]) WITH ORDINALITY AS selected(id,position)
         JOIN public.messenger_messages m ON m.id=selected.id AND m.messenger_room_id=$2
         JOIN public.messenger_rooms r ON r.id=m.messenger_room_id
         JOIN public.connections c ON c.id=r.connection_id
         LEFT JOIN public.messenger_users u ON u.id=coalesce(m.sender_messenger_user_id,
             CASE WHEN m.direction='inbound' THEN m.messenger_user_id END) AND u.service_id=m.service_id
         LEFT JOIN public.users profile ON m.direction='inbound' AND NOT u.is_ai
             AND profile.id=u.galaris_user_id AND u.external_id='user:'||profile.id::text
         ORDER BY selected.position",
    };
    let mut senders = sqlx::query_as::<_, Sender>(query).bind(ids).bind(room).fetch_all(&mut **db).await?;
    if senders.len() != messages.len() {
        return Err(sqlx::Error::RowNotFound);
    }
    if let Some(owner) = senders.first().and_then(|row| row.owner) {
        let ids = senders.iter().filter_map(|row| row.contact_id).collect::<Vec<_>>();
        let names = labels(db, owner, &ids).await?;
        for row in &mut senders {
            if row.agent.is_none() && row.ai != Some(true) {
                row.contact_id = row.contact_id.filter(|id| names.contains_key(id));
                row.contact_label = row.contact_id.map(|id| names[&id].clone())
                    .or_else(|| row.user_id.is_none().then(|| "Interlocutor".into()));
            }
        }
    }
    let zone = zone();
    for (sender, message) in senders.iter().zip(&mut messages) {
        sender.render(message, zone, chars);
    }
    Ok(messages)
}

/// Use the journal instant rather than the worker clock so retries keep the
/// original temporal reference, including its local UTC offset.
pub(crate) async fn turn(
    db: &mut Tx<'_>,
    target: &super::Target,
    input: Uuid,
    has_history: bool,
    audience: Audience,
) -> Result<String, sqlx::Error> {
    let (at, language, contact, voice, location, profile) = sqlx::query_as::<_, (DateTime<Utc>, Option<String>, Option<Uuid>, bool, Option<String>, Option<String>)>(
        "SELECT created_at, metadata->>'language', contact_memory_item_id,
                coalesce(metadata ? 'voice_session_id', false),
                (SELECT value FROM public.params WHERE name='LOCALIZATION'),
                (SELECT coalesce(display_name, '') FROM public.users WHERE id=$3 AND id=requester_user_id)
         FROM public.messenger_messages WHERE id=$1 AND messenger_room_id=$2",
    ).bind(input).bind(target.room_id)
        .bind((audience == Audience::Internal).then_some(target.requester))
        .fetch_one(&mut **db).await?;
    let continuity = if voice {
        "two-way live audio call already in progress; reply to the caller's latest turn; the opening greeting has already been handled; the call remains open unless the caller signals that it is ending"
    } else if has_history {
        "ongoing text chat with prior messages"
    } else {
        "opening turn of a text chat"
    };
    let datetime = at.with_timezone(&zone()).format("%Y-%m-%dT%H:%M:%S%:z").to_string();
    let mut fields = vec![("datetime", datetime.as_str())];
    let mut sender = String::new();
    let user;
    if audience == Audience::Internal {
        if let Some(name) = profile {
            user = format!("{} (user:{})", compact(&name).replace(';', ","), target.requester);
            fields.push(("user", user.trim()));
        }
        if let Some(id) = contact && labels(db, target.agent_id, &[id]).await?.contains_key(&id) {
            sender = id.to_string();
        }
        fields.extend([
            ("location", location.as_deref().unwrap_or_default()),
            ("language", language.as_deref().unwrap_or_default()),
            ("channel", "internal"),
            ("room", target.locator.as_str()),
            ("sender", sender.as_str()),
        ]);
    }
    fields.push(("continuity", continuity));
    let values = fields.into_iter().filter(|(_, value)| !value.trim().is_empty())
        .map(|(key, value)| format!("{key}={}", value.split_whitespace().collect::<Vec<_>>().join(" ")))
        .collect::<Vec<_>>().join("; ");
    let title = if voice { "Call context" } else { "Turn context" };
    Ok(format!("\n\n## {title}\n\n{values}"))
}

#[cfg(test)]
#[path = "../tests/native_input/context.rs"]
mod tests;
