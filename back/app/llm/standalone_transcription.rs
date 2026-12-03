//! Standalone speech-to-text for admitted OpenAI and OpenRouter API profiles.
//!
//! The caller verifies room scope before reservation and before displaying a
//! result. No audio bytes belong to the inference or messaging journals.

use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use galaris_database::{Error, PgRow, Postgres, Row, Settings, Transaction, query, query_scalar};
use reqwest::{Client, Url, header, redirect::Policy};
use serde_json::{Map, Value, json};

use crate::{
    call_admission::{reserve_standalone_transcription, reserve_standalone_voice_transcription},
    call_lifecycle::{Candidate, Trace, settle_standalone_transcription},
    standalone_responses::account_openai_usage,
};

type Tx<'a> = Transaction<'a, Postgres>;
const PURPOSE: &str = "audio.transcription";
const RESPONSE_LIMIT: usize = 1024 * 1024;
pub const AUDIO_LIMIT: usize = 2_000_000;
pub const LANGUAGE_LIMIT: usize = 10;
pub const PERSONAL_AUDIO_LIMIT: usize = 20 * 1024 * 1024;
pub const PERSONAL_LANGUAGE_LIMIT: usize = 20;

#[derive(Clone, Copy)]
pub enum Format {
    Webm,
    Ogg,
    Mp4,
    Mp3,
    Wav,
    XWav,
    Flac,
}

impl Format {
    pub fn from_content_type(value: &str) -> Option<Self> {
        match value.split(';').next()?.trim().to_ascii_lowercase().as_str() {
            "audio/webm" => Some(Self::Webm),
            "audio/ogg" => Some(Self::Ogg),
            "audio/mp4" => Some(Self::Mp4),
            _ => None,
        }
    }

    pub fn for_personal(value: &str) -> Option<Self> {
        Self::from_content_type(value).or_else(|| {
            match value.split(';').next()?.trim().to_ascii_lowercase().as_str() {
                "audio/mpeg" => Some(Self::Mp3),
                "audio/wav" => Some(Self::Wav),
                "audio/x-wav" => Some(Self::XWav),
                "audio/flac" => Some(Self::Flac),
                _ => None,
            }
        })
    }

    fn mime(self) -> &'static str {
        match self {
            Self::Webm => "audio/webm",
            Self::Ogg => "audio/ogg",
            Self::Mp4 => "audio/mp4",
            Self::Mp3 => "audio/mpeg",
            Self::Wav => "audio/wav",
            Self::XWav => "audio/x-wav",
            Self::Flac => "audio/flac",
        }
    }

    fn filename(self) -> &'static str {
        match self {
            Self::Webm => "dictation.webm",
            Self::Ogg => "dictation.ogg",
            Self::Mp4 => "dictation.mp4",
            Self::Mp3 => "dictation.mp3",
            Self::Wav | Self::XWav => "dictation.wav",
            Self::Flac => "dictation.flac",
        }
    }

    fn extension(self) -> &'static str { self.filename().trim_start_matches("dictation.") }
}

pub struct Audio {
    body: Vec<u8>,
    format: Format,
    filename: String,
    language: String,
}

impl Audio {
    pub fn new(body: Vec<u8>, format: Format, filename: Option<String>, language: String) -> Option<Self> {
        if body.is_empty() || body.len() > AUDIO_LIMIT || language.chars().count() > LANGUAGE_LIMIT {
            return None;
        }
        let filename = filename.filter(|name| !name.is_empty()).unwrap_or_else(|| format.filename().into());
        Some(Self { body, format, filename: filename.chars().take(512).collect(), language: language.replace('\0', "") })
    }

    pub fn for_personal(body: Vec<u8>, format: Format, language: String) -> Option<Self> {
        if body.is_empty() || body.len() > PERSONAL_AUDIO_LIMIT || language.chars().count() > PERSONAL_LANGUAGE_LIMIT {
            return None;
        }
        // The editor never forwards a chosen device or local filename.
        Some(Self { body, format, filename: format.filename().into(), language: language.replace('\0', "") })
    }

