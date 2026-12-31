//! Transient Chat recordings use the agent's model and the human's budget.

use axum::http::{HeaderMap, StatusCode};
use serde_json::json;
use sqlx::{Postgres, Transaction};

use super::{
    audio_transport::{AudioFormat, Dictation, primary_language},
    inference_router::map_store_error,
    model_admission::{AdmissionError, personal_audio::admit_chat_dictation_in},
    personal_audio::{Origin, run},
    store::StoreError,
};
use crate::{
    app::inference::contracts::InferenceError,
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};

/// Consume the transaction holding the Chat membership and grants. The
/// shared audio runner commits the physical call before contacting the model.
pub(crate) async fn transcribe(
    state: &AppState,
    mut tx: Transaction<'static, Postgres>,
    actor: &Actor,
    agent: i32,
    mime: &str,
    bytes: Vec<u8>,
    language: String,
) -> Result<String, ApiError> {
    let format = AudioFormat::from_mime(mime).ok_or_else(|| {
        ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Unsupported dictation audio type.",
        )
    })?;
    let headers = HeaderMap::new();
    let model = admit_chat_dictation_in(&mut tx, actor.user.id, agent, state.encryption.as_deref())
        .await
        .map_err(|error| match error {
            AdmissionError::Inference(InferenceError::ModelNotFound) => ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Voice transcription is not configured.",
            ),
            other => map_store_error(StoreError::Admission(other), &headers),
        })?;
    let trace = json!({"mime_type":format.mime(),"audio_bytes":bytes.len()});
    let input = Dictation {
        bytes,
        format,
        language: primary_language(&language),
    };
    let (_, transcript) = run(state.clone(), &headers, Origin::Direct(actor), tx, model, trace, |driver| {
        driver.run_segment(input)
    })
    .await?;
    Ok(transcript.text)
}
