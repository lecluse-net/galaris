//! Telegram protocol parsing and authorization; no application admission here.

use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::{Value, json};

use super::polling::Error;
use crate::app::messenger::external_ingress::push::ReceivedFile;

#[derive(Clone, Deserialize)]
pub(crate) struct BotIdentity {
    id: i64,
    first_name: String,
    last_name: Option<String>,
    username: Option<String>,
    is_bot: bool,
    language_code: Option<String>,
    is_premium: Option<bool>,
}

impl BotIdentity {
    pub(super) fn id(&self) -> i64 {
        self.id
    }

    pub(super) fn verified_bot(&self) -> bool {
        self.is_bot && self.id > 0
    }

    pub(super) fn diagnostic(&self) -> (String, String) {
        let detail = match self.username.as_deref().filter(|name| !name.is_empty()) {
            Some(username) => format!("@{username}"),
            None => self.name(),
        };
        (self.id.to_string(), detail)
    }

    fn name(&self) -> String {
        match self.last_name.as_deref().filter(|name| !name.is_empty()) {
            Some(last) => format!("{} {last}", self.first_name),
            None => self.first_name.clone(),
        }
    }

    fn profile(&self) -> Value {
        let mut profile = json!({"first_name": self.first_name, "is_bot": self.is_bot});
        for (key, value) in [
            (
                "last_name",
                self.last_name.as_ref().map(|value| json!(value)),
            ),
            ("username", self.username.as_ref().map(|value| json!(value))),
            (
                "language_code",
                self.language_code.as_ref().map(|value| json!(value)),
            ),
            ("is_premium", self.is_premium.map(|value| json!(value))),
        ] {
            if let Some(value) = value {
                profile[key] = value;
            }
        }
        profile
    }
}

#[derive(Deserialize)]
struct Chat {
    id: i64,
    #[serde(rename = "type")]
    kind: String,
    title: Option<String>,
    first_name: Option<String>,
    last_name: Option<String>,
    username: Option<String>,
}

impl Chat {
    fn label(&self) -> String {
        if let Some(title) = self.title.as_deref().filter(|value| !value.is_empty()) {
            return title.to_owned();
        }
        let names = [self.first_name.as_deref(), self.last_name.as_deref()]
            .into_iter()
            .flatten()
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>();
        if !names.is_empty() {
            return names.join(" ");
        }
        self.username
            .as_ref()
            .filter(|value| !value.is_empty())
            .cloned()
            .unwrap_or_else(|| self.id.to_string())
    }
}

#[derive(Deserialize)]
struct Reply {
    message_id: i64,
    #[serde(rename = "from")]
    sender: Option<BotIdentity>,
}

#[derive(Deserialize)]
struct File {
    #[serde(default)]
    file_id: String,
    #[serde(default)]
    file_unique_id: String,
    file_size: Option<u64>,
    file_name: Option<String>,
    mime_type: Option<String>,
}

#[derive(Deserialize)]
struct Message {
    message_id: i64,
    date: i64,
    chat: Chat,
    #[serde(rename = "from")]
    sender: Option<BotIdentity>,
    text: Option<String>,
    caption: Option<String>,
    reply_to_message: Option<Reply>,
    media_group_id: Option<String>,
    #[serde(default)]
    photo: Vec<File>,
    document: Option<File>,
    audio: Option<File>,
    voice: Option<File>,
    video: Option<File>,
}

impl Message {
    fn text(&self) -> &str {
        self.text
            .as_deref()
            .filter(|value| !value.is_empty())
            .or(self.caption.as_deref())
            .unwrap_or_default()
    }

    fn album(&self) -> Option<(i64, i64, &str)> {
        Some((
            self.chat.id,
            self.sender.as_ref()?.id,
            self.media_group_id.as_deref()?,
        ))
        .filter(|(_, _, id)| !id.is_empty())
    }
}

#[derive(Deserialize)]
pub(super) struct Update {
    pub(super) update_id: i64,
    message: Option<Message>,
    edited_message: Option<Message>,
}

impl Update {
    fn message(&self) -> Option<&Message> {
        self.message.as_ref().or(self.edited_message.as_ref())
    }