    fn trace(&self) -> String {
        let language = self.language.trim();
        format!("Audio transcription request\nfilename: {}\nmime_type: {}\nsize_bytes: {}\nlanguage: {}",
            self.filename.replace('\0', ""), self.format.mime(), self.body.len(),
            if language.is_empty() { "auto" } else { language })
    }
}

pub struct Model {
    pub encrypted_key: String,
    id: i32,
    name: String,
    provider: i32,
    provider_name: String,
    endpoint: String,
    rates: [Option<f64>; 3],
    wire: Wire,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wire {
    OpenAi,
    OpenRouter,
}

impl Wire {
    fn catalog(self) -> &'static str {
        match self {
            Self::OpenAi => "openai-api",
            Self::OpenRouter => "openrouter",
        }
    }
}

#[derive(PartialEq, Eq)]
pub struct Binding {
    id: i32,
    provider: i32,
    name: String,
    endpoint: String,
    key: String,
    wire: Wire,
}

impl Model {
    pub fn binding(&self) -> Binding {
        Binding { id: self.id, provider: self.provider, name: self.name.clone(),
                  endpoint: self.endpoint.clone(), key: self.encrypted_key.clone(), wire: self.wire }
    }
}

pub enum Selection {
    Missing,
    Unsupported,
    Model(Model),
}

fn wire_endpoint(base: &str, wire: Wire) -> Option<String> {
    let url = Url::parse(base.trim()).ok()?;
    let (host, path) = match wire {
        Wire::OpenAi => ("api.openai.com", "/v1"),
        Wire::OpenRouter => ("openrouter.ai", "/api/v1"),
    };
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some()
        || url.path().trim_end_matches('/') != path
    {
        return None;
    }
    let official = url.scheme() == "https" && url.host_str() == Some(host) && url.port().is_none();
    let local = url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"));
    (official || local).then(|| format!("{}/audio/transcriptions", url.as_str().trim_end_matches('/')))
}

fn qualified_model(name: &str) -> bool {
    matches!(name, "whisper-1" | "gpt-4o-transcribe" | "gpt-4o-mini-transcribe")
}

/// Do not borrow the instance transcription selection from an explicit profile.
/// Bind the provider before admission without a lock upgrade on its row.
pub async fn model(tx: &mut Tx<'_>, agent: i32) -> Result<Selection, Error> {
    let Some(explicit) = query_scalar::<_, Option<i32>>(
        "SELECT profile_id FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
    ).bind(agent).fetch_optional(&mut **tx).await? else { return Ok(Selection::Missing) };
    let profile = if let Some(id) = explicit { Some(id) } else {
        query_scalar::<_, Option<String>>("SELECT value FROM public.params WHERE name=$1 FOR SHARE")
            .bind(crate::dbadmin::CURRENT_PARAM).fetch_optional(&mut **tx).await?.flatten()
            .as_deref().and_then(crate::dbadmin::parse_profile_id)
    };
    let Some(profile) = profile else { return Ok(Selection::Missing) };
    let Some(row) = query(
        "SELECT l.id, l.llm_name, l.resource_type, l.primary_capability, l.is_subscription,
                l.cost_per_input_token, l.cost_per_cached_input_token, l.cost_per_output_token,
                p.id AS provider, p.name, p.base_url, p.api_key, p.catalog_code, p.provider_type,
                p.user_id, p.oauth_credentials, p.configuration
         FROM public.llm_profiles f JOIN public.llms l ON l.id=f.transcription_llm_id
         JOIN public.llm_providers p ON p.id=l.llm_provider_id
         WHERE f.id=$1 AND l.deleted_at IS NULL AND p.deleted_at IS NULL AND p.is_active
         FOR NO KEY UPDATE OF p FOR SHARE OF f,l",
    ).bind(profile).fetch_optional(&mut **tx).await? else { return Ok(Selection::Missing) };
    if row.try_get::<&str, _>("primary_capability")? != "transcription" {
        return Ok(Selection::Unsupported);
    }
    model_from_row(&row, false)
}

