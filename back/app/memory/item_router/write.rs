//! Manual input, separate from the server-owned origin and access state.
use super::super::items::{Body, Fields, Head, Source};
use super::*;
use crate::core::editorial::fragment::escape_text;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use chrono::{DateTime, Utc};

type Options = BTreeMap<String, Value>;

fn string<'a>(value: &'a str, size: usize) -> Result<&'a str, ApiError> {
    if value.contains('\0') || value.chars().count() > size {
        return Err(invalid("Memory field is outside its storage format."));
    }
    Ok(value)
}

fn date(
    input: Option<&Value>,
    current: Option<DateTime<Utc>>,
) -> Result<Option<DateTime<Utc>>, ApiError> {
    input.map_or(Ok(current), |v| {
        serde_json::from_value(v.clone()).map_err(|_| invalid("Invalid Memory validity date."))
    })
}

fn owned(key: &str) -> bool {
    matches!(
        key,
        "creation_command"
            | "process_code"
            | "document_attachments"
            | "retained_document_attachments"
            | "content_images"
            | "atomic_fact"
            | "memory_filename"
            | "evidence_validator"
            | "source_evidence"
            | "memory_role"
            | "managed_projection"
            | "catalogue_manual_content"
            | "catalogue_manual_title"
            | "catalogue_ref"
            | "catalogue_editable"
            | "contact_item_id"
            | "topic_item_id"
            | "html_text_version"
            | "process_run_id"
            | "process_definition_id"
            | "goal_id"
            | "merged_into"
            | "merged_contact_item_ids"
    )
}

fn metadata(options: &Options, current: Option<&Head>) -> Result<Value, ApiError> {
    let previous = current.map(|h| &h.metadata);
    let mut metadata = match options.get("metadata") {
        Some(value) if !value.is_null() => {
            let mut fields = value
                .as_object()
                .cloned()
                .ok_or_else(|| invalid("Invalid Memory metadata."))?;
            for (name, value) in &fields {
                if owned(name) && previous.and_then(|m| m.get(name)) != Some(value) {
                    return Err(forbidden());
                }
            }
            if let Some(previous) = previous.and_then(Value::as_object) {
                for (name, value) in previous {
                    if owned(name) {
                        fields.insert(name.clone(), value.clone());
                    }
                }
            }
            Value::Object(fields)
        }
        _ => previous.cloned().unwrap_or_else(|| json!({})),
    };
    if !metadata.is_object() {
        return Err(invalid("Invalid Memory metadata."));
    }
    if let Some(value) = options.get("filename") {
        if value.is_null() {
            if let Some(fields) = metadata.as_object_mut() {
                fields.remove("memory_filename");
            }
        } else {
            let name = value
                .as_str()
                .ok_or_else(|| invalid("Invalid Memory filename."))?;
            metadata["memory_filename"] = json!(string(name, 500)?);
        }
    }
    Ok(metadata)
}

fn optional_text<'a>(value: Option<&'a Value>, max: usize) -> Result<Option<&'a str>, ApiError> {
    value
        .filter(|v| !v.is_null())
        .map(|v| {
            let text = v
                .as_str()
                .ok_or_else(|| invalid("Invalid Memory property."))?;
            string(text, max)
        })
        .transpose()
}