    pub(super) fn has_album(&self) -> bool {
        self.message().and_then(Message::album).is_some()
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct Policy {
    users: BTreeSet<i64>,
    chats: BTreeSet<i64>,
    require_group_mention: bool,
    max_age_seconds: u64,
    max_file_bytes: u64,
}

impl Policy {
    pub(crate) fn new(
        users: &str,
        chats: &str,
        require_group_mention: bool,
        max_age_seconds: u64,
        max_file_bytes: u64,
    ) -> Result<Self, Error> {
        Ok(Self {
            users: id_set(users)?,
            chats: id_set(chats)?,
            require_group_mention,
            max_age_seconds,
            max_file_bytes,
        })
    }

    fn authorized(&self, message: &Message, sender: &BotIdentity, bot: &BotIdentity) -> bool {
        if sender.is_bot || sender.id == bot.id || sender.id <= 0 || message.chat.id == 0 {
            return false;
        }
        let restricted = !self.users.is_empty() || !self.chats.is_empty();
        if message.chat.kind == "private" {
            return !restricted
                || self.users.contains(&sender.id)
                || self.chats.contains(&message.chat.id);
        }
        matches!(message.chat.kind.as_str(), "group" | "supergroup")
            && self.allowed_group(message.chat.id, sender.id, directed_at(message, bot))
    }

    pub(super) fn allowed_group(&self, chat: i64, sender: i64, directed: bool) -> bool {
        let restricted = !self.users.is_empty() || !self.chats.is_empty();
        chat != 0
            && sender > 0
            && (!restricted || self.chats.contains(&chat))
            && (self.users.is_empty() || self.users.contains(&sender))
            && (!self.require_group_mention || directed)
    }

    pub(super) fn allowed_target(&self, room: i64) -> bool {
        (self.users.is_empty() && self.chats.is_empty())
            || self.users.contains(&room)
            || self.chats.contains(&room)
    }
}

fn directed_at(message: &Message, bot: &BotIdentity) -> bool {
    message
        .reply_to_message
        .as_ref()
        .and_then(|reply| reply.sender.as_ref())
        .is_some_and(|author| author.id == bot.id)
        || bot
            .username
            .as_deref()
            .is_some_and(|username| mentions(message.text(), username).next().is_some())
}

fn id_set(raw: &str) -> Result<BTreeSet<i64>, Error> {
    raw.split(|character: char| character.is_whitespace() || matches!(character, ',' | ';'))
        .filter(|piece| !piece.is_empty())
        .map(|piece| piece.parse::<i64>().map_err(|_| Error::Configuration))
        .collect()
}

fn word(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

fn mentions<'a>(text: &'a str, username: &'a str) -> impl Iterator<Item = (usize, usize)> + 'a {
    text.match_indices('@').filter_map(move |(start, _)| {
        if username.is_empty() || text[..start].chars().next_back().is_some_and(word) {
            return None;
        }
        let end = start + 1 + username.len();
        let name = text.get(start + 1..end)?;
        (name.eq_ignore_ascii_case(username) && !text[end..].chars().next().is_some_and(word))
            .then_some((start, end))
    })
}

fn strip_mention(text: &str, username: Option<&str>) -> String {
    let Some(username) = username.filter(|value| !value.is_empty()) else {
        return text.to_owned();
    };
    let mut result = String::new();
    let mut consumed = 0;
    for (start, end) in mentions(text, username) {
        result.push_str(&text[consumed..start]);
        consumed = end + usize::from(text[end..].starts_with([':', ',']));
    }
    result.push_str(&text[consumed..]);
    result.trim().to_owned()
}

/// A provider observation, not an accepted conversation or Work. The
/// connection, service and Agent identities are assigned by the journal port.
#[derive(Debug, PartialEq)]
pub(crate) struct Incoming {
    pub(crate) remote_message_id: String,
    pub(crate) room_id: String,
    pub(crate) room_label: String,
    pub(crate) direct: bool,
    pub(crate) directed: bool,
    pub(crate) omitted_attachment: bool,
    pub(crate) sender_id: String,
    pub(crate) sender_name: String,
    pub(crate) sender_profile: Value,
    pub(crate) recipient_id: String,
    pub(crate) recipient_name: String,
    pub(crate) text: String,
    pub(crate) reply_to: Option<String>,
    pub(crate) timestamp: i64,
    pub(crate) files: Vec<ReceivedFile>,
}

fn safe_name(value: &str) -> bool {
    !matches!(value.trim(), "" | "." | "..")
        && !value.contains(['/', '\\'])
        && !value.chars().any(char::is_control)
}

fn attachment(
    file: &File,
    prefix: &str,
    suffix: &str,
    fallback_mime: &str,
    kind: Option<&'static str>,
    use_name: bool,
) -> Option<ReceivedFile> {
    if !safe_name(&file.file_id) || file.file_id.contains(':') || file.file_id.chars().count() > 512 {
        return None;
    }
    let mime = file
        .mime_type
        .as_deref()
        .filter(|value| {
            value.contains('/') && !value.chars().any(char::is_control)
        })
        .unwrap_or(fallback_mime);
    let kind = kind.unwrap_or_else(|| match mime.split('/').next() {
        Some("image") => "image",
        Some("audio") => "audio",
        Some("video") => "video",
        _ => "document",
    });
    let name = match file.file_name.as_deref() {
        Some(name) if use_name && safe_name(name) => name.to_owned(),
        _ if safe_name(&file.file_unique_id) => format!("{prefix}-{}{suffix}", file.file_unique_id),
        _ => format!("{prefix}{suffix}"),
    };
    Some(ReceivedFile {
        id: file.file_id.clone(),
        name,
        mime: mime.to_owned(),
        size: file.file_size.map(i64::try_from).transpose().ok()?,
        url: None,
        kind,
    })
}

fn files(message: &Message) -> impl Iterator<Item = ReceivedFile> {
    [
        (
            message.photo.last(),
            "photo",
            ".jpg",
            "image/jpeg",
            Some("image"),
            false,
        ),
        (
            message.document.as_ref(),
            "document",
            "",
            "application/octet-stream",
            None,
            true,
        ),
        (
            message.audio.as_ref(),
            "audio",
            "",
            "audio/mpeg",
            Some("audio"),
            true,
        ),
        (
            message.voice.as_ref(),
            "voice",
            ".ogg",
            "audio/ogg",
            Some("audio"),
            false,
        ),
        (
            message.video.as_ref(),
            "video",
            ".mp4",
            "video/mp4",
            Some("video"),
            true,
        ),
    ]
    .into_iter()
    .filter_map(|(file, prefix, suffix, mime, kind, use_name)| {
        attachment(file?, prefix, suffix, mime, kind, use_name)
    })
}

pub(super) fn groups(updates: &[Update]) -> impl Iterator<Item = &[Update]> {
    updates.chunk_by(|first, second| {
        let album = first.message().and_then(Message::album);
        album.is_some() && album == second.message().and_then(Message::album)
    })
}

pub(super) fn observe(
    batch: &[Update],
    bot: &BotIdentity,
    policy: &Policy,
    now: i64,
) -> Option<Incoming> {
    let messages: Vec<_> = batch.iter().filter_map(Update::message).collect();
    let primary = messages
        .iter()
        .copied()
        .find(|item| !item.text().is_empty())
        .or_else(|| messages.first().copied())?;
    let sender = primary.sender.as_ref()?;
    if !policy.authorized(primary, sender, bot)
        || primary.message_id <= 0
        || primary.date <= 0
        || (policy.max_age_seconds > 0
            && now.saturating_sub(primary.date).max(0) as u64 > policy.max_age_seconds)
    {
        return None;
    }
    let text = strip_mention(primary.text(), bot.username.as_deref());
    let files: Vec<_> = messages
        .into_iter()
        .flat_map(files)
        .filter(|file| file.size.is_none_or(|size| size as u64 <= policy.max_file_bytes))
        .collect();
    if files.is_empty() && text.trim().is_empty() {
        return None;
    }
    let room_id = primary.chat.id.to_string();
    let reply_to = primary
        .reply_to_message
        .as_ref()
        .filter(|reply| reply.message_id > 0)
        .map(|reply| format!("{room_id}:{}", reply.message_id));
    Some(Incoming {
        remote_message_id: format!("{room_id}:{}", primary.message_id),
        room_label: primary.chat.label(),
        room_id,
        direct: primary.chat.kind == "private",
        directed: directed_at(primary, bot),
        omitted_attachment: files.is_empty() && primary.text.as_deref().is_none_or(str::is_empty),
        sender_id: sender.id.to_string(),
        sender_name: sender.name(),
        sender_profile: sender.profile(),
        recipient_id: bot.id.to_string(),
        recipient_name: bot.name(),
        text,
        reply_to,
        timestamp: primary.date,
        files,
    })
}