pub(super) fn model_from_row(row: &PgRow, personal: bool) -> Result<Selection, Error> {
    let name: String = row.try_get("llm_name")?;
    let wire = match row.try_get::<Option<&str>, _>("catalog_code")? {
        Some("openai-api") if qualified_model(&name) => Wire::OpenAi,
        Some("openrouter") if personal && name == "openai/whisper-large-v3" => Wire::OpenRouter,
        _ => return Ok(Selection::Unsupported),
    };
    let Some(endpoint) = wire_endpoint(row.try_get("base_url")?, wire) else { return Ok(Selection::Unsupported) };
    if row.try_get::<&str, _>("provider_type")? != "openai_compatible"
        || row.try_get::<&str, _>("resource_type")? != "model"
        || row.try_get::<bool, _>("is_subscription")? || row.try_get::<Option<i32>, _>("user_id")?.is_some()
        || row.try_get::<Option<&str>, _>("oauth_credentials")?.is_some()
        || row.try_get::<Value, _>("configuration")? != json!({})
    {
        return Ok(Selection::Unsupported);
    }
    let Some(key) = row.try_get::<Option<String>, _>("api_key")? else { return Ok(Selection::Missing) };
    Ok(Selection::Model(Model {
        encrypted_key: key,
        id: row.try_get("id")?,
        name,
        provider: row.try_get("provider")?,
        provider_name: row.try_get("name")?,
        endpoint,
        rates: [row.try_get("cost_per_input_token")?, row.try_get("cost_per_cached_input_token")?,
                row.try_get("cost_per_output_token")?],
        wire,
    }))
}

pub enum Admission {
    Missing,
    Saturated,
    Budget(Value),
    Submission(Submission),
}

pub struct Submission {
    call_id: String,
    endpoint: String,
    model: String,
    authorization: header::HeaderValue,
    rates: [Option<f64>; 3],
    wire: Wire,
    personal: bool,
}

pub async fn reserve(
    tx: &mut Tx<'_>, model: Model, key: String, agent: i32, user: i32, audio: &Audio,
) -> Result<Admission, Error> {
    reserve_for(tx, model, key, Some(agent), user, audio).await
}

pub(super) async fn reserve_for(
    tx: &mut Tx<'_>, model: Model, key: String, agent: Option<i32>, user: i32, audio: &Audio,
) -> Result<Admission, Error> {
    reserve_checked(tx, model, key, agent, user, audio, None).await
}

pub struct VoiceSource<'a> {
    pub session: &'a str,
    pub room: &'a str,
    pub agent: i32,
    pub requester: i32,
}

/// A checked live call may use dialogue capacity only on its canonical
/// current VoiceSession. Bytes belong to the transport and not the ledger.
pub async fn reserve_voice(
    tx: &mut Tx<'_>, model: Model, key: String, source: VoiceSource<'_>, audio: &Audio,
) -> Result<Admission, Error> {
    if !matches!(audio.format, Format::Wav) || model.wire != Wire::OpenAi {
        return Ok(Admission::Missing);
    }
    reserve_checked(tx, model, key, Some(source.agent), source.requester, audio, Some(source)).await
}

