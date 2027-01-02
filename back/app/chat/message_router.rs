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
#[cfg(test)]
use sqlx::PgPool;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        agent::dialogue::lock_human_dialogue_for_role,
        conversation::{
            deep_text_admission::{self as deep, Mode},
            text_admission::{self, ModelIssue, TextRejection},
            work_command::{self, admission as work_admission},
        },
        inference::contracts::{InferenceError, ModelSetting},
        inference::store::InferenceStore,
        messenger::native_input::{self as journal, PendingInteraction, Receipt, TextInput, WorkInput},
    },
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
};

mod dictation;
mod draft;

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

#[derive(Default, Deserialize)]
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
    fn normalize(&mut self) {
        let mut uris = std::collections::HashSet::new();
        self.resource_uris.retain(|uri| !uri.is_empty() && uris.insert(uri.clone()));
        if let Some(keys) = self.draft_file_keys.as_mut() {
            let mut ids = std::collections::HashSet::new();
            keys.retain(|key| ids.insert(*key));
        }
    }

    // Treat editor selections like the other user-supplied context. They
    // are not grants to read a document, modify a process or mount a repo.
    fn editor_context(&self) -> Option<Value> {
        (self.displayed_document_id.is_some() || self.document_focus.is_some()
            || self.process_editor_context.is_some() || self.document_editor)
            .then(|| json!({
                "displayed_document_id": self.displayed_document_id,
                "document_focus": self.document_focus,
                "process_editor_context": self.process_editor_context,
                "document_editor": self.document_editor,
            }))
    }

    fn context_hash(&self) -> Option<String> {
        use sha2::{Digest, Sha256};
        let editor = self.editor_context();
        if self.object_uri.is_none() && self.context_text.is_none() && editor.is_none() {
            return None;
        }
        // Keep receipts from before editor support replayable.
        let mut context = vec![json!(self.object_uri), json!(self.context_text)];
        context.extend(editor);
        Some(hex::encode(Sha256::digest(Value::Array(context).to_string())))
    }

    fn prompt(&self, text: &str) -> String {
        let mut prompt = text.to_owned();
        if let Some(uri) = &self.object_uri {
            prompt.push_str(&format!("\n\n[Current object: {uri}]"));
        }
        if let Some(context) = &self.context_text {
            prompt.push_str("\n\n");
            prompt.push_str(context);
        }
        if let Some(id) = self.project_task_id {
            prompt.push_str(&format!("\n\n[Project task: galaris://task/{id}]"));
        }
        if let Some(id) = self.displayed_repository_id {
            prompt.push_str(&format!("\n\n[Displayed repository: galaris://code/{id}]"));
        }
        if let Some(id) = self.displayed_document_id {
            prompt.push_str(&format!("\n\n[Displayed document: document://{id}]"));
        }
        if let Some(editor) = self.editor_context() {
            prompt.push_str(&format!("\n\n[User-provided editor context: {editor}]"));
        }
        prompt
    }

    fn standard_text(&self) -> std::borrow::Cow<'_, str> {
        if self.topic_id.is_some()
            || matches!(self.text_format, Some(ComposerFormat::ComposerWithTopic))
        {
            let mut start = 0;
            let mut text = String::new();
            for (offset, tag) in crate::app::dispatch::directives(&self.text) {
                if tag.eq_ignore_ascii_case("topic") {
                    text.push_str(&self.text[start..offset]);
                    let tail = &self.text[offset + 1 + tag.len()..];
                    start = self.text.len() - tail.trim_start_matches([' ', '\t']).len();
                }
            }
            if start != 0 {
                text.push_str(&self.text[start..]);
                return std::borrow::Cow::Owned(text.trim().to_owned());
            }
        }
        if self.text_format.is_some() {
            self.text.trim().into()
        } else {
            self.text.as_str().into()
        }
    }

    fn validate(&self, multipart: bool) -> Result<(), Rejection> {
        if (self.text.trim().is_empty()
            && self.resource_uris.is_empty()
            && self.draft_file_keys.as_ref().is_none_or(Vec::is_empty)
            && self.draft_revision.is_none()
            && !multipart)
            || self.text.contains('\0')
            || self.draft_revision.is_some_and(|r| r >= i32::MAX as u32)
        {
            return Err(Rejection::Invalid("A valid text message is required."));
        }
        if self.object_uri.as_ref().is_some_and(|uri| uri.contains('\0'))
            || self.context_text.as_ref().is_some_and(|text| text.contains('\0'))
        {
            return Err(Rejection::Invalid("Invalid conversation context."));
        }
        if self.resource_uris.iter().any(|uri| uri.contains('\0')) {
            return Err(Rejection::Invalid("Invalid attachment selection."));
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
    QuestionConflict(&'static str),
    AnswerConflict(&'static str),
    DraftConflict(&'static str),
    DraftFileUnavailable,
    Upload(ApiError),
    IdConflict,
    ModeChanged(bool),
    ChannelDisabled,
    AttachmentStorageUnavailable,
    ModelUnavailable(ModelIssue),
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
            TextRejection::ModelUnavailable(issue) => Self::ModelUnavailable(issue),
            TextRejection::Storage(error) => Self::Storage(error),
            TextRejection::Inference(error) => Self::Inference(error),
        }
    }
}

// Keep a readable detail for API clients and a stable reason for translated Chat notices.
fn configuration_error(code: &'static str, detail: &str) -> Response {
    ApiError::new(StatusCode::CONFLICT, detail).with_code(code).into_response()
}

fn model_error(issue: ModelIssue) -> Response {
    let (code, detail) = match issue {
        ModelIssue::Setting(setting) => {
            let code = match setting {
                ModelSetting::Profile => "chat_profile_unavailable",
                ModelSetting::Low => "chat_low_model_unavailable",
                ModelSetting::Standard => "chat_standard_model_unavailable",
                ModelSetting::High => "chat_high_model_unavailable",
            };
            (code, setting.message("en"))
        }
        ModelIssue::Deep => (
            "chat_deep_model_unavailable",
            "Deep cannot use the agent’s Standard text model. Check the model and provider settings.",
        ),
        ModelIssue::Work => (
            "chat_work_model_unavailable",
            "This agent cannot start the Work. Check the execution and dispatch models in its profile.",
        ),
        ModelIssue::ImageInput => (
            "chat_image_input_unavailable",
            "This conversation cannot process the image. Choose a model that accepts images or send the message without it.",
        ),
    };
    configuration_error(code, detail)
}

impl IntoResponse for Rejection {
    fn into_response(self) -> Response {
        let (status, detail) =
            match self {
                Self::Denied => (StatusCode::FORBIDDEN, "Chat room access denied."),
                Self::Inference(InferenceError::Forbidden) => {
                    tracing::warn!(stage = "inference", "Chat message admission denied");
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
                Self::QuestionConflict(language) => (
                    StatusCode::CONFLICT,
                    match language {
                        "fr" => "Impossible de rattacher cette réponse à une question en attente. Utilisez « Répondre » sur la question actuelle ou sa relance.",
                        "zh" => "无法将此答复与待处理的问题关联。请在当前问题或其提醒上选择“回复”。",
                        _ => "This reply could not be matched to a pending question. Use Reply on the current question or its reminder.",
                    },
                ),
                Self::AnswerConflict(language) => (
                    StatusCode::CONFLICT,
                    match language {
                        "fr" => "La réponse n’a pas pu être enregistrée. Vérifiez que la question est toujours en attente, puis réessayez.",
                        "zh" => "未能保存答复。请确认问题仍待回复，然后重试。",
                        _ => "The answer could not be saved. Check that the question is still pending and try again.",
                    },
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
                Self::ModelUnavailable(issue) => return model_error(issue),
                Self::ChannelDisabled => return configuration_error(
                    "chat_channel_disabled",
                    "Chat is disabled for this agent. Check the agent’s Chat connection.",
                ),
                Self::AttachmentStorageUnavailable => return configuration_error(
                    "chat_attachment_storage_unavailable",
                    "Chat cannot access attachment storage. Ask an administrator to check file storage.",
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
    Json(mut body): Json<MessageCreate>,
) -> Response {
    if let Err(error) = authorize::require_any(&state.pool, &actor, &headers, &[SEND]).await {
        return error.into_response();
    }
    body.normalize();
    match submit(
        &state,
        &actor,
        room_id,
        &body,
        super::desktop_screen::identity(&actor, &headers),
        None,
        #[cfg(target_os = "linux")]
        Vec::new(),
    )
    .await
    {
        Ok(receipt) => (StatusCode::CREATED, Json(receipt)).into_response(),
        Err(error) => error.into_response(),
    }
}

fn native_file(uri: &str) -> bool {
    uri.starts_with("chat://") || crate::app::file_share::attachment_ids(uri).is_some()
}

// Resolve provider references outside the admission transaction. They remain
// references only and every subsequent read still requires the provider's ACL.
async fn check_references(
    state: &AppState,
    actor: &Actor,
    room: Uuid,
    body: &MessageCreate,
) -> Result<Option<(i32, bool)>, Rejection> {
    if body.resource_uris.iter().all(|uri| native_file(uri)) {
        return Ok(None);
    }
    let mut db = state.pool.begin().await?;
    let target = journal::text_target(&mut db, room, actor.user.id)
        .await
        .map_err(Rejection::Inference)?
        .ok_or(Rejection::Denied)?;
    if !lock_human_dialogue_for_role(&mut db, target.agent_id, target.requester, actor.role_id)
        .await?
    {
        return Err(Rejection::Denied);
    }
    let replay = journal::existing(&mut db, &target, body.client_message_id)
        .await?
        .is_some();
    db.commit().await?;
    if !replay {
            for uri in body.resource_uris.iter().filter(|uri| !native_file(uri)) {
                if !crate::app::file_share::can_attach_in_chat(state, actor, target.agent_id, uri)
                    .await
                {
                    return Err(Rejection::Denied);
                }
            }

    }
    Ok(Some((target.agent_id, replay)))
}

use crate::app::voice::browser::Pipeline;

/// Speech is a composer input. The same transaction owns admission, permissions,
/// pending questions, topic, memory, tools, and publication for both media.
pub(super) async fn submit_voice(ctx: &Pipeline, id: Uuid, text: String) -> Result<Uuid, StatusCode> {
    let body = MessageCreate {
        client_message_id: id, text, language: ctx.language.clone(), ..Default::default()
    };
    Box::pin(submit(&ctx.state, &ctx.actor, ctx.room, &body, None, Some(ctx),
        #[cfg(target_os = "linux")] Vec::new(),
    )).await.map(|receipt| receipt.id).map_err(|error| error.into_response().status())
}

async fn submit(
    state: &AppState,
    actor: &Actor,
    room_id: Uuid,
    body: &MessageCreate,
    desktop: Option<Uuid>,
    voice: Option<&Pipeline>,
    #[cfg(target_os = "linux")] incoming: Vec<draft::Incoming>,
) -> Result<Receipt, Rejection> {
    #[cfg(target_os = "linux")]
    let uploads: Vec<Value> = incoming.iter().map(draft::Incoming::signature).collect();
    #[cfg(not(target_os = "linux"))]
    let uploads: Vec<Value> = Vec::new();
    let pool = &state.pool;
    #[cfg(test)]
    crate::subscribe_response_events();
    let encryption = state.encryption.as_deref();
    body.validate(!uploads.is_empty())?;
    let work = body.work()?;
    let checked = check_references(state, actor, room_id, body).await?;
    use crate::app::messenger::questions;
    let routing = if !work.requested() && !contains_directive(&body.standard_text()) && body.expected_deep!=Some(true) {
        let files=!uploads.is_empty() || !body.resource_uris.is_empty() ||
            body.draft_file_keys.as_ref().is_some_and(|keys|!keys.is_empty());
        Box::pin(questions::classify(state,actor,room_id,body.client_message_id,
            body.reply_to_message_id,&body.standard_text(),files)).await?
    } else {questions::Routing::Legacy};
    let mut db = pool.begin().await?;
    let denied = |stage: &'static str| {
        tracing::warn!(stage, "Chat message admission denied");
        Rejection::Denied
    };
    let language = authorize::lock_grant_language(&mut db, actor, &[SEND])
        .await?
        .ok_or_else(|| denied("send_grant"))?;
    let mut target = if voice.is_some() {
        journal::lock_target(&mut db, room_id, actor.user.id).await
    } else {
        journal::lock_post_target(&mut db, room_id, actor.user.id).await
    }
    .map_err(Rejection::Inference)?
    .ok_or_else(|| denied("room_membership"))?;
    if checked.is_some_and(|(agent, _)| agent != target.agent_id) {
        return Err(Rejection::Denied);
    }
    if !lock_human_dialogue_for_role(&mut db, target.agent_id, target.requester, actor.role_id)
        .await?
    {
        return Err(denied("agent_dialogue"));
    }
    if !journal::channel_enabled(&mut db).await? {
        return Err(Rejection::Disabled);
    }
    if !journal::target_enabled(&mut db, &target).await? {
        return Err(Rejection::ChannelDisabled);
    }
    if let Some(ctx) = voice {
        ctx.authorize_in(&mut db).await.map_err(|_| Rejection::Denied)?;
        if ctx.agent != target.agent_id { return Err(Rejection::Denied); }
    }
    let reply = match body.reply_to_message_id {
        Some(id) => Some(journal::resolve_reply(&mut db, &target, id).await?.ok_or(
            Rejection::Invalid("The replied-to message is inaccessible."),
        )?),
        None => None,
    };
    // Most messages already carry a recognized language. Only fetch the
    // installation fallback when neither the account nor the input supplies it.
    let language = match language.as_deref().and_then(language_code).or_else(|| language_code(&body.language)) {
        Some(code) => code,
        None => crate::core::params::stored_value_in(&mut *db, "DEFAULT_LANGUAGE")
            .await?
            .as_deref()
            .and_then(language_code)
            .unwrap_or("en"),
    };
    let existing = journal::existing(&mut db, &target, body.client_message_id).await?;
    if matches!(checked, Some((_, true))) && existing.is_none() {
        return Err(Rejection::IdConflict);
    }
    let (draft_completion, selection) = if existing.is_some() {
        (draft::Completion::Preserve, Vec::new())
    } else {
        draft::verify(&mut db, actor, room_id, body, &uploads).await?
    };

    // Bind retries to the request, even if a concurrent draft upload supplied
    // the actual file. A replay no longer has access to consumed private keys.
    let mut parts: Vec<Value> = body
        .draft_file_keys
        .iter()
        .flatten()
        .map(|key| json!(key))
        .collect();
    if body.draft_file_keys.is_none() && body.draft_revision.is_some() {
        if let Some(row) = &existing {
            if let Some(source) = row.attachment_source() {
                parts = source
                    .as_array()
                    .cloned()
                    .unwrap_or_else(|| vec![source.clone()]);
                if !parts.iter().all(Value::is_string) {
                    return Err(Rejection::IdConflict);
                }
            }
        } else {
            for item in &selection {
                if let draft::Selection::Private(key) = item {
                    parts.push(json!(key));
                }
            }
        }
    }
    parts.extend(uploads);
    let attachment = match parts.len() {
        0 => None,
        1 => parts.pop(),
        _ => Some(Value::Array(parts)),
    };
    if attachment.is_none() && body.text.trim().is_empty() && body.resource_uris.is_empty() {
        return Err(Rejection::Invalid("A valid text message is required."));
    }
    if existing.as_ref().is_some_and(|row| {
        row.attachment_source() != attachment.as_ref() || !row.matches_topic(body.topic_id)
    }) {
        return Err(Rejection::IdConflict);
    }
    let publication = draft::prepare_files(
        &mut db,
        actor,
        room_id,
        &selection,
        #[cfg(target_os = "linux")]
        incoming,
    )
    .await?;
    let file_ids = &publication.ids;
    let mut resources = match (&existing, &attachment) {
        (Some(row), Some(_)) => row.uploaded_uris().ok_or(Rejection::IdConflict)?,
        _ => file_ids.iter().map(|id| target.file_uri(*id)).collect(),
    };
    resources.extend(body.resource_uris.iter().cloned());
    // Bind retries to the same context without copying editor text into the journal.
    let context_hash = body.context_hash();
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
            .or(body.project_task_id.map(|_| "project"))
            .or(body.displayed_document_id.map(|_| "document"))
            .or(body.process_editor_context.as_ref().map(|_| "process")),
    };
    let standard_text = body.standard_text();
    let standard = TextInput {
        text: &standard_text,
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
    if let Some(topic) = body.topic_id {
        if authorize::lock_grant_language(&mut db, actor, &["TOPIC_EDIT"])
            .await?
            .is_none()
        {
            return Err(denied("topic_edit"));
        }
        if !crate::app::topic::lock_existing(&mut db, topic).await? {
            return Err(Rejection::Invalid("Topic not found."));
        }
        target.topic_id = Some(topic);
    }
    let mut mode = deep::mode(
        &mut db,
        room_id,
        raw.text,
        raw.expected_deep,
        !raw.resource_uris.is_empty(),
    )
    .await?;
    // An explicit Work targets the Work engine even if the room also has
    // a persistent Deep session. Do not change the room preference.
    let explicit = work.requested() || crate::app::dispatch::directives(&standard_text)
        .any(|(_, tag)| tag.eq_ignore_ascii_case("work"));
    if explicit && !reply.as_ref().is_some_and(|anchor| anchor.clarification) {
        mode = Mode::Standard;
    }
    let separate_request = work.requested()
        || !raw.resource_uris.is_empty()
        || contains_directive(standard.text);
    let mut pending = if matches!(mode, Mode::Standard) {
        if standard.text.trim().is_empty() && resources.is_empty() {
            return Err(Rejection::Invalid("A valid text message is required."));
        }
        Box::pin(routing.resolve(&mut db,&target,reply.as_ref(),standard.text,separate_request,&resources)).await?
    } else if reply.as_ref().is_some_and(|anchor| anchor.clarification) {
        return Err(Rejection::QuestionConflict(language));
    } else {
        None
    };
    // Only an actual upload answering one unambiguous file request may
    // accompany a pending interaction. References and commands stay separate.
    let process_reply = match &pending {
        Some(PendingInteraction::Reply(..)) => None,
        Some(PendingInteraction::Process { file_request: Some(request) })
            if !file_ids.is_empty() && body.resource_uris.is_empty()
                && !work.requested() && !contains_directive(standard.text) =>
        {
            Some((*request, actor.role_id.ok_or(Rejection::Denied)?))
        }
        Some(_) if separate_request => {
            // A separate command or attachment must never answer an
            // unrelated outstanding question or approve a pending effect.
            if reply.as_ref().is_some_and(|anchor| anchor.clarification) {
                return Err(Rejection::QuestionConflict(language));
            }
            pending = None;
            None
        }
        _ => None,
    };
    if matches!(pending, Some(PendingInteraction::Unresolved)) {
        return Err(Rejection::QuestionConflict(language));
    }
    let input = if matches!(mode, Mode::Standard) {
        &standard
    } else {
        &raw
    };
    // Unrecognized or conflicting markers in a user message remain text.
    let direct_work = if matches!(mode, Mode::Standard)
        && (work.requested() || contains_directive(input.text))
        && crate::app::chat::execution_port::work::chat_admission::valid_source_text(input.text)
    {
        work_command::parse_directive(input.text, work.requested())
    } else {
        None
    };
    let mut image = None;
    if !resources.is_empty() {
        let role_id = actor.role_id.ok_or(Rejection::Denied)?;
        let native: Vec<_> = body.resource_uris.iter()
            .filter(|uri| native_file(uri)).cloned().collect();
        if !native.is_empty() {
            let resolved = crate::app::file_share::resolve_chat_files(
                &mut db, room_id, target.agent_id, target.requester, role_id, &native,
            ).await.map_err(Rejection::Inference)?;
            if resolved.len() != native.len() {
                return Err(Rejection::Denied);
            }
            for file in resolved {
                let (file_id, is_image) = file.ok_or(Rejection::Denied)?;
                if resources.len() == 1 && is_image {
                    image = Some(journal::ImageBinding { file_id, role_id });
                }
            }
        }
        if process_reply.is_none() && resources.len() == 1 && let Some(file_id) = publication.image {
            image = Some(journal::ImageBinding { file_id, role_id });
        }
        if image.is_some() && (direct_work.is_some()
            || matches!(mode, Mode::Redirect { .. })
            || crate::core::storage::configured_image_root().is_none()
            || matches!(mode, Mode::Deep { .. })
                && crate::app::harnesses::external::selected(&mut db, target.agent_id).await?
            || !text_admission::can_embed_image(&mut db, &target, matches!(mode, Mode::Deep { .. })).await?) {
            // A text-only engine receives the published reference, never
            // implicit access to the underlying bytes or a local checkout.
            image = None;
        }
    }
    let source = super::desktop_screen::live_source(&mut db, actor, desktop).await?;
    let message_id =
        journal::insert_with_work(
            &mut db, &target, input, image.as_ref(), (direct_work.is_some() || work.requested()).then_some(work), source,
        )
            .await
            .map_err(Rejection::Inference)?
            .ok_or(Rejection::IdConflict)?;
    if let Some(ctx) = voice {
        journal::mark_voice_input(&mut db, message_id, ctx.session).await?;
        ctx.notify_input(&mut db, &body.client_message_id.to_string(), "completed", Some(message_id)).await?;
    }
    journal::publish_post(
        &mut db,
        &target,
        message_id,
        body.topic_id,
        attachment,
        file_ids,
        &body.resource_uris,
        process_reply,
    )
    .await?;
    if !file_ids.is_empty() {
        let resolved = crate::app::file_share::resolve_chat_files(
            &mut db,
            room_id,
            target.agent_id,
            target.requester,
            actor.role_id.ok_or(Rejection::Denied)?,
            &resources[..file_ids.len()],
        )
        .await
        .map_err(Rejection::Inference)?;
        if resolved.len() != file_ids.len()
            || !resolved.into_iter().zip(file_ids).all(|(current, id)| {
                current.is_some_and(|(file, is_image)| file == *id && (image.is_none() || is_image))
            })
        {
            return Err(Rejection::Denied);
        }
    }
    if !matches!(draft_completion, draft::Completion::Preserve) {
        publication.release(&mut db, actor, room_id).await?;
    }
    let image_uri = image.as_ref().map(|_| resources[0].as_str());
    let message_prompt = |text: &str| {
        let mut prompt = body.prompt(text);
        if image_uri.is_none() && !resources.is_empty() {
            prompt.push_str(&format!("\n\n[Attached resources: {}]", json!(resources)));
        }
        prompt
    };
    let store = InferenceStore::new(pool.clone());
    let answer_error = |error| {
        use questions::AnswerError;
        match error {
            AnswerError::Storage(error) => Rejection::Storage(error),
            AnswerError::Inference(error) => Rejection::Inference(error),
            AnswerError::Denied => Rejection::Denied,
            AnswerError::Conflict => Rejection::AnswerConflict(language),
            AnswerError::Unsupported => Rejection::Unsupported,
        }
    };
    let answer = questions::Response {pool,key:encryption,target:&target,message:message_id,
        anchor:reply.as_ref().map(journal::Anchor::id),text:input.text};
    use crate::app::messenger::response::{self, Native};
    match (mode, pending) {
        (Mode::Standard, Some(PendingInteraction::Reply(q,option))) => {
            if !questions::receive(&mut db,&target,q,option,message_id,input.text,&resources).await? {
                return Err(Rejection::AnswerConflict(language));
            }
        }
        (Mode::Standard, Some(PendingInteraction::Goal(id))) => {
            questions::GOAL_REPLY.emit((&mut db,id,answer)).await
                .map_err(|_|Rejection::Unsupported)?.map_err(answer_error)?;
        }
        (Mode::Standard, Some(PendingInteraction::Clarification(question))) => {
            questions::CLARIFIED.emit((&mut db,question,answer)).await
                .map_err(|_|Rejection::Unsupported)?.map_err(answer_error)?;
        }
        (Mode::Standard, _) if direct_work.is_some() => {
            let (effort, demand) = direct_work.ok_or(Rejection::Unsupported)?;
            work_admission::admit(
                &mut db,
                &store,
                &target,
                work_admission::Command {
                    message_id,
                    raw: input.text,
                    demand: &text_admission::reply_prompt(&message_prompt(&demand), reply.as_ref()),
                    language,
                    effort,
                    reasoning_effort_override: work.reasoning_effort_override,
                    role_id: actor.role_id,
                },
                encryption,
            )
            .await?;
        }
        (Mode::Toggle { enabled }, _) => {
            deep::toggle(&mut db, &target, message_id, enabled, language, encryption).await?;
        }
        (mode, pending) => {
            let standard = matches!(mode, Mode::Standard);
            let (prompt, route) = match mode {
                Mode::Standard => (input.text, response::Mode::Standard {
                    voice_session: voice.map(|ctx| ctx.session),
                }),
                Mode::Deep { prompt } => (prompt, response::Mode::Deep {
                    repository: input.displayed_repository,
                }),
                Mode::Redirect { prompt } => (prompt, response::Mode::Redirect),
                Mode::Toggle { .. } => unreachable!(),
            };
            response::request_native(&mut db, pool, encryption, Native {
                message_id,
                target: &target,
                text: &message_prompt(prompt),
                language,
                reply: reply.as_ref(),
                image_uri,
                role: actor.role_id,
                mode: route,
            }).await?;
            if let (true, Some(PendingInteraction::Choice(id))) = (standard, pending) {
                Box::pin(crate::app::messenger::choices::seal(&mut db,encryption.ok_or(Rejection::Unsupported)?,actor,&target,
                    id,message_id,body.reply_to_message_id,input.text)).await.map_err(|err| match err {InferenceError::InvalidRequest(detail)=>Rejection::Invalid(detail),e=>Rejection::Inference(e)})?;
            }
        }
    }
    draft::finish(&mut db, actor, room_id, draft_completion, input.client_id).await?;
    let receipt = journal::existing(&mut db, &target, input.client_id)
        .await?
        .ok_or(Rejection::Inference(InferenceError::Storage))?
        .receipt(&target);
    publication.commit(db).await?;
    Ok(receipt)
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
#[path = "tests/message_router/mod.rs"]
pub(super) mod tests;
