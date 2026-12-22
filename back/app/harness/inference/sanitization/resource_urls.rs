use std::sync::LazyLock;

use url::{Position, Url};
use uuid::Uuid;

use super::Edit;
use crate::core::editorial::fragment::valid_resource_uri;

static ORIGIN: LazyLock<Option<Url>> = LazyLock::new(|| {
    let host = std::env::var("APP_HOST").unwrap_or_else(|_| "http://localhost:8484".into());
    let url = Url::parse(&host).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    Url::parse(&url.origin().ascii_serialization()).ok()
});

// The file browser accepts up to 4096 characters, possibly percent-encoded.
const MAX_URL_BYTES: usize = 16 * 1024;
const DELIMITERS: &str = "<>\"'`()[]{}|*«»“”’";

pub(super) fn recognize(input: &str, previous: Option<char>, complete: bool) -> Option<Edit> {
    if !matches!(input.as_bytes().first(), Some(b'h' | b'H' | b'/'))
        || previous.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '/' | '=' | '?' | '&'))
    {
        return None;
    }
    let origin = ORIGIN.as_ref()?;
    // A root-relative link must start a new token. Never rewrite a path
    // inside an external URL, including its query or fragment.
    let local = &origin[..Position::BeforePath];
    let prefix = if input.starts_with('/') {
        if previous.is_some_and(|c| !c.is_whitespace() && !"<\"'`([{|*«“".contains(c)) {
            return None;
        }
        if input.starts_with("//") {
            &local[origin.scheme().len() + 1..]
        } else {
            "/"
        }
    } else {
        local
    };
    let shared = input.len().min(prefix.len());
    if !input.as_bytes()[..shared].eq_ignore_ascii_case(&prefix.as_bytes()[..shared]) {
        return None;
    }
    if input.len() < prefix.len() {
        return (!complete).then_some(Edit::Pending);
    }
    let limit = input.floor_char_boundary(input.len().min(MAX_URL_BYTES + 1));
    let end = input
        .get(prefix.len()..limit)?
        .find(|c: char| c.is_whitespace() || DELIMITERS.contains(c))
        .map_or(input.len(), |i| prefix.len() + i);
    if end > MAX_URL_BYTES {
        return None;
    }
    if end == input.len() && !complete {
        return Some(Edit::Pending);
    }
    let candidate = input[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', '…']);
    if candidate.contains('\\') {
        return None;
    }
    let url = origin.join(candidate).ok()?;
    if url.fragment().is_some() || &url[..Position::BeforePath] != local {
        return None;
    }
    Some(Edit::Replace {
        bytes: candidate.len(),
        with: resource_uri(&url)?,
    })
}

fn resource_uri(url: &Url) -> Option<String> {
    let path = url.path().strip_suffix('/').unwrap_or(url.path());
    let mut params = url.query_pairs();
    if path == "/files" {
        let mut uris = params.filter(|(key, _)| key == "uri" || key == "amp;uri");
        let uri = uris.next()?.1;
        // Decode the wrapper once. Escapes in the opaque locator belong to the service.
        return (uris.next().is_none() && uri.len() <= 4096 && valid_resource_uri(&uri))
            .then(|| uri.into_owned());
    }
    if matches!(path, "/documents" | "/memory/documents") {
        let (mut document, mut attachment) = (None, None);
        for (key, value) in params {
            match key.strip_prefix("amp;").unwrap_or(&key) {
                "document_id" if document.is_none() => document = Some(uuid(&value)?),
                "attachment_id" if attachment.is_none() => attachment = Some(uuid(&value)?),
                _ => return None,
            }
        }
        let document = document?;
        return Some(match attachment {
            Some(id) => format!("document://{document}/attachments/{id}"),
            None => format!("document://{document}"),
        });
    }
    if url.query().is_none() {
        if let Some(id) = path.strip_prefix("/documents/folders/") {
            return Some(format!("document://folders/{}/", uuid(id)?));
        }
        if let Some(id) = path.strip_prefix("/topic/") {
            return Some(format!("galaris://topic/{}", uuid(id)?));
        }
        if let Some(id) = path.strip_prefix("/project/") {
            return Some(format!("galaris://task/{}", number(id)?));
        }
        if let Some(id) = path.strip_prefix("/process/internal/run/") {
            return Some(format!("galaris://processes/runs/{}", uuid(id)?));
        }
        let code = path.strip_prefix("/process/internal/")?;
        return (code.len() <= 255
            && code.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && code
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c)))
        .then(|| format!("galaris://processes/{code}"));
    }
    let (key, value) = params.next()?;
    if params.next().is_some() {
        return None;
    }
    let kind = match (path, key.as_ref()) {
        ("/work", "work_id") => "work",
        ("/work", "round_id") => "text",
        ("/work", "voice_turn_id") => "voice",
        ("/work", "voice_session_id") => "voice_session",
        ("/chat", "room") => "room",
        ("/goal", "goal_id") => "goal",
        ("/memory/contacts", "contact_id") => "contact",
        ("/memory", "item_id") => return Some(format!("memory://{}", uuid(&value)?)),
        ("/agent", "agent_id") => return Some(format!("galaris://agent/{}", number(&value)?)),
        ("/calendar", "calendar_id") => {
            return Some(format!("galaris://calendar/{}", number(&value)?));
        }
        ("/project", "project_id") => {
            return Some(format!("galaris://project/{}", number(&value)?));
        }
        _ => return None,
    };
    Some(format!("galaris://{kind}/{}", uuid(&value)?))
}

fn uuid(value: &str) -> Option<Uuid> {
    let id = Uuid::parse_str(value).ok()?;
    id.to_string().eq_ignore_ascii_case(value).then_some(id)
}

fn number(value: &str) -> Option<i32> {
    let n = value.parse::<i32>().ok()?;
    (n > 0 && n.to_string() == value).then_some(n)
}
