//! Human-owned audio operations admitted before provider I/O.
use std::{future::Future, time::Instant};

use axum::{
    Json, Router,
    body::Body,
    extract::{
        DefaultBodyLimit, Multipart, State,
        multipart::{MultipartError, MultipartRejection},
    },
    http::{HeaderMap, HeaderValue, StatusCode},
    response::Response,
    routing::post,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    audio_transport::{AUDIO_DEADLINE, AudioFormat, Dictation, Transcript, primary_language},
    inference_router::map_store_error,
    model_admission::{
        AdmissionError,
        personal_audio::{
            AdmittedAudio, AudioKind, PendingAudio, admit_speech_in, admit_transcription_in,
        },
    },
    speech_transport::Speech,
    store::{InferenceAuthority, InferenceStore, StoreError},
    worker::account_physical,
};
use crate::{
    app::harness::contracts::{AIResult, InferenceError, Usage},
    core::{
        http::{ApiError, AppState, localized},
        params::crypto::Encryption,
        user::Actor,
    },
};

mod editorial;

const MAX_UPLOAD: usize = 20 * 1024 * 1024;
const MAX_LANGUAGE: usize = 20;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/llm/me/transcription",
            post(transcription).layer(DefaultBodyLimit::max(MAX_UPLOAD + 64 * 1024)),
        )
        .route(
            "/api/llm/me/speech",
            post(speech).layer(DefaultBodyLimit::max(editorial::MAX_HTML * 4 + 64 * 1024)),
        )
}

async fn transcription(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    multipart: Result<Multipart, MultipartRejection>,
) -> Result<(HeaderMap, Json<Value>), ApiError> {
    let input = parse_dictation(multipart, &headers).await?;
    let (tx, model) = admit(
        &state,
        &actor,
        &headers,
        AudioKind::Transcription,
        admit_transcription_in,
    )
    .await?;
    // Audio and client filenames are never written to the journal.
    let trace = json!({"mime_type":input.format.mime(),"audio_bytes":input.bytes.len(),"language":input.language});
    let (id, transcript) = run(state, &headers, Origin::Direct(&actor), tx, model, trace, |driver| {
        driver.run(input)
    })
    .await?;
    Ok((audio_headers(id)?, Json(json!({"text":transcript.text}))))
}

#[derive(Deserialize)]
struct SpeechInput {
    html: String,
    #[serde(default)]
    offset: usize,
}

async fn speech(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(input): Json<SpeechInput>,
) -> Result<Response, ApiError> {
    let (text, next, done) =
        editorial::speech_chunk(&input.html, input.offset).map_err(|error| {
            let (status, messages) = match error {
                editorial::InvalidChunk::Oversized => (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    [
                        "The document is too long.",
                        "Le document est trop long.",
                        "文档过长。",
                    ],
                ),
                editorial::InvalidChunk::Empty => (
                    StatusCode::BAD_REQUEST,
                    [
                        "The document contains no text to read.",
                        "Le document ne contient pas de texte à lire.",
                        "文档没有可朗读的文字。",
                    ],
                ),
                editorial::InvalidChunk::Offset => (
                    StatusCode::BAD_REQUEST,
                    [
                        "The reading offset is invalid.",
                        "La position de lecture est invalide.",
                        "朗读位置无效。",
                    ],
                ),
            };
            audio_error(&headers, status, messages)
        })?;
    let (tx, model) = admit(&state, &actor, &headers, AudioKind::Speech, admit_speech_in).await?;
    let text = text.trim().to_owned();
    // Text is sent to the configured provider but not copied into the call journal.
    let trace =
        json!({"input_characters":text.chars().count(),"offset":input.offset,"next_offset":next});
    let (id, speech) = run(state, &headers, Origin::Direct(&actor), tx, model, trace, |driver| {
        driver.run(text)
    })
    .await?;
    let mut response = Response::new(Body::from(speech.bytes));
    *response.headers_mut() = audio_headers(id)?;
    let out = response.headers_mut();
    out.insert("content-type", HeaderValue::from_static("audio/mpeg"));
    out.insert(
        "x-next-offset",
        HeaderValue::from_str(&next.to_string()).map_err(|_| ApiError::internal())?,
    );
    out.insert(
        "x-speech-done",
        HeaderValue::from_static(if done { "true" } else { "false" }),
    );
    Ok(response)
}

fn audio_headers(id: Uuid) -> Result<HeaderMap, ApiError> {
    let mut headers = HeaderMap::new();
    headers.insert("cache-control", HeaderValue::from_static("no-store"));
    headers.insert(
        "x-galaris-llm-call-id",
        HeaderValue::from_str(&id.to_string()).map_err(|_| ApiError::internal())?,
    );
    Ok(headers)
}

