//! Standalone speech through the admitted, direct OpenAI speech contract.
//!
//! The historical editor endpoint checks existing inference envelopes but
//! does not reserve or price a TTS call. This owner does not create one.

use std::time::Duration;

use galaris_database::{Error, PgConnection, PgRow, Row, query, query_scalar};
use reqwest::{Client, Url, header, redirect::Policy};
use serde_json::{Value, json};
use tokio::sync::{Semaphore, SemaphorePermit};

pub const CHUNK_CHARS: usize = 2_000;
const MAX_AUDIO_BYTES: usize = 32 * 1024 * 1024;
/// At 24 kHz mono S16LE, 90 seconds is the longest buffered Voice response.
pub const MAX_VOICE_PCM_BYTES: usize = 90 * 24_000 * 2;
const OPENAI_TTS: &str = "gpt-4o-mini-tts";

// Personal editor and Chat requests share the same bounded MP3 capacity.
static BUFFERS: Semaphore = Semaphore::const_new(4);

pub async fn speech_buffer() -> Option<SemaphorePermit<'static>> {
    tokio::time::timeout(Duration::from_secs(30), BUFFERS.acquire())
        .await.ok()?.ok()
}

pub enum ChunkFault {
    Empty,
    Offset,
}

pub struct Chunk {
    pub text: String,
    pub offset: usize,
    pub done: bool,
}

/// Offsets belong to the display-text Unicode scalar sequence, not UTF-8 bytes.
/// Leave a table cell's ordinal space intact by replacing each tab with one LF.
pub fn chunk(visible: &str, offset: usize) -> Result<Chunk, ChunkFault> {
    let text = visible.replace('\t', "\n");
    if text.trim().is_empty() {
        return Err(ChunkFault::Empty);
    }
    let mut chars = text.char_indices().enumerate().skip(offset);
    let Some((_, (start, _))) = chars.next() else { return Err(ChunkFault::Offset) };
    let mut end = text.len();
    let mut next = offset + 1;
    let mut last_boundary = None;
    for (index, (pos, ch)) in chars {
        if index - offset == CHUNK_CHARS {
            end = pos;
            if let Some((ordinal, byte)) = last_boundary {
                next = ordinal;
                end = byte;
            }
            break;
        }
        next = index + 1;
        if index - offset >= CHUNK_CHARS / 2 && matches!(ch, '\n' | ' ') {
            last_boundary = Some((next, pos + 1));
        }
    }
    Ok(Chunk { text: text[start..end].trim().to_owned(), offset: next, done: end == text.len() })
}

/// Read the same exhausted envelopes as physical admission. Do not initialize
/// a window, mark it busy or attach a fabricated call to the editor request.
pub async fn budget_denial(db: &mut PgConnection, user: i32) -> Result<Option<Value>, Error> {
    let now: String = query_scalar("SELECT to_jsonb(clock_timestamp()) #>> '{}'").fetch_one(&mut *db).await?;
    let blocked: Value = query_scalar(include_str!("call_budget.sql"))
        .bind(user).bind(now).fetch_one(db).await?;
    let Some(windows) = blocked.as_array().filter(|windows| !windows.is_empty()) else { return Ok(None) };
    let periods = windows.iter().filter_map(|row| row["period"].as_str()).collect::<Vec<_>>();
    let resets_at = windows.iter().filter_map(|row| row["resets_at"].as_str()).max();
    let mut message = format!("Inference budget exhausted ({}).", periods.join(", "));
    if let Some(at) = resets_at {
        message.push_str(&format!(" Resets at {at}."));
    }
    Ok(Some(json!({"code":"inference_budget_exhausted", "message":message, "periods":periods, "resets_at":resets_at})))
}

#[derive(PartialEq, Eq)]
pub struct Voice {
    resource_id: i32,
    provider_id: i32,
    endpoint: String,
    encrypted_key: String,
}

pub enum Selection {
    Unavailable,
    Unsupported,
    Voice(Voice),
}

fn endpoint(base: &str) -> Option<String> {
    let url = Url::parse(base.trim()).ok()?;
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some()
        || url.path().trim_end_matches('/') != "/v1"
    {
        return None;
    }
    let official = url.scheme() == "https" && url.host_str() == Some("api.openai.com") && url.port().is_none();
    let loopback = url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"));
    (official || loopback).then(|| format!("{}/audio/speech", url.as_str().trim_end_matches('/')))
}

