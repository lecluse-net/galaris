use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::app::{
    agent::contracts::InferenceError,
    messenger::{
        native_input::ConversationImage, native_reply::lock_text_room,
        native_resources::resolve_chat_image,
    },
};
use crate::core::params::{self, crypto::Encryption};

use super::{
    deep_checkout::CheckoutBinding,
    deep_text_admission::{canonical_history, native_target},
    inference::{ConversationAuthority, DeepClaim, DeepDriver, authorize_deep},
};

/// Accept only the native target or its exact canonical successor. History and
/// media remain distinct receipts. A Python target never directly admits files.
pub(super) fn supports_target(
    target: &Value,
    agent: i32,
    checkout: Option<&CheckoutBinding>,
) -> bool {
    let base = checkout.map_or_else(
        || native_target(agent, DeepDriver::ClaudeEmbedded.code()),
        |binding| binding.target(agent),
    );
    *target == base
        || canonical_history::source(target, agent).is_ok_and(|archive| {
            archive.is_some_and(|archive| *target == canonical_history::with_source(base, archive))
        })
}

pub(super) fn same_image_role(
    checkout: Option<&CheckoutBinding>,
    image: &ConversationImage,
) -> bool {
    checkout.is_none_or(|binding| binding.role == Some(image.binding.role_id))
}

pub(crate) async fn input_budget(
    pool: &PgPool,
    transport_limit: usize,
) -> Result<usize, InferenceError> {
    Ok(
        params::stored_value(pool, "PYDANTIC_AI_BINARY_INPUT_MAX_BYTES")
            .await
            .map_err(|_| InferenceError::Storage)?
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|value| (1024..=1_048_576_000).contains(value))
            .unwrap_or(transport_limit)
            .min(transport_limit),
    )
}

pub(super) async fn bound_image(
    db: &mut Transaction<'_, Postgres>,
    inputs: &[Uuid],
) -> Result<Option<ConversationImage>, InferenceError> {
    let rows = sqlx::query_as::<_, (Uuid, Value, Value)>(
        "SELECT id, metadata->'rust_native_image', coalesce(metadata->'resource_uris', '[]'::jsonb)
         FROM public.messenger_messages WHERE id=ANY($1) AND deleted_at IS NULL
           AND metadata ? 'rust_native_image' LIMIT 2 FOR SHARE",
    )
    .bind(inputs)
    .fetch_all(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    match rows.as_slice() {
        [] => Ok(None),
        [(id, image, resources)] => {
            let [uri] = resources.as_array().map(Vec::as_slice).unwrap_or_default() else {
                return Err(InferenceError::Forbidden);
            };
            let uri = uri.as_str().ok_or(InferenceError::Forbidden)?;
            let binding =
                serde_json::from_value(image.clone()).map_err(|_| InferenceError::Forbidden)?;
            Ok(Some(ConversationImage {
                message_id: *id,
                uri: uri.into(),
                binding,
            }))
        }
        _ => Err(InferenceError::Forbidden),
    }
}

pub(super) async fn can_read(
    db: &mut Transaction<'_, Postgres>,
    scope: &ConversationAuthority,
    agent: i32,
    image: &ConversationImage,
) -> Result<bool, InferenceError> {
    if !same_image_role(scope.checkout.as_ref(), image) {
        return Ok(false);
    }
    let requester = scope.requester_user_id.ok_or(InferenceError::Forbidden)?;
    let resolved = resolve_chat_image(
        db,
        scope.room_id,
        agent,
        requester,
        image.binding.role_id,
        &image.uri,
    )
    .await?;
    Ok(resolved == Some(image.binding.file_id))
}

pub(super) async fn deep_image(
    db: &mut Transaction<'_, Postgres>,
    claim: &DeepClaim,
) -> Result<Option<ConversationImage>, InferenceError> {
    let message = sqlx::query_scalar::<_, Uuid>(
        "SELECT d.message_id FROM public.deep_submissions d
         JOIN public.messenger_messages m ON m.id=d.message_id
         WHERE d.id=$1 AND d.session_id=$2 AND m.metadata ? 'rust_native_image' FOR SHARE OF d,m",
    )
    .bind(claim.submission_id)
    .bind(claim.session_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if let Some(message) = message {
        return bound_image(db, &[message])
            .await?
            .map(Some)
            .ok_or(InferenceError::Forbidden);
    }
    Ok(None)
}

/// Bind an uploaded Chat image to the exact native Deep lease before the
/// embedded harness reads it or forwards an Anthropic request.
pub(crate) async fn authorize_claude_image(
    db: &mut Transaction<'_, Postgres>,
    claim: &DeepClaim,
    encryption: &Encryption,
    source: &ConversationImage,
) -> Result<ConversationAuthority, InferenceError> {
    if claim.driver != DeepDriver::ClaudeEmbedded {
        return Err(InferenceError::Forbidden);
    }
    let room: Uuid = sqlx::query_scalar("SELECT room_id FROM public.deep_sessions WHERE id=$1")
        .bind(claim.session_id)
        .fetch_optional(&mut **db)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
    if !lock_text_room(db, room).await? {
        return Err(InferenceError::Forbidden);
    }
    let current = authorize_deep(db, claim, Some(encryption)).await?;
    let target: Option<Value> = sqlx::query_scalar(
        "SELECT s.target FROM public.deep_sessions s
            JOIN public.agents a ON a.id=s.agent_id AND a.agent_driver='claude_embedded' AND a.deleted_at IS NULL
            JOIN public.llms m ON m.id=$2 AND m.input_image AND m.deleted_at IS NULL
            WHERE s.id=$1 AND s.closed_at IS NULL FOR SHARE OF s,m",
    )
    .bind(claim.session_id)
    .bind(claim.model_id)
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if !target.as_ref().is_some_and(|target| {
        supports_target(target, claim.agent_id, current.checkout.as_ref())
    })
        || deep_image(db, claim).await?.as_ref() != Some(source)
        || !can_read(db, &current, claim.agent_id, source).await?
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(current)
}