async fn reserve_checked(
    tx: &mut Tx<'_>, model: Model, key: String, agent: Option<i32>, user: i32, audio: &Audio,
    voice: Option<VoiceSource<'_>>,
) -> Result<Admission, Error> {
    let key = key.trim();
    if key.is_empty() {
        return Ok(Admission::Missing);
    }
    let Ok(mut authorization) = header::HeaderValue::from_str(&format!("Bearer {key}")) else {
        return Ok(Admission::Missing);
    };
    authorization.set_sensitive(true);
    let call_id: String = query_scalar("SELECT gen_random_uuid()::text").fetch_one(&mut **tx).await?;
    let mut call = json!({
        "agent_id": agent, "llm_id": model.id, "purpose": PURPOSE, "requester_user_id": user,
        "provider_code": model.wire.catalog(), "provider_name": model.provider_name,
        "requested_model": model.name, "effective_model": model.name, "request_messages": [
            {"role":"user", "content":audio.trace()}
        ], "prompt":"", "system_prompt":"", "stream":false, "is_subscription":false,
    });
    let outcome = if let Some(voice) = voice {
        call["correlation_ref"] = json!(format!("voice_session:{}", voice.session));
        reserve_standalone_voice_transcription(
            tx, call_id.clone(), model.provider, user, voice.agent, voice.session, voice.room, call,
        ).await?
    } else {
        reserve_standalone_transcription(tx, call_id.clone(), model.provider, user, call).await?
    };
    Ok(match outcome["state"].as_str() {
        Some("admitted") => Admission::Submission(Submission {
            call_id, endpoint: model.endpoint, model: model.name, authorization, rates: model.rates,
            wire: model.wire, personal: agent.is_none(),
        }),
        Some("saturated") => Admission::Saturated,
        Some("budget_busy") => Admission::Budget(json!({
            "code":"inference_budget_busy", "message":"Another inference is finishing on this budget. Retry shortly.",
            "periods":[], "resets_at":null,
        })),
        Some("budget_exhausted") => {
            let windows = outcome["windows"].as_array().into_iter().flatten();
            let periods = windows.clone().filter_map(|row| row["period"].as_str()).collect::<Vec<_>>();
            let resets = windows.filter_map(|row| row["resets_at"].as_str()).max();
            let mut message = format!("Inference budget exhausted ({}).", periods.join(", "));
            if let Some(resets) = resets { message.push_str(&format!(" Resets at {resets}.")); }
            Admission::Budget(json!({"code":"inference_budget_exhausted", "message":message,
                                    "periods":periods, "resets_at":resets}))
        }
        _ => Admission::Missing,
    })
}

fn quote_filename(filename: &str) -> String {
    let mut quoted = String::new();
    for ch in filename.chars() {
        match ch {
            '\0'..='\u{1f}' | '\u{7f}' | '"' | '\\' => quoted.push_str(&format!("%{:02X}", ch as u32)),
            _ => quoted.push(ch),
        }
    }
    quoted
}

fn multipart(audio: Audio, model: &str, call_id: &str) -> Option<(String, Vec<u8>)> {
    let boundary = format!("galaris-{call_id}");
    let item = |name| format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n");
    let language = audio.language.trim().split('-').next().unwrap_or_default().to_lowercase();
    let filename = quote_filename(&audio.filename);
    if audio.body.windows(boundary.len()).any(|window| window == boundary.as_bytes())
        || language.contains(&boundary) || filename.contains(&boundary) || model.contains(&boundary)
    {
        return None;
    }
    let mut output = Vec::with_capacity(audio.body.len() + 1024);
    output.extend_from_slice(format!("{}{model}\r\n", item("model")).as_bytes());
    if !language.is_empty() {
        output.extend_from_slice(format!("{}{language}\r\n", item("language")).as_bytes());
    }
    output.extend_from_slice(format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {}\r\n\r\n",
        audio.format.mime(),
    ).as_bytes());
    output.extend_from_slice(&audio.body);
    output.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    Some((format!("multipart/form-data; boundary={boundary}"), output))
}

fn router_body(audio: Audio, model: &str) -> Result<Vec<u8>, &'static str> {
    let language = audio.language.trim().split('-').next().unwrap_or_default().to_lowercase();
    let mut body = json!({
        "model": model,
        "input_audio": {"data": STANDARD.encode(&audio.body), "format": audio.format.extension()},
    });
    if !language.is_empty() {
        body["language"] = json!(language);
    }
    serde_json::to_vec(&body).map_err(|_| "Could not prepare routed transcription audio.")
}

fn amount(value: &Value) -> Option<f64> {
    value.as_f64()
        .or_else(|| value.as_str().and_then(|value| value.trim().parse::<f64>().ok()))
        .filter(|value| value.is_finite() && *value >= 0.0)
}