/// Only the authenticated person's configured TTS resource is considered.
/// No profile default, agent voice, override, or alternative provider is used.
pub async fn selection(db: &mut PgConnection, user: i32) -> Result<Selection, Error> {
    let sql = format!(
        "SELECT {VOICE_FIELDS} FROM public.user_llm_preferences v
         JOIN public.llms l ON l.id=v.voice_llm_id JOIN public.llm_providers p ON p.id=l.llm_provider_id
         WHERE v.user_id=$1 AND v.voice_mode='tts' AND v.voice_code IS NULL AND {LIVE_SPEECH}",
    );
    let Some(row) = query(&sql).bind(user).fetch_optional(db).await? else { return Ok(Selection::Unavailable) };
    voice_from_row(&row)
}

const VOICE_FIELDS: &str = "l.id, l.llm_name, l.resource_type, l.is_subscription, p.id AS provider_id,
    p.base_url, p.api_key, p.catalog_code, p.provider_type, p.user_id, p.oauth_credentials, p.configuration";
const LIVE_SPEECH: &str = r#"l.deleted_at IS NULL AND l.service_capabilities @> '["speech"]'::jsonb
    AND p.deleted_at IS NULL AND p.is_active"#;

/// Selected resources of already-authorized authors. The stored agent Voice
/// selector is authoritative, never a user's preference or an instance default.
pub async fn agent_selections(db: &mut PgConnection, agents: &[i32]) -> Result<Vec<(i32, Selection)>, Error> {
    if agents.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT a.id AS agent_id, {VOICE_FIELDS} FROM public.agents a
         JOIN public.llms l ON l.id::text=ltrim(substring(btrim(a.voice),5),'0')
         JOIN public.llm_providers p ON p.id=l.llm_provider_id
         WHERE a.id=ANY($1) AND a.deleted_at IS NULL AND btrim(a.voice) ~ '^tts:[0-9]+$'
             AND {LIVE_SPEECH}
         ORDER BY a.id",
    );
    query(&sql).bind(agents).fetch_all(db).await?.iter()
        .map(|row| Ok((row.try_get("agent_id")?, voice_from_row(row)?)))
        .collect()
}

fn voice_from_row(row: &PgRow) -> Result<Selection, Error> {
    if row.try_get::<Option<&str>, _>("catalog_code")? != Some("openai-api")
        || row.try_get::<&str, _>("provider_type")? != "openai_compatible"
        || row.try_get::<&str, _>("resource_type")? != "model"
        || row.try_get::<&str, _>("llm_name")? != OPENAI_TTS
        || row.try_get::<bool, _>("is_subscription")? || row.try_get::<Option<i32>, _>("user_id")?.is_some()
        || row.try_get::<Option<&str>, _>("oauth_credentials")?.is_some()
        || row.try_get::<Value, _>("configuration")? != json!({})
    {
        return Ok(Selection::Unsupported);
    }
    let Some(endpoint) = endpoint(row.try_get("base_url")?) else { return Ok(Selection::Unsupported) };
    let Some(encrypted_key) = row.try_get::<Option<String>, _>("api_key")? else { return Ok(Selection::Unavailable) };
    Ok(Selection::Voice(Voice { resource_id: row.try_get("id")?, provider_id: row.try_get("provider_id")?, endpoint, encrypted_key }))
}

impl Voice {
    pub fn encrypted_key(&self) -> &str { &self.encrypted_key }