fn admission_error(error: AdmissionError, kind: AudioKind, headers: &HeaderMap) -> ApiError {
    if error.inference_error() == InferenceError::ModelNotFound {
        let message = match kind {
            AudioKind::Transcription => [
                "The selected profile has no transcription model.",
                "Le profil sélectionné n’a pas de modèle de transcription.",
                "所选配置没有转录模型。",
            ],
            AudioKind::Speech => [
                "No speech model is selected.",
                "Aucun modèle vocal n’est sélectionné.",
                "未选择语音模型。",
            ],
        };
        audio_error(headers, StatusCode::BAD_REQUEST, message)
    } else {
        map_store_error(StoreError::Admission(error), headers)
    }
}

pub(super) trait Receipt {
    fn fill_result(&self, result: &mut AIResult);
    fn model(&self) -> &str;
    fn request_id(&self) -> Option<&str>;
}

impl Receipt for Transcript {
    fn fill_result(&self, result: &mut AIResult) {
        result.result.clone_from(&self.text);
        result.usage = self.usage;
    }
    fn model(&self) -> &str {
        &self.effective_model
    }
    fn request_id(&self) -> Option<&str> {
        self.request_id.as_deref()
    }
}

impl Receipt for Speech {
    fn fill_result(&self, result: &mut AIResult) {
        result
            .metadata
            .insert("audio_bytes".into(), json!(self.bytes.len()));
    }
    fn model(&self) -> &str {
        &self.model
    }
    fn request_id(&self) -> Option<&str> {
        self.request_id.as_deref()
    }
}

async fn admit<D>(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    kind: AudioKind,
    select: impl AsyncFn(
        &mut Transaction<'static, Postgres>,
        i32,
        Option<&Encryption>,
        &mut Option<PendingAudio>,
    ) -> Result<AdmittedAudio<D>, AdmissionError>,
) -> Result<(Transaction<'static, Postgres>, AdmittedAudio<D>), ApiError> {
    let mut pending = None;
    let deadline = tokio::time::Instant::now() + AUDIO_DEADLINE;
    loop {
        let mut tx = state.pool.begin().await?;
        actor.lock_identity(&mut tx, headers).await?;
        let error = match select(
            &mut tx,
            actor.user.id,
            state.encryption.as_deref(),
            &mut pending,
        )
        .await
        {
            Ok(model) => return Ok((tx, model)),
            Err(error) => error,
        };
        tx.rollback().await?;
        if matches!(
            error,
            AdmissionError::ProviderCapacity | AdmissionError::BudgetBusy
        ) && let Some(waiting) = &pending
        {
            tokio::select! {
                biased;
                _ = state.shutdown.cancelled() => {}
                _ = tokio::time::sleep_until(deadline) => {}
                _ = waiting.wake() => continue,
            }
        }
        return Err(admission_error(error, kind, headers));
    }
}

pub(super) enum Origin<'a> {
    Direct(&'a Actor),
    Work(super::store::specialist::avatar::WorkSource),
}

pub(super) async fn run<D, T, F>(
    state: AppState,
    headers: &HeaderMap,
    origin: Origin<'_>,
    mut tx: Transaction<'static, Postgres>,
    model: AdmittedAudio<D>,
    trace: Value,
    perform: impl FnOnce(D) -> F + Send + 'static,
) -> Result<(Uuid, T), ApiError>
where
    D: Send + Sync + 'static,
    T: Receipt + Send + Sync + 'static,
    F: Future<Output = Result<T, InferenceError>> + Send + 'static,
{
    let store = InferenceStore::new(state.pool);
    let (api_token_label, work) = match origin {
        Origin::Direct(actor) if actor.user.id == model.requester => (actor.api_token_label.clone(), None),
        Origin::Work(source) => (None, Some(source)),
        _ => return Err(ApiError::internal()),
    };
    let authority = InferenceAuthority {
        requester_user_id: Some(model.requester),
        api_token_label,
        authenticated_direct: work.is_none(),
        ..Default::default()
    };
    let call = store
        .start_personal_audio_call_in(&mut tx, &authority, &model, &trace, work)
        .await
        .map_err(|error| map_store_error(error, headers))?;
    let id = call.id();
    let kind = model.kind;
    let stop = CancellationToken::new();
    let _stop_if_disconnected = stop.clone().drop_guard();
    // The task owns both COMMIT and terminal settlement even if its HTTP caller disappears.
    let response = tokio::spawn(async move {
        tx.commit().await?;
        model.ticket.admitted();
        let started = Instant::now();
        let reply = tokio::select! {
            biased;
            _=stop.cancelled()=>Err(InferenceError::Cancelled),
            _=state.shutdown.cancelled()=>Err(InferenceError::Cancelled),
            reply=tokio::time::timeout(AUDIO_DEADLINE,perform(model.driver))=>
                reply.unwrap_or(Err(InferenceError::Deadline)),
        };
        let mut result = AIResult {
            prompt: String::new(),
            system_prompt: String::new(),
            messages: Vec::new(),
            execution_time: started.elapsed().as_secs_f64(),
            result: String::new(),
            structured_output: None,
            cost: 0.0,
            usage: Usage::default(),
            tools_used: Vec::new(),
            metadata: Map::new(),
            success: true,
        };
        match &reply {
            Ok(receipt) => {
                receipt.fill_result(&mut result);
                // Only usage evidence belongs in a Chat audio receipt.
                if model.agent_id.is_some() {
                    result.result.clear();
                }
                result
                    .metadata
                    .insert("finish_reason".into(), json!("stop"));
            }
            Err(error) => result.fail(*error),
        }
        let accounting = account_physical(&mut result, model.pricing, false);
        let receipt = reply.as_ref().ok();
        store
            .settle_personal_audio_call(
                &call,
                kind,
                &result,
                accounting,
                receipt.map(Receipt::model),
                receipt.and_then(Receipt::request_id),
                matches!(reply, Err(InferenceError::Cancelled)),
            )
            .await?;
        Ok::<_, StoreError>(reply)
    })
    .await
    .map_err(|_| ApiError::internal())?
    .map_err(|error| map_store_error(error, headers))?
    .map_err(|error| {
        audio_error(
            headers,
            if error == InferenceError::Cancelled {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::BAD_GATEWAY
            },
            match kind {
                AudioKind::Transcription => [
                    "Transcription did not complete.",
                    "La transcription n’a pas abouti.",
                    "转录未完成。",
                ],
                AudioKind::Speech => [
                    "Speech synthesis did not complete.",
                    "La synthèse vocale n’a pas abouti.",
                    "语音合成未完成。",
                ],
            },
        )
    })?;
    Ok((id, response))
}