fn fields(
    options: &Options,
    current: Option<&Head>,
    media_type: Option<&str>,
    body: bool,
) -> Result<Fields, ApiError> {
    for (name, value) in options {
        match name.as_str() {
            "node_kind" if current.is_none() && value == "memory" => {}
            "document_format" if value == "text" => {}
            "visibility" if value.is_null() || value == "private" => {}
            "visibility" => return Err(invalid("Personal memories are private.")),
            "provider_code"
                if value.is_null()
                    || value.as_str().is_some_and(|code| {
                        code.is_empty() || code.trim().eq_ignore_ascii_case("native")
                    }) => {}
            "provider_code" => return Err(invalid("Unknown Memory storage provider.")),
            "title" | "read_only" if current.is_some() => {}
            "source" if current.is_none() => {}
            "content_type" | "filename" | "metadata" | "temporal" | "valid_from"
            | "valid_until" => {}
            _ => return Err(invalid("Unknown Memory property.")),
        }
    }
    let source = options
        .get("source")
        .filter(|v| !v.is_null())
        .map(|v| {
            serde_json::from_value::<Source>(v.clone())
                .map_err(|_| invalid("Invalid Memory source."))
        })
        .transpose()?;
    if let Some(source) = &source {
        if string(&source.source_kind, 80)?.is_empty()
            || string(&source.source_ref, 1024)?.is_empty()
            || !source.metadata.is_object()
        {
            return Err(invalid("Invalid Memory source."));
        }
    }
    let title = optional_text(options.get("title"), 500)?;
    let content_type = optional_text(options.get("content_type"), 50)?
        .or_else(|| current.map(|h| h.content_type.as_str()))
        .unwrap_or("text");
    let media_type = string(
        media_type
            .or_else(|| current.map(|h| h.media_type.as_str()))
            .unwrap_or(if content_type == "text" {
                "text/markdown"
            } else {
                "application/octet-stream"
            }),
        255,
    )?;
    if let Some(h) = current {
        if !body && (content_type != h.content_type || media_type != h.media_type) {
            return Err(invalid("A change of content format requires a payload."));
        }
        if !h.catalogue && title.is_some_and(|s| s != h.title) {
            return Err(invalid(
                "A personal memory derives its title from its content.",
            ));
        }
        if body && h.provider_code != "native" {
            return Err(invalid("Unknown Memory storage provider."));
        }
    }
    let read_only = options
        .get("read_only")
        .filter(|v| !v.is_null())
        .map(|v| {
            v.as_bool()
                .ok_or_else(|| invalid("Invalid read-only state."))
        })
        .transpose()?;
    Ok(Fields {
        media_type: media_type.to_owned(),
        content_type: content_type.to_owned(),
        metadata: metadata(options, current)?,
        title: title
            .filter(|_| current.is_some_and(|h| h.catalogue))
            .map(str::to_owned),
        valid_from: date(
            options.get("valid_from"),
            current.and_then(|h| h.valid_from),
        )?,
        valid_until: date(
            options.get("valid_until"),
            current.and_then(|h| h.valid_until),
        )?,
        read_only,
        source,
        body: if body { Body::Inline } else { Body::Unchanged },
    })
}

fn keywords(words: Option<&[String]>) -> Result<Option<Vec<String>>, ApiError> {
    words
        .map(|words| {
            let mut normalized = Vec::new();
            let mut seen = HashSet::new();
            for word in words {
                check_text(word)?;
                let word = strip(word);
                if !word.is_empty()
                    && seen.insert(word.chars().default_case_fold().collect::<String>())
                {
                    normalized.push(word.to_owned());
                }
            }
            Ok(normalized)
        })
        .transpose()
}

fn check_text(value: &str) -> Result<(), ApiError> {
    if value.contains('\0') {
        return Err(invalid("Memory text cannot contain a NUL character."));
    }
    if !safe_text(value) {
        return Err(invalid(
            "Memory content contains credential-like material. Redact it before storing.",
        ));
    }
    Ok(())
}

pub(super) fn prepare(
    payload: Option<&Payload>,
    mut fields: Fields,
    title: Option<&str>,
    words: Option<&[String]>,
) -> Result<Draft, ApiError> {
    if let Some(title) = title {
        check_text(string(title, 500)?)?;
    }
    let keywords = keywords(words)?;
    let Some(payload) = payload else {
        return Ok(Draft {
            fields,
            keywords,
            ..Default::default()
        });
    };
    let bytes = payload.decode()?;
    let mime = fields
        .media_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let (html, visible) = if fields.content_type == "text" || mime.starts_with("text/") {
        let text =
            std::str::from_utf8(&bytes).map_err(|_| invalid("Memory text must be UTF-8."))?;
        check_text(text)?;
        if fields.content_type == "text"
            && matches!(mime.as_str(), "text/markdown" | "text/plain" | "text/html")
        {
            let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
            let source = match mime.as_str() {
                "text/plain" => {
                    format!("<p>{}</p>", escape_text(&normalized).replace('\n', "<br>"))
                }
                "text/markdown" => crate::app::document::markdown_for_print(&normalized),
                _ => strip(&normalized).to_owned(),
            };
            let html = normalize_fragment(&source, Profile::RichText)
                .map_err(|_| invalid("Invalid Memory HTML."))?;
            let fragment = parse_fragment(&html, Profile::RichText)
                .map_err(|_| invalid("Invalid Memory HTML."))?;
            if !fragment
                .image_references()
                .map_err(|_| invalid("Invalid Memory image."))?
                .is_empty()
            {
                return Err(invalid("Images require an authorized document attachment."));
            }
            let visible = fragment
                .visible_text()
                .map_err(|_| invalid("Invalid Memory text."))?;
            if visible.trim().is_empty() {
                return Err(invalid("Memory text is required."));
            }
            fields.media_type = "text/html".to_owned();
            check_text(&html)?;
            check_text(&visible)?;
            (html, visible)
        } else {
            (text.to_owned(), text.to_owned())
        }
    } else {
        fields.body = Body::Binary {
            id: Uuid::new_v4(),
            bytes: bytes.into_owned(),
        };
        (String::new(), String::new())
    };
    Ok(Draft {
        html,
        visible,
        keywords,
        temporal: None,
        fields,
    })
}

