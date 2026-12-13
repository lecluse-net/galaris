//! The existing Chat message route for native, direct text conversations.

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        agent::dialogue::lock_human_dialogue_for_role,
        conversation::{
            deep_text_admission::{self as deep, Mode},
            text_admission::{self, TextRejection, Turn},
            work_command::{self, admission as work_admission},
        },
        harness::contracts::InferenceError,
        llm::store::InferenceStore,
        messenger::native_input::{self as journal, Receipt, TextInput, WorkInput},
    },
    core::{
        authorize,
        http::{ApiError, AppState},
        params::crypto::Encryption,
        user::Actor,
    },
};

mod dictation;
mod draft;
pub(crate) use draft::snapshot_routes as draft_routes;

const SEND: &str = "CHAT_SEND";

type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/chat/rooms/{room_id}/messages", post(create))
        .merge(super::desktop_screen::routes())
        .merge(dictation::routes())
        .merge(draft::routes())
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ComposerFormat {
    Composer,
    ComposerWithTopic,
}

impl ComposerFormat {
    fn code(self) -> &'static str {
        match self {
            Self::Composer => "composer",
            Self::ComposerWithTopic => "composer_with_topic",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MessageCreate {
    client_message_id: Uuid,
    #[serde(default)]
    text: String,
    text_format: Option<ComposerFormat>,
    expected_deep: Option<bool>,
    reply_to_message_id: Option<Uuid>,
    #[serde(default)]
    language: String,
    draft_revision: Option<u32>,
    draft_file_keys: Option<Vec<Uuid>>,
    topic_id: Option<Uuid>,
    reasoning_effort_override: Option<String>,
    #[serde(default)]
    work_requested: bool,
    #[serde(default)]
    resource_uris: Vec<String>,
    displayed_document_id: Option<Uuid>,
    displayed_repository_id: Option<Uuid>,
    project_task_id: Option<i32>,
    object_uri: Option<String>,
    context_text: Option<String>,
    document_focus: Option<Value>,
    process_editor_context: Option<Value>,
    #[serde(default)]
    document_editor: bool,
}

impl MessageCreate {
    fn prompt<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str> {
        if self.object_uri.is_some() || self.context_text.is_some() {
            let mut prompt = text.to_owned();
            if let Some(uri) = &self.object_uri {
                prompt.push_str(&format!("\n\n[Current object: {uri}]"));
            }
            if let Some(context) = &self.context_text {
                prompt.push_str("\n\n");
                prompt.push_str(context);
            }
            return prompt.into();
        }
        match self.project_task_id {
            Some(id) => format!("{text}\n\n[Project task: galaris://project_task/{id}]").into(),
            None => text.into(),
        }
    }

    fn draft_key(&self) -> Option<Uuid> {
        self.draft_file_keys.as_ref()?.first().copied()
    }

    fn validate(&self, multipart: bool) -> Result<(), Rejection> {
        if (self.text.trim().is_empty()
            && self.resource_uris.is_empty()
            && self.draft_key().is_none()
            && self.draft_revision.is_none()
            && !multipart)
            || self.text.contains('\0')
            || self.text.chars().count() > 100_000
            || self.language.chars().count() > 10
            || self.draft_revision.is_some_and(|r| r >= i32::MAX as u32)
        {
            return Err(Rejection::Invalid("A valid text message is required."));
        }
        if self.object_uri.as_ref().is_some_and(|uri| uri.len() > 512 || uri.chars().any(char::is_control))
            || self.context_text.as_ref().is_some_and(|text| text.len() > 200_000 || text.contains('\0'))
            || (self.project_task_id.is_some() && (self.object_uri.is_some() || self.context_text.is_some()))
        {
            return Err(Rejection::Invalid("Invalid conversation context."));
        }
        if self.project_task_id.is_some_and(|id| id <= 0 || self.displayed_repository_id.is_some()) {
            return Err(Rejection::Invalid("Invalid project task context."));
        }
        if self.topic_id.is_some()
            || self.resource_uris.len() > 1
            || self
                .draft_file_keys
                .as_ref()
                .is_some_and(|keys| keys.len() > 1)
            || (self.draft_key().is_some() && !self.resource_uris.is_empty())
            || self.displayed_document_id.is_some()
            || self.document_focus.is_some()
            || self.process_editor_context.is_some()
            || self.document_editor
        {
            return Err(Rejection::Unsupported);
        }
        Ok(())
    }

    fn work(&self) -> Result<WorkInput<'_>, Rejection> {
        let reasoning_effort_override = match self.reasoning_effort_override.as_deref() {
            Some("minimal") => Some("low"),
            effort @ (None | Some("none" | "low" | "medium" | "high" | "xhigh" | "max")) => effort,
            Some(_) => return Err(Rejection::Invalid("Invalid Work reasoning effort.")),
        };
        Ok(WorkInput {
            requested: self.work_requested,
            reasoning_effort_override,
        })
    }
}

fn contains_directive(text: &str) -> bool {
    crate::app::dispatch::directives(text).any(|(_, directive)| {
        matches!(
            directive.to_ascii_lowercase().as_str(),
            "deep"
                | "work"
                | "exec"
                | "plan"
                | "standard"
                | "high"
                | "eff"
                | "effort"
                | "approve"
                | "topic"
        )
    })
}

#[derive(Debug)]
enum Rejection {
    Denied,
    Disabled,
    Invalid(&'static str),
    Unsupported,
    Busy,
    DraftConflict(&'static str),
    DraftFileUnavailable,
    Upload(ApiError),
    IdConflict,
    ModeChanged(bool),
    Unavailable,
    Storage(sqlx::Error),
    Inference(InferenceError),
}

impl From<sqlx::Error> for Rejection {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

impl From<TextRejection> for Rejection {
    fn from(error: TextRejection) -> Self {
        match error {
            TextRejection::ModeChanged(enabled) => Self::ModeChanged(enabled),
            TextRejection::Unsupported => Self::Unsupported,
            TextRejection::Busy => Self::Busy,
            TextRejection::ModelUnavailable => Self::Unavailable,
            TextRejection::Storage(error) => Self::Storage(error),
            TextRejection::Inference(error) => Self::Inference(error),
        }
    }
}

impl IntoResponse for Rejection {
    fn into_response(self) -> Response {
        let (status, detail) =
            match self {
                Self::Denied | Self::Inference(InferenceError::Forbidden) => {
                    (StatusCode::FORBIDDEN, "Chat room access denied.")
                }
                Self::Disabled => (StatusCode::SERVICE_UNAVAILABLE, "Chat is disabled."),
                Self::Invalid(detail) => (StatusCode::UNPROCESSABLE_ENTITY, detail),
                Self::Unsupported => (
                    StatusCode::CONFLICT,
                    "This message requires a Chat capability unavailable in the Rust backend.",
                ),
                Self::Busy => (
                    StatusCode::CONFLICT,
                    "A conversation is already in progress.",
                ),
                Self::DraftConflict(detail) => (StatusCode::CONFLICT, detail),
                Self::Upload(error)=>return error.into_response(),
                Self::DraftFileUnavailable => return (
                    StatusCode::CONFLICT,
                    Json(json!({"detail":{"code":"draft_file_unavailable","message":"An attachment has not finished uploading"}})),
                ).into_response(),
                Self::IdConflict => (StatusCode::CONFLICT, "Client message ID is already in use."),
                Self::ModeChanged(enabled) => return (
                    StatusCode::CONFLICT,
                    Json(json!({"detail": {"code": "chat_mode_changed", "deep_enabled": enabled}})),
                )
                    .into_response(),
                Self::Unavailable => (
                    StatusCode::CONFLICT,
                    "The room agent or its conversation model is unavailable.",
                ),
                Self::Storage(error) => return ApiError::from(error).into_response(),
                Self::Inference(error) => {
                    tracing::warn!(%error, "Native Chat inference admission failed");
                    return ApiError::internal().into_response();
                }
            };
        ApiError::new(status, detail).into_response()
    }
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    Path(room_id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<MessageCreate>,
) -> Response {
    if let Err(error) = authorize::require_any(&state.pool, &actor, &headers, &[SEND]).await {
        return error.into_response();
    }
    match submit(
        &state.pool,
        state.encryption.as_deref(),
        &actor,
        room_id,
        &body,
        super::desktop_screen::identity(&actor, &headers),
        #[cfg(target_os = "linux")]
        None,
    )
    .await
    {
        Ok(receipt) => (StatusCode::CREATED, Json(receipt)).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn submit(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    actor: &Actor,
    room_id: Uuid,
    body: &MessageCreate,
    desktop: Option<Uuid>,
    #[cfg(target_os = "linux")] incoming: Option<draft::Incoming>,
) -> Result<Receipt, Rejection> {
    #[cfg(target_os = "linux")]
    let upload = incoming.as_ref().map(draft::Incoming::signature);
    #[cfg(not(target_os = "linux"))]
    let upload: Option<Value> = None;
    body.validate(upload.is_some())?;
    let work = body.work()?;
    let mut db = pool.begin().await?;
    let target = journal::lock_target(&mut db, room_id, actor.user.id)
        .await
        .map_err(Rejection::Inference)?
        .ok_or(Rejection::Denied)?;
    let language = lock_chat_grant(&mut db, actor, SEND)
        .await?
        .ok_or(Rejection::Denied)?;
    if !lock_human_dialogue_for_role(&mut db, target.agent_id, target.requester, actor.role_id)
        .await?
    {
        return Err(Rejection::Denied);
    }
    if !journal::channel_enabled(&mut db).await? {
        return Err(Rejection::Disabled);
    }
    if !journal::target_enabled(&mut db, &target).await? {
        return Err(Rejection::Unavailable);
    }
    let reply = match body.reply_to_message_id {
        Some(id) => Some(journal::resolve_reply(&mut db, &target, id).await?.ok_or(
            Rejection::Invalid("The replied-to message is inaccessible."),
        )?),
        None => None,
    };
    let default_language = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name = 'DEFAULT_LANGUAGE'",
    )
    .fetch_optional(&mut *db)
    .await?
    .flatten();
    let language = language
        .as_deref()
        .and_then(language_code)
        .or_else(|| language_code(&body.language))
        .or_else(|| default_language.as_deref().and_then(language_code))
        .unwrap_or("en");
    let existing = journal::existing(&mut db, &target, body.client_message_id).await?;
    let (draft_completion, draft_key) = if let Some(row) = existing.as_ref() {
        let key = if body.draft_file_keys.is_none() && body.draft_revision.is_some() {
            row.draft_key()
        } else {
            body.draft_key()
        };
        (draft::Completion::Preserve, key)
    } else {
        draft::verify(&mut db, actor, room_id, body, upload.as_ref()).await?
    };
    let attachment = upload.or_else(|| draft_key.map(|key| json!(key)));
    if attachment.is_some() && !body.resource_uris.is_empty() {
        return Err(Rejection::Unsupported);
    }
    if attachment.is_none() && body.text.trim().is_empty() && body.resource_uris.is_empty() {
        return Err(Rejection::Invalid("A valid text message is required."));
    }
    if existing
        .as_ref()
        .is_some_and(|row| row.attachment_source() != attachment.as_ref())
    {
        return Err(Rejection::IdConflict);
    }
    // A replay must not need the private alias consumed by the first send.
    let claimed = match (draft_key, &existing) {
        (Some(key), None) => Some(draft::claim_image(&mut db, actor, room_id, key).await?),
        _ => None,
    };
    #[cfg(target_os = "linux")]
    let registration = match (&incoming, &existing) {
        (Some(item), None) if claimed.is_none() => Some(item.register(&mut db).await?),
        _ => None,
    };
    #[cfg(target_os = "linux")]
    let claimed = claimed.or_else(|| registration.as_ref().map(|(id, _)| *id));
    let resources = match (&attachment, claimed, &existing) {
        (_, Some(id), _) => vec![target.file_uri(id)],
        (Some(_), _, Some(row)) => vec![row.draft_uri().ok_or(Rejection::IdConflict)?.to_owned()],
        _ => body.resource_uris.clone(),
    };
    // Bind retries to the same context without copying editor text into the journal.
    let context_hash = (body.object_uri.is_some() || body.context_text.is_some()).then(|| {
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(json!([body.object_uri, body.context_text]).to_string()))
    });
    let raw = TextInput {
        client_id: body.client_message_id,
        text: &body.text,
        format: body.text_format.map(ComposerFormat::code),
        expected_deep: body.expected_deep,
        reply: reply.as_ref().map(journal::Anchor::remote_id),
        language,
        resource_uris: &resources,
        displayed_repository: body.displayed_repository_id,
        project_task_id: body.project_task_id,
        context_hash: context_hash.as_deref(),
        context_service: body.object_uri.as_deref().and_then(super::context::service)
            .or(body.project_task_id.map(|_| "project")),
    };
    let standard = TextInput {
        text: if body.text_format.is_some() {
            body.text.trim()
        } else {
            &body.text
        },
        format: body.text_format.map(|_| "standard"),
        ..raw
    };
    if let Some(existing) = existing {
        return if existing.matches(&target, &standard, work)
            || existing.matches(&target, &raw, work)
        {
            Ok(existing.receipt(&target))
        } else {
            Err(Rejection::IdConflict)
        };
    }
    let mode = deep::mode(
        &mut db,
        room_id,
        raw.text,
        raw.expected_deep,
        !raw.resource_uris.is_empty(),
    )
    .await?;
    let pending = if matches!(mode, Mode::Standard) {
        journal::pending_interaction(&mut db, &target).await?
    } else {
        None
    };
    let answer = pending.is_some();
    let model_turn = matches!(pending, Some(journal::PendingInteraction::Process|journal::PendingInteraction::Choice(_)));
    if !matches!(pending, Some(journal::PendingInteraction::Other))
        && reply.as_ref().is_some_and(|anchor| anchor.clarification)
    {
        return Err(Rejection::IdConflict);
    }
    if answer && (work.requested() || !raw.resource_uris.is_empty() || contains_directive(raw.text))
    {
        return Err(Rejection::Unsupported);
    }
    if raw.displayed_repository.is_some() && !matches!(mode, Mode::Deep { .. }) {
        return Err(Rejection::Unsupported);
    }
    let input = if matches!(mode, Mode::Standard) {
        &standard
    } else {
        &raw
    };
    let direct_work =
        if matches!(mode, Mode::Standard) && (work.requested() || contains_directive(input.text)) {
            if reply.is_some() || !input.resource_uris.is_empty() {
                return Err(Rejection::Unsupported);
            }
            let command = work_command::parse_directive(input.text, work.requested())
                .ok_or(Rejection::Unsupported)?;
            if !crate::app::work::chat_admission::valid_source_text(input.text) {
                return Err(Rejection::Unsupported);
            }
            Some(command)
        } else if work.requested() {
            return Err(Rejection::Unsupported);
        } else {
            None
        };
    let image = if let [uri] = input.resource_uris {
        if !matches!(mode, Mode::Standard | Mode::Deep { .. })
            || crate::core::storage::configured_image_root().is_none()
        {
            return Err(Rejection::Unsupported);
        }
        let role_id = actor.role_id.ok_or(Rejection::Denied)?;
        let file_id = if let Some(image) = claimed {
            image
        } else {
            crate::app::file_share::resolve_chat_image(
                &mut db,
                room_id,
                target.agent_id,
                target.requester,
                role_id,
                uri,
            )
            .await
            .map_err(Rejection::Inference)?
            .ok_or(Rejection::Denied)?
        };
        Some(journal::ImageBinding { file_id, role_id })
    } else {
        None
    };
    let source = super::desktop_screen::live_source(&mut db, actor, desktop).await?;
    let message_id = journal::insert_with_work(&mut db, &target, input, image.as_ref(), work, source)
        .await.map_err(Rejection::Inference)?
        .ok_or(Rejection::IdConflict)?;
    if let (Some(source), Some(id), Some(binding)) = (attachment, claimed, image.as_ref()) {
        journal::publish_image(&mut db, &target, message_id, source, id).await?;
        // Check the new binding against exactly the policy the worker uses.
        let current = crate::app::file_share::resolve_chat_image(
            &mut db,
            room_id,
            target.agent_id,
            target.requester,
            binding.role_id,
            &resources[0],
        )
        .await
        .map_err(Rejection::Inference)?;
        if current != Some(id) {
            return Err(Rejection::Denied);
        }
        // An explicit key alone publishes the file, not the draft. The private
        // reference stays available until the browser removes it.
        if let Some(key) = draft_key && body.draft_revision.is_some() {
            draft::release_image(&mut db, actor, room_id, key, id).await?;
        }
    }
    let store = InferenceStore::new(pool.clone());
    match mode {
        Mode::Standard if answer && !model_turn => {
            use crate::app::work::{LaunchError, native_text::answer_clarification};
            if let Some(journal::PendingInteraction::Goal(id)) = pending {
                Box::pin(crate::app::goal::mcp::question::answer(
                    pool,
                    &mut db,
                    encryption.ok_or(Rejection::Unsupported)?,
                    &target,
                    id,
                    message_id,
                    reply.as_ref().map(journal::Anchor::id),
                    input.text,
                ))
                .await
            } else {
                answer_clarification(
                    &mut db,
                    &store,
                    &target,
                    message_id,
                    reply.as_ref().map(journal::Anchor::id),
                    input.text,
                    encryption,
                )
                .await
            }
            .map_err(|error| match error {
                LaunchError::Storage(error) => Rejection::Storage(error),
                LaunchError::Inference(error) => Rejection::Inference(error),
                LaunchError::Forbidden => Rejection::Denied,
                LaunchError::Conflict => Rejection::Busy,
                _ => Rejection::Unsupported,
            })?;
        }
        Mode::Standard if direct_work.is_some() => {
            let (effort, demand) = direct_work.ok_or(Rejection::Unsupported)?;
            work_admission::admit(
                &mut db,
                &store,
                &target,
                work_admission::Command {
                    message_id,
                    raw: input.text,
                    demand: &body.prompt(&demand),
                    language,
                    effort,
                    reasoning_effort_override: work.reasoning_effort_override,
                    role_id: actor.role_id,
                },
                encryption,
            )
            .await?;
        }
        Mode::Standard => {
            let plan = text_admission::prepare(&mut db, &store, &target, language).await?;
            text_admission::admit(
                &mut db,
                &store,
                &target,
                plan,
                Turn {
                    message_id,
                    text: &body.prompt(input.text),
                    language,
                    reply: reply.as_ref(),
                    image_uri: input.resource_uris.first().map(String::as_str),
                },
            )
            .await?;
            if let Some(journal::PendingInteraction::Choice(id))=pending {
                Box::pin(crate::app::messenger::choices::seal(&mut db,encryption.ok_or(Rejection::Unsupported)?,actor,&target,
                    id,message_id,body.reply_to_message_id,input.text)).await.map_err(|err| match err {InferenceError::InvalidRequest(detail)=>Rejection::Invalid(detail),e=>Rejection::Inference(e)})?;
            }
        }
        Mode::Toggle { enabled } => {
            deep::toggle(&mut db, &target, message_id, enabled, language, encryption).await?;
        }
        Mode::Deep { prompt } => {
            deep::admit_for_requester_role(
                &mut db,
                &store,
                &target,
                Turn {
                    message_id,
                    text: &body.prompt(prompt),
                    language,
                    reply: reply.as_ref(),
                    image_uri: input.resource_uris.first().map(String::as_str),
                },
                encryption,
                input.displayed_repository,
                actor.role_id,
            )
            .await?;
        }
        Mode::Redirect { prompt } => {
            deep::admit_redirect(
                &mut db,
                &target,
                message_id,
                &body.prompt(prompt),
                reply.as_ref(),
                language,
                encryption,
                actor.role_id,
            )
            .await?;
        }
    }
    draft::finish(&mut db, actor, room_id, draft_completion, input.client_id).await?;
    let receipt = journal::existing(&mut db, &target, input.client_id)
        .await?
        .ok_or(Rejection::Inference(InferenceError::Storage))?
        .receipt(&target);
    #[cfg(target_os = "linux")]
    if let (Some(item), Some((id, disk))) = (incoming, registration) {
        item.commit(db, id, disk).await?;
        return Ok(receipt);
    }
    db.commit().await?;
    Ok(receipt)
}

/// Bind the Chat privilege to live identity, assignment and grant rows.
/// API tokens and legacy sessions follow the existing authorization behavior.
pub(super) async fn lock_chat_grant(
    db: &mut Tx<'_>,
    actor: &Actor,
    privilege: &str,
) -> Result<Option<Option<String>>, sqlx::Error> {
    let language = sqlx::query_scalar(
        "SELECT human.language FROM public.users human
         JOIN public.assignments assignment ON assignment.user_id = human.id AND assignment.deleted_at IS NULL
         JOIN public.role_privileges role_grant ON role_grant.role_id = assignment.role_id
         JOIN public.privileges p ON p.id = role_grant.privilege_id AND p.code = $3
         WHERE human.id = $1 AND human.is_active AND ($2::integer IS NULL OR assignment.role_id = $2)
           AND ($4::integer IS NULL OR human.auth_version = $4)
         ORDER BY assignment.id LIMIT 1 FOR SHARE OF human, assignment, role_grant, p",
    ).bind(actor.user.id).bind(actor.role_id).bind(privilege)
     .bind(actor.web_session.then_some(actor.auth_version)).fetch_optional(&mut **db).await?;
    if let Some(family) = &actor.session_family {
        let session = sqlx::query_scalar::<_, bool>(
            "SELECT true FROM public.user_refresh_sessions WHERE user_id = $1 AND family_id = $2
             AND revoked_at IS NULL AND expires_at > clock_timestamp() LIMIT 1 FOR SHARE",
        )
        .bind(actor.user.id)
        .bind(family)
        .fetch_optional(&mut **db)
        .await?;
        if session.is_none() {
            return Ok(None);
        }
    }
    Ok(language)
}

pub(super) fn language_code(value: &str) -> Option<&'static str> {
    match value
        .trim()
        .split('-')
        .next()?
        .to_ascii_lowercase()
        .as_str()
    {
        "en" => Some("en"),
        "fr" => Some("fr"),
        "zh" => Some("zh"),
        _ => None,
    }
}

#[cfg(test)]
pub(super) mod tests;