async fn parse_dictation(
    multipart: Result<Multipart, MultipartRejection>,
    headers: &HeaderMap,
) -> Result<Dictation, ApiError> {
    let malformed = || {
        audio_error(
            headers,
            StatusCode::UNPROCESSABLE_ENTITY,
            [
                "Expected an audio file.",
                "Un fichier audio est requis.",
                "需要提供音频文件。",
            ],
        )
    };
    let too_large = || {
        audio_error(
            headers,
            StatusCode::PAYLOAD_TOO_LARGE,
            [
                "Audio cannot exceed 20 MB.",
                "L’audio ne doit pas dépasser 20 Mo.",
                "音频不得超过 20 MB。",
            ],
        )
    };
    let invalid = || {
        audio_error(
            headers,
            StatusCode::BAD_REQUEST,
            [
                "The audio file is empty or unsupported.",
                "Le fichier audio est vide ou non pris en charge.",
                "音频文件为空或格式不受支持。",
            ],
        )
    };
    let invalid_language = || {
        audio_error(
            headers,
            StatusCode::UNPROCESSABLE_ENTITY,
            [
                "Invalid transcription language.",
                "Langue de transcription invalide.",
                "转录语言无效。",
            ],
        )
    };
    let parse_error = |error: MultipartError| {
        if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
            too_large()
        } else {
            malformed()
        }
    };
    let mut form = multipart.map_err(|_| malformed())?;
    let mut audio = None;
    let mut language = None;
    while let Some(mut part) = form.next_field().await.map_err(parse_error)? {
        match part.name() {
            Some("file") => {
                if audio.is_some() {
                    return Err(malformed());
                }
                let format = part
                    .content_type()
                    .and_then(AudioFormat::from_mime)
                    .ok_or_else(invalid)?;
                let mut bytes = Vec::new();
                while let Some(chunk) = part.chunk().await.map_err(parse_error)? {
                    if chunk.len() > MAX_UPLOAD - bytes.len() {
                        return Err(too_large());
                    }
                    bytes.extend_from_slice(&chunk);
                }
                if bytes.is_empty() {
                    return Err(invalid());
                }
                audio = Some((format, bytes));
            }
            Some("language") => {
                if language.is_some() {
                    return Err(invalid_language());
                }
                let mut bytes = Vec::new();
                while let Some(chunk) = part.chunk().await.map_err(parse_error)? {
                    if chunk.len() > MAX_LANGUAGE * 4 - bytes.len() {
                        return Err(invalid_language());
                    }
                    bytes.extend_from_slice(&chunk);
                }
                let raw = std::str::from_utf8(&bytes).map_err(|_| invalid_language())?;
                if raw.chars().count() > MAX_LANGUAGE || raw.chars().any(char::is_control) {
                    return Err(invalid_language());
                }
                language = Some(primary_language(raw));
            }
            _ => (),
        }
    }
    let (format, bytes) = audio.ok_or_else(malformed)?;
    Ok(Dictation {
        bytes,
        format,
        language: language.unwrap_or_default(),
    })
}

fn audio_error(headers: &HeaderMap, status: StatusCode, message: [&str; 3]) -> ApiError {
    ApiError::new(status, localized(headers, message))
}

#[cfg(test)]
mod tests;