    /// Dropping this future closes its own upstream HTTP connection. There
    /// is no retry, local audio file, pooled transport or detached task.
    pub async fn mp3(&self, key: &str, text: &str) -> Result<Vec<u8>, &'static str> {
        self.audio(key, text, "audio/mpeg", "mp3", MAX_AUDIO_BYTES).await
    }

    /// Voice only. OpenAI's raw speech PCM is mono signed 16-bit
    /// little-endian at 24 kHz, independent of the browser's 48 kHz clock.
    /// The Voice owner reauthorizes the exact round and selection separately
    /// before sending and before forwarding any returned samples.
    pub async fn voice_pcm(&self, key: &str, text: &str) -> Result<Vec<u8>, &'static str> {
        if text.chars().count() > CHUNK_CHARS {
            return Err("The Voice speech fragment exceeded its character limit.");
        }
        let pcm = self.audio(key, text, "audio/pcm", "pcm", MAX_VOICE_PCM_BYTES).await?;
        if !pcm.len().is_multiple_of(2) {
            return Err("Speech provider returned an incomplete PCM sample.");
        }
        Ok(pcm)
    }

    async fn audio(
        &self, key: &str, text: &str, accept: &'static str, format: &'static str, max_bytes: usize,
    ) -> Result<Vec<u8>, &'static str> {
        let key = key.trim();
        if key.is_empty() || text.is_empty() {
            return Err("The selected voice has no credential or speech fragment.");
        }
        let mut auth = header::HeaderValue::from_str(&format!("Bearer {key}"))
            .map_err(|_| "Invalid speech credential.")?;
        auth.set_sensitive(true);
        let client = Client::builder().http1_only().pool_max_idle_per_host(0).no_proxy()
            .redirect(Policy::none()).retry(reqwest::retry::never()).timeout(Duration::from_secs(90))
            .connect_timeout(Duration::from_secs(10)).build().map_err(|_| "Could not initialize speech transport.")?;
        let mut response = client.post(&self.endpoint).header(header::CONNECTION, "close")
            .header(header::AUTHORIZATION, auth).header(header::ACCEPT, accept).header(header::ACCEPT_ENCODING, "identity")
            .json(&json!({"model":OPENAI_TTS,"input":text,"voice":"alloy","response_format":format,"speed":1.0}))
            .send().await.map_err(|_| "Speech provider request failed.")?;
        if !response.status().is_success() {
            return Err("Speech provider rejected the request.");
        }
        if response.content_length().is_some_and(|size| size > max_bytes as u64)
            || response.headers().get(header::CONTENT_ENCODING)
                .is_some_and(|value| !value.to_str().is_ok_and(|value| value.eq_ignore_ascii_case("identity")))
        {
            return Err("Speech provider audio is not a bounded identity body.");
        }
        if format == "pcm" && response.headers().get(header::CONTENT_TYPE).is_some_and(|value| {
            !value.to_str().ok().and_then(|value| value.split(';').next()).is_some_and(|value| {
                ["audio/pcm", "audio/x-pcm", "application/octet-stream"]
                    .iter().any(|kind| value.trim().eq_ignore_ascii_case(kind))
            })
        }) {
            return Err("Speech provider did not return raw PCM.");
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "Speech provider audio was interrupted.")? {
            if chunk.len() > max_bytes.saturating_sub(bytes.len()) {
                return Err("Speech provider audio exceeded its size limit.");
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.is_empty() { Err("Speech provider returned no audio.") } else { Ok(bytes) }
    }
}

#[cfg(test)]
mod tests {
    use super::{ChunkFault, chunk, endpoint};

    #[test]
    fn offsets_count_chars_and_keep_extra_boundaries_in_the_source() {
        let source = format!("{}\n{}\tfin", "🌍".repeat(1_100), "é".repeat(1_500));
        let first = chunk(&source, 0).ok().unwrap();
        let second = chunk(&source, first.offset).ok().unwrap();
        assert_eq!(first.offset, 1_101);
        assert_eq!(first.text, "🌍".repeat(1_100));
        assert!(!first.done);
        assert_eq!(second.text, format!("{}\nfin", "é".repeat(1_500)));
        assert_eq!(second.offset, source.chars().count());
        assert!(second.done);
        assert!(matches!(chunk(&source, second.offset), Err(ChunkFault::Offset)));
    }

    #[test]
    fn admits_only_the_existing_direct_endpoint() {
        assert_eq!(endpoint("https://api.openai.com/v1/").as_deref(), Some("https://api.openai.com/v1/audio/speech"));
        assert!(endpoint("http://127.0.0.1:8081/v1").is_some());
        assert!(endpoint("https://api.openai.com@example.test/v1").is_none());
        assert!(endpoint("https://api.openai.com/v1?outside=true").is_none());
    }
}
