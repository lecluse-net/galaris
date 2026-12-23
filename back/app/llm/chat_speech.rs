//! Synthesize an authorized message with its author's selected MP3 voice.

use axum::http::{HeaderMap, StatusCode};
use serde_json::json;
use sqlx::{Postgres, Transaction};

use super::{
    inference_router::map_store_error,
    model_admission::{AdmissionError, personal_audio::admit_chat_speech_in},
    personal_audio::{Origin, run},
    store::StoreError,
};
use crate::{
    app::harness::contracts::InferenceError,
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};

#[cfg(target_os = "linux")]
mod message;
#[cfg(target_os = "linux")]
pub(crate) use message::{Options, render, selection};

/// Chat owns message visibility, author eligibility and spoken-text preparation.
/// Commit these checks together with the provider and budget reservation.
pub(crate) async fn synthesize(
    state: &AppState,
    mut tx: Transaction<'static, Postgres>,
    actor: &Actor,
    agent: i32,
    text: String,
    language: String,
) -> Result<Vec<u8>, ApiError> {
    let input_characters = text.chars().count();
    if text.trim().is_empty() || input_characters > 10_000 {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Voice synthesis failed.",
        ));
    }
    let headers = HeaderMap::new();
    let model = admit_chat_speech_in(&mut tx, actor.user.id, agent, state.encryption.as_deref())
        .await
        .map_err(|error| match error {
            AdmissionError::Inference(InferenceError::ModelNotFound) => ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Voice synthesis is not configured.",
            ),
            AdmissionError::Inference(InferenceError::Unavailable(_)) => {
                ApiError::new(StatusCode::BAD_GATEWAY, "Voice synthesis failed.")
            }
            other => map_store_error(StoreError::Admission(other), &headers),
        })?;
    let trace = json!({"input_characters": input_characters});
    let (_, audio) = run(
        state.clone(),
        &headers,
        Origin::Direct(actor),
        tx,
        model,
        trace,
        |driver| driver.run_localized(text, language),
    )
    .await?;
    Ok(audio.bytes)
}