fn count(value: &Value) -> Option<i64> {
    amount(value).filter(|n| n.fract() == 0.0 && *n <= f64::from(i32::MAX)).map(|n| n as i64)
}

// Keep supported accounting fields, not arbitrary echoed media/metadata from
// the provider. The original source itself is represented by its byte count.
fn personal_usage(raw: &Value, size: usize, wire: Wire) -> Value {
    let mut result = Map::new();
    result.insert("audio_bytes".into(), json!(size));
    for (field, alias) in [("input_tokens", "prompt_tokens"), ("output_tokens", "completion_tokens"), ("total_tokens", "total_tokens")] {
        if let Some(value) = count(&raw[field]).or_else(|| count(&raw[alias])) {
            result.insert(field.into(), json!(value));
        }
    }
    for (field, alias, metrics) in [
        ("input_tokens_details", "prompt_tokens_details", &["cached_tokens", "text_tokens", "audio_tokens"][..]),
        ("output_tokens_details", "completion_tokens_details", &["reasoning_tokens", "text_tokens", "audio_tokens"][..]),
    ] {
        let metrics = metrics.iter().filter_map(|&key| {
            count(&raw[field][key]).or_else(|| count(&raw[alias][key])).map(|value| (key.into(), json!(value)))
        }).collect::<Map<_, _>>();
        if !metrics.is_empty() {
            result.insert(field.into(), Value::Object(metrics));
        }
    }
    if let Some(seconds) = amount(&raw["seconds"]) {
        result.insert("seconds".into(), json!(seconds));
    }
    if let Some(kind @ ("tokens" | "duration")) = raw["type"].as_str() {
        result.insert("type".into(), json!(kind));
    }
    let mut cost = amount(&raw["cost"]);
    if wire == Wire::OpenRouter {
        if let Some(upstream) = amount(&raw["cost_details"]["upstream_inference_cost"]) {
            result.insert("cost_details".into(), json!({"upstream_inference_cost":upstream}));
            if cost.is_none() {
                cost = Some(upstream);
            }
        }
    }
    if let Some(cost) = cost {
        result.insert("cost".into(), json!(cost));
    }
    Value::Object(result)
}

#[derive(Clone, Copy)]
pub enum ResultKind {
    Transcribed,
    Empty,
    Failed,
    Interrupted,
}

pub struct Receipt {
    kind: ResultKind,
    trace: Trace,
    accounting: Option<Candidate>,
}

impl Receipt {
    fn failed(message: &'static str) -> Self {
        Self { kind: ResultKind::Failed, trace: Trace {
            response_text: String::new(), reasoning: String::new(), tool_calls: Vec::new(), finish_reason: None,
            upstream_request_id: None, first_token_at: None, raw_response: None, error: Some(message.into()),
            effective_model: None,
        }, accounting: None }
    }

    pub fn interrupted() -> Self {
        let mut receipt = Self::failed("The browser transcription transport was interrupted locally.");
        receipt.kind = ResultKind::Interrupted;
        receipt
    }

    pub async fn record(self, tx: &mut Tx<'_>, settings: &Settings, call_id: String) -> Result<(ResultKind, String), String> {
        let text = self.trace.response_text.clone();
        settle_standalone_transcription(tx, settings, call_id, self.trace, self.accounting,
            matches!(self.kind, ResultKind::Interrupted)).await?;
        Ok((self.kind, text))
    }
}

impl Submission {
    pub fn call_id(&self) -> &str { &self.call_id }