impl Payload {
    fn decode(&self) -> Result<std::borrow::Cow<'_, [u8]>, ApiError> {
        match (&self.text, &self.base64) {
            (Some(text), None) => Ok(std::borrow::Cow::Borrowed(text.as_bytes())),
            (None, Some(encoded)) => {
                let value: Vec<_> = encoded
                    .bytes()
                    .filter(|b| !b.is_ascii_whitespace())
                    .collect();
                STANDARD
                    .decode(&value)
                    .or_else(|_| STANDARD_NO_PAD.decode(&value))
                    .map(std::borrow::Cow::Owned)
                    .map_err(|_| invalid("Invalid base64 Memory payload."))
            }
            _ => Err(invalid(
                "Provide exactly one Memory payload, text or base64.",
            )),
        }
    }
}

pub(super) struct Input<'a> {
    pub payload: Option<&'a Payload>,
    pub media_type: Option<&'a str>,
    pub title: Option<&'a str>,
    pub keywords: Option<&'a [String]>,
    pub options: &'a Options,
}

impl Input<'_> {
    pub async fn check(
        &self,
        db: &mut sqlx::PgConnection,
        headers: &HeaderMap,
        current: Option<&Head>,
    ) -> Result<Draft, ApiError> {
        let fields = fields(
            self.options,
            current,
            self.media_type,
            self.payload.is_some(),
        )?;
        if self.payload.is_some()
            && (fields.editorial()
                || current.is_some_and(|h| h.media_type == "text/html" && h.content_type == "text"))
        {
            editorial_client(headers)?;
        }
        // Manual acquisition, like the historical service, masks credentials
        // before any normalization, embedding, deduplication or journaling.
        // Never silently rewrite an existing note or persist a private key.
        let masked = if current.is_none()
            && fields.content_type == "text"
            && let Some(raw) = self.payload
        {
            let bytes = raw.decode()?;
            let text =
                std::str::from_utf8(&bytes).map_err(|_| invalid("Memory text must be UTF-8."))?;
            if !safe_text(text) {
                let text = crate::core::editorial::redact_secrets(text)
                    .ok_or_else(|| invalid("Private keys cannot be stored in a memory."))?;
                Some(Payload {
                    text: Some(text),
                    base64: None,
                })
            } else {
                None
            }
        } else {
            None
        };
        let payload = masked.as_ref().or(self.payload);
        let mut draft = prepare(payload, fields, self.title, self.keywords)?;
        draft.temporal = temporal(
            self.options.get("temporal"),
            current.and_then(|h| h.temporal.as_ref()),
        )?;
        let decoded = if matches!(draft.fields.body, Body::Binary { .. }) {
            None
        } else {
            payload.map(Payload::decode).transpose()?
        };
        let mut values = vec![self.title.unwrap_or_default(), &draft.html, &draft.visible];
        if let Some(text) = decoded.as_deref().and_then(|b| std::str::from_utf8(b).ok()) {
            values.push(text);
        }
        if let Some(words) = self.keywords {
            values.extend(words.iter().map(String::as_str));
        }
        let mut stack = self
            .options
            .iter()
            .filter(|(k, _)| matches!(k.as_str(), "metadata" | "source" | "filename" | "title"))
            .map(|(_, v)| v)
            .collect::<Vec<_>>();
        while let Some(value) = stack.pop() {
            match value {
                Value::String(s) => values.push(s),
                Value::Array(values) => stack.extend(values),
                Value::Object(map) => {
                    for (name, value) in map {
                        if !safe_text(&format!("{name}: {}", value.as_str().unwrap_or_default())) {
                            return Err(invalid(
                                "Private credentials cannot be stored in a memory.",
                            ));
                        }
                        stack.push(value);
                    }
                }
                _ => {}
            }
        }
        static ADDRESS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"[^\s<>@]+@[^\s<>@]+").expect("literal address pattern")
        });
        for value in &values {
            check_text(value)?;
        }
        if values.iter().any(|field| ADDRESS.is_match(field))
            || crate::app::contact::acquisition::contains_coordinates(db, &values).await?
        {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Contact coordinates belong in Contacts and cannot be copied into a personal memory.",
            ));
        }
        Ok(draft)
    }
}
