//! Speak the journal text as its author. A client cannot supply a prompt,
//! substitute the room's agent for the speaker or select a different voice.
use super::*;
use crate::app::{agent::dialogue::lock_human_dialogue_for_role, llm::chat_speech};
use axum::{
    body::{Body, Bytes},
    extract::rejection::PathRejection,
    response::{IntoResponse, Response},
};
use regex::Regex;
use std::sync::LazyLock;

#[derive(Deserialize)]
pub(super) struct Parameters {
    agent_id: Option<i32>,
    #[serde(default)]
    language: String,
}

pub(super) async fn synthesize(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    path: Result<Path<(Uuid, Uuid)>, PathRejection>,
    query: Result<Query<Parameters>, QueryRejection>,
) -> Result<Response, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &["CHAT_ACCESS"]).await?;
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid speech request.");
    let missing = || ApiError::new(StatusCode::NOT_FOUND, "Resource not found.");
    let Path((room, message)) = path.map_err(|_| invalid())?;
    let Query(params) = query.map_err(|_| invalid())?;
    if params.language.chars().count() > 10 || params.language.chars().any(char::is_control) {
        return Err(invalid());
    }

    let mut db = state.pool.begin().await?;
    if lock_chat_grant(&mut db, &actor, "CHAT_ACCESS")
        .await?
        .is_none()
    {
        return Err(denied());
    }
    let member = membership(&mut db, &actor, room, params.agent_id).await?;
    let (text, author) = native_history::message_for_speech(&mut db, &member, message)
        .await?
        .ok_or_else(missing)?;
    let author = author.ok_or_else(|| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Only messages authored by a configured agent can be synthesized.",
        )
    })?;
    if !lock_human_dialogue_for_role(&mut db, author, actor.user.id, actor.role_id).await? {
        return Err(missing());
    }
    let text = text.trim();
    if text.is_empty() {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "The message has no text to synthesize.",
        ));
    }
    if text.chars().count() > 10_000 {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "The message is too long for voice synthesis.",
        ));
    }
    let spoken = spoken_text(text);
    if spoken.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Voice synthesis failed.",
        ));
    }
    let audio =
        chat_speech::synthesize(&state, db, &actor, author, spoken, params.language).await?;
    let audio = Bytes::from(audio);
    const CHUNK: usize = 64 * 1024;
    let chunks = (0..audio.len()).step_by(CHUNK).map(move |start| {
        Ok::<_, std::convert::Infallible>(audio.slice(start..(start + CHUNK).min(audio.len())))
    });
    Ok((
        [
            ("Content-Type", "audio/mpeg"),
            ("Cache-Control", "private, no-store"),
        ],
        Body::from_stream(futures_util::stream::iter(chunks)),
    )
        .into_response())
}

/// Mirror voice.engine.prepare_spoken_text before sending text to the provider.
fn spoken_text(text: &str) -> String {
    static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)```.*?```").unwrap());
    static INLINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`([^`]*)`").unwrap());
    static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([^\]]+)\]\([^)]+\)").unwrap());
    static LEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^[\s>*#-]+").unwrap());
    let text = CODE.replace_all(text, " ");
    let text = INLINE.replace_all(&text, "$1");
    let text = LINK.replace_all(&text, "$1");
    let text = LEADING.replace_all(&text, "");
    let text = text.replace("**", "").replace("__", "").replace('*', "");
    let cleaned: String = text
        .chars()
        .map(|ch| match ch as u32 {
            0x00a9
            | 0x00ae
            | 0x200d
            | 0x203c
            | 0x2049
            | 0x20e3
            | 0x2122
            | 0x2139
            | 0x3030
            | 0x303d
            | 0x3297
            | 0x3299
            | 0xfe0f
            | 0x2300..=0x23ff
            | 0x25a0..=0x27bf
            | 0x1f000..=0x1faff => ' ',
            _ => ch,
        })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests;

#[test]
fn chat_speech_keeps_link_labels_but_omits_urls_and_code_blocks() {
    assert_eq!(
        spoken_text(
            "# **Bonjour** 🪻\n> [les jardins](https://example.invalid)\n```\nprivate()\n```\n- `ouverts` __demain__ !"
        ),
        "Bonjour les jardins ouverts demain !"
    );
    assert_eq!(spoken_text("🌺️ ```hidden```"), "");
}