    async fn receive(&self, audio: Audio) -> Result<(Value, Option<String>), &'static str> {
        let (mime, body) = match self.wire {
            Wire::OpenAi => multipart(audio, &self.model, &self.call_id)
                .ok_or("Could not prepare browser transcription multipart.")?,
            Wire::OpenRouter => ("application/json".into(), router_body(audio, &self.model)?),
        };
        let client = Client::builder().http1_only().pool_max_idle_per_host(0).no_proxy()
            .redirect(Policy::none()).retry(reqwest::retry::never()).timeout(Duration::from_secs(120))
            .connect_timeout(Duration::from_secs(10)).build().map_err(|_| "Could not initialize transcription transport.")?;
        let mut response = client.post(&self.endpoint).header(header::CONNECTION, "close")
            .header(header::CONTENT_TYPE, mime).header(header::AUTHORIZATION, self.authorization.clone())
            .body(body).send().await.map_err(|_| "The transcription provider request failed.")?;
        if !response.status().is_success() {
            return Err("The transcription provider rejected the request.");
        }
        let upstream = response.headers().get("x-request-id").and_then(|value| value.to_str().ok())
            .filter(|value| value.len() <= 300).map(str::to_owned);
        let mut wire = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "The transcription response was interrupted.")? {
            if chunk.len() > RESPONSE_LIMIT.saturating_sub(wire.len()) {
                return Err("The transcription response was too large.");
            }
            wire.extend_from_slice(&chunk);
        }
        let payload = serde_json::from_slice::<Value>(&wire).map_err(|_| "The transcription provider returned invalid JSON.")?;
        if !payload.is_object() {
            return Err("The transcription provider returned an invalid result.");
        }
        Ok((payload, upstream))
    }

    pub async fn send(self, audio: Audio) -> Receipt {
        let size = audio.body.len();
        let (payload, upstream) = match self.receive(audio).await {
            Ok(result) => result,
            Err(message) => return Receipt::failed(message),
        };
        let text = payload["text"].as_str().unwrap_or_default().replace('\0', "").trim().to_owned();
        let mut receipt = Receipt::failed("The transcription provider returned no text.");
        receipt.trace.upstream_request_id = upstream;
        if text.is_empty() {
            // The browser treats a silent segment as empty, not as a failed draft.
            receipt.kind = ResultKind::Empty;
        } else {
            let usage = if self.personal {
                personal_usage(&payload["usage"], size, self.wire)
            } else {
                let mut usage = payload["usage"].as_object().cloned().unwrap_or_default();
                usage.insert("audio_bytes".into(), json!(size));
                Value::Object(usage)
            };
            receipt.accounting = Some(account_openai_usage(usage, self.rates));
            receipt.kind = ResultKind::Transcribed;
            receipt.trace.response_text = text;
            receipt.trace.finish_reason = Some("stop".into());
            receipt.trace.error = None;
        }
        receipt
    }
}

#[cfg(test)]
mod tests {
    use super::{Audio, Format, Wire, multipart, wire_endpoint};

    #[test]
    fn multipart_cannot_promote_a_filename_to_another_header() {
        let audio = Audio::new(vec![1, 2, 3], Format::Webm, Some("a\"\r\nX-Fake: yes.webm".into()), " FR-FR ".into()).unwrap();
        let (_, wire) = multipart(audio, "whisper-1", "synthetic").unwrap();
        let wire = String::from_utf8(wire).unwrap();
        assert!(wire.contains("filename=\"a%22%0D%0AX-Fake: yes.webm\""));
        assert!(!wire.contains("\nX-Fake:"));
        assert!(wire.contains("\r\nfr\r\n"));
    }

    #[test]
    fn transcription_endpoint_is_the_admitted_provider_only() {
        assert_eq!(wire_endpoint(" https://api.openai.com/v1/ ", Wire::OpenAi).as_deref(), Some("https://api.openai.com/v1/audio/transcriptions"));
        assert!(wire_endpoint("http://127.0.0.1:8081/v1", Wire::OpenAi).is_some());
        for invalid in ["https://example.test/v1", "https://token@api.openai.com/v1", "https://api.openai.com/v1?q=1",
                        "http://api.openai.com/v1", "https://api.openai.com/v1/elsewhere"] {
            assert!(wire_endpoint(invalid, Wire::OpenAi).is_none());
        }
        assert_eq!(wire_endpoint("https://openrouter.ai/api/v1", Wire::OpenRouter).as_deref(),
                   Some("https://openrouter.ai/api/v1/audio/transcriptions"));
        assert!(wire_endpoint("https://api.openai.com/v1", Wire::OpenRouter).is_none());
    }
}
