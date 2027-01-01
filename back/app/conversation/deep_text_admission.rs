//! Admit native text into a scoped Deep session under the Chat room lock.

use serde_json::{Value, json};
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use super::{
    deep_checkout::{self, CheckoutBinding},
    execution,
    inference::{DeepClaim, DeepDriver},
    text_admission::{self, Model, ModelIssue, TextRejection, TextTier},
};
use crate::{
    app::{
        code::checkout::CheckoutScope,
        inference::contracts::{
            InferenceError, InferenceRequest, ModelParameters, Output, PromptMessage, PromptRole,
        },
        inference::{embedded_limit,store::InferenceStore}, llm::profile_selection,
        messenger::native_input::{context, Anchor, ConversationImage, Target},
        services::team_directory::{self, DirectoryRead},
    },
    core::crypto::Encryption,
};

pub(super) mod canonical_history;

const INITIAL_LEASE_SECONDS: i32 = 45;

type Tx<'a> = Transaction<'a, Postgres>;

pub(super) mod pending_text;

const DEEP_CONTEXT: &str = "\nUse this turn's tool declarations for current capabilities. When available, call services_list to check the authorized services and tools.";

pub(crate) enum Mode<'a> {
    Standard,
    Toggle { enabled: bool },
    Deep { prompt: &'a str },
    Redirect { prompt: &'a str },
}

pub(crate) async fn mode_enabled(db: &mut Tx<'_>, room_id: Uuid) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar(
        "SELECT enabled FROM public.deep_room_modes WHERE room_id = $1 FOR SHARE",
    )
    .bind(room_id)
    .fetch_optional(&mut **db)
    .await?
    .unwrap_or(false))
}

/// The exact leading Deep directive is case-insensitive. An inline request is
/// intentionally independent of the composer's stale mode badge.
pub(crate) async fn mode<'a>(
    db: &mut Tx<'_>,
    room_id: Uuid,
    text: &'a str,
    expected: Option<bool>,
    has_image: bool,
) -> Result<Mode<'a>, TextRejection> {
    let enabled = mode_enabled(db, room_id).await?;
    let argument = command_argument(text, "@deep");
    if let Some(prompt) = argument.filter(|value| has_image || !value.trim().is_empty()) {
        return Ok(Mode::Deep { prompt });
    }
    if expected.is_some_and(|expected| expected != enabled) {
        return Err(TextRejection::ModeChanged(enabled));
    }
    if argument.is_some() {
        return Ok(Mode::Toggle { enabled: !enabled });
    }
    if let Some(prompt) = command_argument(text, "@steer") {
        if enabled && !prompt.trim().is_empty() {
            return Ok(Mode::Redirect { prompt });
        }
        // Outside an active Deep dialogue an inapplicable tag is text.
    }
    if enabled {
        return Ok(Mode::Deep { prompt: text });
    }
    Ok(Mode::Standard)
}

pub(super) fn command_argument<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let text = text.trim_start();
    if !text.get(..tag.len())?.eq_ignore_ascii_case(tag) {
        return None;
    }
    let suffix = &text[tag.len()..];
    if let Some(suffix) = suffix.strip_prefix("\r\n") {
        return Some(suffix);
    }
    match suffix.chars().next() {
        None => Some(suffix),
        Some(character) if character.is_whitespace() => Some(&suffix[character.len_utf8()..]),
        _ => None,
    }
}

pub(super) async fn set_enabled(
    db: &mut Tx<'_>,
    room_id: Uuid,
    enabled: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.deep_room_modes (room_id, enabled) VALUES ($1, $2)
         ON CONFLICT (room_id) DO UPDATE SET enabled = EXCLUDED.enabled
         WHERE deep_room_modes.enabled IS DISTINCT FROM EXCLUDED.enabled",
    )
    .bind(room_id)
    .bind(enabled)
    .execute(&mut **db)
    .await?;
    Ok(())
}

pub(crate) async fn toggle(
    db: &mut Tx<'_>,
    target: &Target,
    message_id: Uuid,
    enabled: bool,
    language: &str,
    encryption: Option<&Encryption>,
) -> Result<(), TextRejection> {
    // Leaving Deep remains possible after a model/harness becomes unavailable.
    if enabled {
        check_enable(db, target, language, encryption).await?;
    }
    set_enabled(db, target.room_id, enabled).await?;
    sqlx::query(
        "INSERT INTO public.deep_submissions (id, message_id, state, last_sequence)
         VALUES (gen_random_uuid(), $1, 'toggle', 0)",
    )
    .bind(message_id)
    .execute(&mut **db)
    .await?;
    Ok(())
}

/// The composer advertises the same command that its text route can admit.
pub(crate) async fn command_available(
    db: &mut Tx<'_>,
    target: &Target,
    enabled: bool,
    language: &str,
    encryption: Option<&Encryption>,
) -> Result<bool, TextRejection> {
    if enabled {
        return Ok(true);
    }
    match check_enable(db, target, language, encryption).await {
        Ok(()) => Ok(true),
        Err(TextRejection::Unsupported | TextRejection::ModelUnavailable(_)) => Ok(false),
        Err(error) => Err(error),
    }
}

async fn check_enable(
    db: &mut Tx<'_>,
    target: &Target,
    language: &str,
    encryption: Option<&Encryption>,
) -> Result<(), TextRejection> {
    if crate::app::harnesses::external::selected(db, target.agent_id).await? {
        return execution::external_deep::check(db, target, encryption)
            .await
            .map(|_| ());
    }
    let driver = configured_driver(db, target.agent_id, encryption).await?;
    let (model, _) =
        text_admission::model_context(db, target.agent_id, language, TextTier::StandardExecution)
            .await?;
    check_model(db, &model, driver, target.requester).await
}

#[cfg(test)]
pub(crate) async fn admit(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    target: &Target,
    turn: text_admission::Turn<'_>,
    encryption: Option<&Encryption>,
) -> Result<Uuid, TextRejection> {
    admit_for_requester_role(db, store, target, turn, encryption, None, None).await
}

pub(crate) async fn admit_for_requester_role(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    target: &Target,
    turn: text_admission::Turn<'_>,
    encryption: Option<&Encryption>,
    displayed_repository: Option<Uuid>,
    role: Option<i32>,
) -> Result<Uuid, TextRejection> {
    if crate::app::harnesses::external::selected(db, target.agent_id).await? {
        // A text transport can convey references. It receives neither a
        // checkout nor the image bytes merely because an editor is open.
        let mut prompt = std::borrow::Cow::Borrowed(turn.text);
        if let Some(uri) = turn.image_uri {
            prompt =
                std::borrow::Cow::Owned(format!("{}\n\n[Attached resource: {uri}]", turn.text));
        }
        return execution::external_deep::admit(
            db,
            store,
            target,
            text_admission::Turn {
                text: &prompt,
                image_uri: None,
                ..turn
            },
            role,
            encryption,
        )
        .await;
    }
    let text_admission::Turn {
        message_id,
        text,
        reply,
        language,
        image_uri,
    } = turn;
    let pending = text_admission::deep_pending(db, target.room_id).await?;
    let driver = configured_driver(db, target.agent_id, encryption).await?;
    let active = sqlx::query_as::<_, (bool, Option<Uuid>)>(
        "SELECT workspace_bound, workspace_id FROM public.deep_sessions
         WHERE room_id=$1 AND closed_at IS NULL FOR SHARE",
    )
    .bind(target.room_id)
    .fetch_optional(&mut **db)
    .await?;
    if active == Some((true, None)) && displayed_repository.is_none() {
        return Err(TextRejection::Inference(InferenceError::Forbidden));
    }
    let workspace = displayed_repository.or_else(|| active.and_then(|scope| scope.1));
    let checkout = if let Some(workspace) = workspace {
        if driver != DeepDriver::ClaudeEmbedded {
            return Err(TextRejection::Unsupported);
        }
        Some(
            CheckoutBinding::admit(
                db,
                CheckoutScope {
                    workspace,
                    room: target.room_id,
                    agent: target.agent_id,
                    requester: target.requester,
                    role,
                },
                encryption.ok_or(TextRejection::Unsupported)?,
            )
            .await
            .map_err(TextRejection::Inference)?,
        )
    } else {
        None
    };
    let (model, mut system_prompt) =
        text_admission::model_context(db, target.agent_id, language, TextTier::StandardExecution)
            .await?;
    check_model(db, &model, driver, target.requester).await?;
    let image = if let Some(uri) = image_uri {
        let image = super::image_input::bound_image(db, &[message_id])
            .await
            .map_err(TextRejection::Inference)?
            .filter(|binding| binding.uri == uri)
            .ok_or(TextRejection::Unsupported)?;
        if !super::image_input::same_image_role(checkout.as_ref(), &image) {
            return Err(TextRejection::Inference(InferenceError::Forbidden));
        }
        check_image(db, driver, model.input_image, &image).await?;
        Some(image)
    } else {
        None
    };
    if pending {
        let submission = pending_text::stage(
            db,
            target,
            message_id,
            pending_text::PreparedText {
                driver,
                model: &model,
                prompt: text_admission::turn_prompt(text, reply, image_uri),
                system_prompt,
                redirect: None,
                image,
                checkout,
            },
        )
        .await?;
        if !super::deep_control::supersede_unanswered(
            db,
            target.room_id,
            target.requester,
            message_id,
            encryption,
        )
        .await
        .map_err(TextRejection::Inference)?
        {
            return Err(TextRejection::Busy);
        }
        return Ok(submission);
    }
    let session = open_session(db, target, driver, &model, encryption, checkout.as_ref()).await?;
    let session_id = session.id;
    let limit = pair_limit(db).await?;
    let (history, canonical_digest) = freeze_history(db, target, &session, message_id, limit).await?;
    system_prompt.push_str(&context::turn(
        db, target, message_id, !history.is_empty(), context::Audience::Internal,
    ).await?);
    let (request_limit, tool_limit) =
        embedded_limit::limits(db, image_uri.is_none() && checkout.is_none()).await?;
    if driver != DeepDriver::ClaudeEmbedded {
        system_prompt.push_str(DEEP_CONTEXT);
    }
    let claim = DeepClaim {
        session_id,
        submission_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
        agent_id: target.agent_id,
        model_id: model.id,
        model_code: model.code,
        reasoning_effort: model.reasoning_effort,
        request_limit: Some(request_limit),
        driver,
    };
    let mut admission = json!({"model_id": claim.model_id, "model_code": claim.model_code,
        "reasoning_effort": claim.reasoning_effort, "request_limit": request_limit,
        "claim": claim.lease_token, "history_pairs": limit});
    if let Some(binding) = &checkout {
        admission[deep_checkout::FIELD] = json!(binding);
    }
    if let Some(digest) = canonical_digest {
        admission[canonical_history::DIGEST_FIELD] = json!(digest);
    }
    if let Some(tool_limit) = tool_limit {
        admission["tool_call_limit"] = json!(tool_limit);
        admission["tool_calls_used"] = json!(0);
    }
    sqlx::query(
        "INSERT INTO public.deep_submissions (id, session_id, message_id, state, last_sequence,
             lease_until, lease_token, inference_admission)
         VALUES ($1, $2, $3, 'running', 0, clock_timestamp() + make_interval(secs => $4), $5, $6)",
    )
    .bind(claim.submission_id)
    .bind(session_id)
    .bind(message_id)
    .bind(INITIAL_LEASE_SECONDS)
    .bind(claim.lease_token)
    .bind(admission)
    .execute(&mut **db)
    .await?;
    set_enabled(db, target.room_id, true).await?;
    let mut parameters = ModelParameters {
        temperature: (driver == DeepDriver::Internal).then_some(0.0),
        ..ModelParameters::default()
    };
    if let Some(effort) = &claim.reasoning_effort {
        parameters
            .additional
            .insert("reasoning_effort".into(), json!(effort));
    }
    let request = InferenceRequest {
        run_id: claim.submission_id,
        llm_id: claim.model_id,
        origin: claim.origin(),
        prompt: text_admission::turn_prompt(text, reply, image_uri),
        system_prompt,
        history,
        parameters,
        output: Output::Text,
        purpose: "conversation.deep".into(),
        deadline_seconds: None,
    };
    match (driver, encryption) {
        (DeepDriver::Internal, _) => execution::enqueue_deep(db, store, claim, &request).await,
        (DeepDriver::ClaudeEmbedded, Some(encryption)) => {
            execution::enqueue_claude_deep(db, store, claim, &request, encryption).await
        }
        (DeepDriver::ClaudeEmbedded, None) => return Err(TextRejection::Unsupported),
    }
    .map_err(TextRejection::Inference)
}

async fn check_image(
    db: &mut Tx<'_>,
    driver: DeepDriver,
    input_image: bool,
    image: &ConversationImage,
) -> Result<(), TextRejection> {
    if driver != DeepDriver::ClaudeEmbedded || !input_image {
        return Err(TextRejection::ModelUnavailable(ModelIssue::ImageInput));
    }
    let allowed = crate::core::storage::lock_image(db, image.binding.file_id).await?;
    allowed.then_some(()).ok_or(TextRejection::Unsupported)
}

pub(crate) async fn admit_redirect(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    target: &Target,
    message_id: Uuid,
    prompt: &str,
    reply: Option<&Anchor>,
    language: &str,
    encryption: Option<&Encryption>,
    role_id: Option<i32>,
) -> Result<Uuid, TextRejection> {
    if pending_text::steerable_submission(db, target.room_id, target.requester)
        .await
        .map_err(TextRejection::Inference)?
        .is_none()
    {
        // If there is no interruptible Claude turn, deliver the direction as
        // an ordinary Deep input. It cannot interrupt an unrelated operation.
        return admit_for_requester_role(
            db,
            store,
            target,
            text_admission::Turn {
                message_id,
                text: prompt,
                reply,
                language,
                image_uri: None,
            },
            encryption,
            None,
            role_id,
        )
        .await;
    }
    let (model, system_prompt) =
        text_admission::model_context(db, target.agent_id, language, TextTier::StandardExecution)
            .await?;
    check_model(db, &model, DeepDriver::ClaudeEmbedded, target.requester).await?;
    pending_text::stage(
        db,
        target,
        message_id,
        pending_text::PreparedText {
            driver: DeepDriver::ClaudeEmbedded,
            model: &model,
            prompt: text_admission::reply_prompt(prompt, reply),
            system_prompt,
            redirect: Some(pending_text::RedirectRole(role_id)),
            image: None,
            checkout: None,
        },
    )
    .await
}

async fn configured_driver(
    db: &mut Tx<'_>,
    agent_id: i32,
    encryption: Option<&Encryption>,
) -> Result<DeepDriver, TextRejection> {
    let driver = crate::app::agent::lock_driver(db, agent_id).await?;
    match driver.as_deref() {
        Some("internal" | "claude_embedded") if encryption.is_some() => Ok(DeepDriver::ClaudeEmbedded),
        _ => Err(TextRejection::Unsupported),
    }
}

async fn check_model(
    db: &mut Tx<'_>,
    model: &Model,
    driver: DeepDriver,
    requester: i32,
) -> Result<(), TextRejection> {
    if driver != DeepDriver::ClaudeEmbedded {
        return Err(TextRejection::Unsupported);
    }
    let selected = crate::app::inference::model_admission::work::load_embedded_model(db, model.id, requester)
        .await?
        .filter(|selected| selected.code == model.code)
        .ok_or(TextRejection::ModelUnavailable(ModelIssue::Deep))?;
    // configured_driver has already required encryption for this driver.
    selected.check_supported(true).map_err(|_| TextRejection::ModelUnavailable(ModelIssue::Deep))?;
    Ok(())
}

#[derive(FromRow)]
struct Session {
    id: Uuid,
    agent_id: i32,
    requester_user_id: i32,
    driver_code: String,
    target: Value,
    workspace_bound: bool,
    workspace_id: Option<Uuid>,
    incompatible: bool,
    has_native_history: bool,
    native_history: Option<String>,
}

struct SessionContext {
    id: Uuid,
    history: History,
}

enum History {
    Existing,
    Canonical {
        archive: Option<Uuid>,
        workspace: Option<Uuid>,
    },
}

async fn open_session(
    db: &mut Tx<'_>,
    target: &Target,
    driver: DeepDriver,
    model: &Model,
    encryption: Option<&Encryption>,
    checkout: Option<&CheckoutBinding>,
) -> Result<SessionContext, TextRejection> {
    let existing = sqlx::query_as::<_, Session>(
        "SELECT id, agent_id, requester_user_id, driver_code, target, workspace_bound, workspace_id,
                native_history IS NOT NULL AS has_native_history,
                CASE WHEN target#>'{metadata,rust_native_text}' = 'true'::jsonb
                     AND NOT ((target->'metadata') ? 'canonical_history_source')
                     THEN native_history END AS native_history,
                native_session IS NOT NULL
                  OR fork_pending OR fork_native_source IS NOT NULL
                  OR inference_credential IS NOT NULL OR control_credential IS NOT NULL AS incompatible
         FROM public.deep_sessions WHERE room_id = $1 AND closed_at IS NULL FOR NO KEY UPDATE",
    ).bind(target.room_id).fetch_optional(&mut **db).await?;
    let mut frozen = checkout.map_or_else(
        || native_target(target.agent_id, driver.code()),
        |binding| binding.target(target.agent_id),
    );
    let mut history = History::Existing;
    if let Some(existing) = existing {
        if existing.driver_code == crate::app::harnesses::external::DRIVER
            && existing.agent_id == target.agent_id
            && existing.requester_user_id == target.requester
            && !existing.workspace_bound
            && existing.workspace_id.is_none()
            && !existing.incompatible
            && !existing.has_native_history
            && existing.target["metadata"]["native_external"].is_object()
        {
            sqlx::query("UPDATE public.deep_sessions SET closed_at=clock_timestamp() WHERE id=$1")
                .bind(existing.id)
                .execute(&mut **db)
                .await?;
            return insert_session(db, target, driver, frozen, checkout, history).await;
        }
        if existing.incompatible
            || existing.agent_id != target.agent_id
            || existing.requester_user_id != target.requester
            || !matches!(
                existing.driver_code.as_str(),
                "internal" | "claude_embedded"
            )
        {
            return Err(TextRejection::Unsupported);
        }
        if let Some(binding) = checkout
            && existing.workspace_bound
            && existing.workspace_id == Some(binding.workspace)
            && existing.driver_code == DeepDriver::ClaudeEmbedded.code()
            && legacy_embedded_target(
                &existing.target,
                &native_target(target.agent_id, driver.code()),
            )
        {
            // Preserve a finished Python session intact. Its visible journal
            // is portable, but its SDK tape and opaque tool receipts are not.
            if canonical_history::source_target(
                db,
                existing.id,
                target.room_id,
                target.agent_id,
                target.requester,
                false,
                Some(binding.workspace),
            )
            .await?
            .is_none()
            {
                return Err(TextRejection::Unsupported);
            }
            let frozen = canonical_history::with_source(frozen, existing.id);
            sqlx::query(
                "UPDATE public.deep_sessions SET closed_at = clock_timestamp() WHERE id = $1",
            )
            .bind(existing.id)
            .execute(&mut **db)
            .await?;
            return insert_session(
                db,
                target,
                driver,
                frozen,
                checkout,
                History::Canonical {
                    archive: Some(existing.id),
                    workspace: Some(binding.workspace),
                },
            )
            .await;
        }
        let current_checkout = CheckoutBinding::read(
            &existing.target,
            target.agent_id,
            existing.workspace_bound,
            existing.workspace_id,
        )
        .map_err(TextRejection::Inference)?;
        if checkout.is_some() || current_checkout.is_some() {
            if let Some(binding) =
                checkout.filter(|binding| existing.workspace_id == Some(binding.workspace))
            {
                if current_checkout.as_ref() != Some(binding)
                    || existing.driver_code != driver.code()
                {
                    return Err(TextRejection::Inference(InferenceError::Forbidden));
                }
                if let Some(source) = canonical_history::source(&existing.target, target.agent_id)
                    .map_err(TextRejection::Inference)?
                {
                    if existing.has_native_history {
                        return Err(TextRejection::Inference(InferenceError::Forbidden));
                    }
                    history = History::Canonical {
                        archive: Some(source),
                        workspace: Some(binding.workspace),
                    };
                }
                return Ok(SessionContext {
                    id: existing.id,
                    history,
                });
            }
            // A new selection requires a new native transcript. The old one
            // stays visible in Chat but is never passed to the new checkout.
            sqlx::query(
                "UPDATE public.deep_sessions SET closed_at = clock_timestamp() WHERE id = $1",
            )
            .bind(existing.id)
            .execute(&mut **db)
            .await?;
            return insert_session(db, target, driver, frozen, checkout, history).await;
        }
        let canonical_source = canonical_history::source(&existing.target, target.agent_id)
            .map_err(TextRejection::Inference)?;
        if let Some(source) = canonical_source {
            if driver != DeepDriver::ClaudeEmbedded
                || existing.driver_code != driver.code()
                || existing.has_native_history
            {
                return Err(TextRejection::Unsupported);
            }
            return Ok(SessionContext {
                id: existing.id,
                history: History::Canonical {
                    archive: Some(source),
                    workspace: None,
                },
            });
        } else if existing.target != native_target(target.agent_id, &existing.driver_code) {
            // A Python embedded session without runtime history already has
            // everything required for a native turn in the canonical journal.
            // The room lock and pending-submission check fence the handoff.
            if existing.driver_code != driver.code()
                || !legacy_embedded_target(&existing.target, &frozen)
            {
                return Err(TextRejection::Unsupported);
            }
            if !existing.has_native_history {
                sqlx::query("UPDATE public.deep_sessions SET target = $2 WHERE id = $1")
                    .bind(existing.id)
                    .bind(&frozen)
                    .execute(&mut **db)
                    .await?;
                return Ok(SessionContext {
                    id: existing.id,
                    history,
                });
            }
            if driver != DeepDriver::ClaudeEmbedded
                || canonical_history::source_target(
                    db,
                    existing.id,
                    target.room_id,
                    target.agent_id,
                    target.requester,
                    false,
                    None,
                )
                .await?
                .is_none()
            {
                return Err(TextRejection::Unsupported);
            }
            history = History::Canonical {
                archive: Some(existing.id),
                workspace: None,
            };
            frozen = canonical_history::successor_target(target.agent_id, existing.id);
        } else if existing.driver_code == driver.code() {
            if let Some(sealed) = &existing.native_history {
                if driver != DeepDriver::ClaudeEmbedded {
                    return Err(TextRejection::Unsupported);
                }
                let saved = execution::claude_history::History::read(
                    encryption.ok_or(TextRejection::Unsupported)?,
                    sealed,
                    existing.id,
                    target.agent_id,
                    target.requester,
                );
                let needs_canonical_history = match &saved {
                    Ok(saved) => {
                        saved.tape.tools().is_ok_and(|tools| !tools.is_empty())
                            && directory_proposal_available(db, target.agent_id).await?
                    }
                    Err(InferenceError::Forbidden) => true,
                    Err(error) => return Err(TextRejection::Inference(*error)),
                };
                if needs_canonical_history {
                    // Retire only a pointer to a completed submission. Its original
                    // tape and effect receipts remain under that submission. The next
                    // attempt binds the visible journal before it has a provider lease.
                    let retired = sqlx::query(
                        "UPDATE public.deep_sessions s SET native_history = NULL
                         WHERE s.id = $1 AND EXISTS (
                             SELECT 1 FROM public.deep_submissions d WHERE d.session_id = s.id
                               AND d.state = 'completed' AND d.encrypted_native_history = s.native_history
                         )",
                    )
                    .bind(existing.id)
                    .execute(&mut **db)
                    .await?;
                    if retired.rows_affected() != 1 {
                        return Err(saved
                            .err()
                            .map_or(TextRejection::Unsupported, TextRejection::Inference));
                    }
                    history = History::Canonical {
                        archive: None,
                        workspace: None,
                    };
                } else if !saved
                    .map_err(TextRejection::Inference)?
                    .valid(
                        db,
                        encryption.ok_or(TextRejection::Unsupported)?,
                        model.id,
                        &model.code,
                    )
                    .await
                    .map_err(TextRejection::Inference)?
                {
                    sqlx::query(
                        "UPDATE public.deep_sessions SET native_history = NULL WHERE id = $1",
                    )
                    .bind(existing.id)
                    .execute(&mut **db)
                    .await?;
                }
            }
            return Ok(SessionContext {
                id: existing.id,
                history,
            });
        }
        // The room lock and prior pending gate fence the old target. Retain its
        // completed turns under their original session when switching drivers.
        sqlx::query("UPDATE public.deep_sessions SET closed_at = clock_timestamp() WHERE id = $1")
            .bind(existing.id)
            .execute(&mut **db)
            .await?;
    }
    insert_session(db, target, driver, frozen, checkout, history).await
}

async fn insert_session(
    db: &mut Tx<'_>,
    target: &Target,
    driver: DeepDriver,
    frozen: Value,
    checkout: Option<&CheckoutBinding>,
    history: History,
) -> Result<SessionContext, TextRejection> {
    let id = sqlx::query_scalar(
        "INSERT INTO public.deep_sessions (id, room_id, agent_id, requester_user_id, driver_code, target, workspace_id, workspace_bound)
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $7) RETURNING id",
    ).bind(target.room_id).bind(target.agent_id).bind(target.requester).bind(driver.code()).bind(frozen)
     .bind(checkout.map(|binding| binding.workspace)).bind(checkout.is_some())
     .fetch_one(&mut **db).await?;
    Ok(SessionContext { id, history })
}

async fn directory_proposal_available(
    db: &mut Tx<'_>,
    agent_id: i32,
) -> Result<bool, TextRejection> {
    for read in DirectoryRead::APPROVAL_TOOLS {
        match team_directory::lock_proposal_scope(db, agent_id, read).await {
            Ok(_) => return Ok(true),
            Err(InferenceError::Forbidden) => {}
            Err(error) => return Err(TextRejection::Inference(error)),
        }
    }
    Ok(false)
}

pub(super) fn native_target(agent_id: i32, driver: &str) -> Value {
    json!({
        "provider_code": driver, "target_ref": format!("agent:{agent_id}:driver:{driver}"),
        "transport":"embedded", "ready":true, "revision":"", "metadata":{"rust_native_text":true},
    })
}

fn legacy_embedded_target(saved: &Value, native: &Value) -> bool {
    let Some(fields) = saved.as_object() else {
        return false;
    };
    [
        "provider_code",
        "target_ref",
        "transport",
        "ready",
        "revision",
    ]
    .iter()
    .all(|key| saved[*key] == native[*key])
        && fields.keys().all(|key| {
            matches!(
                key.as_str(),
                "provider_code"
                    | "target_ref"
                    | "transport"
                    | "ready"
                    | "revision"
                    | "descriptor"
                    | "capabilities"
                    | "metadata"
            )
        })
        && saved["descriptor"].is_null()
        && saved["metadata"]
            .as_object()
            .is_some_and(|data| data.is_empty())
        && saved["capabilities"]["management"]
            .as_array()
            .is_some_and(Vec::is_empty)
}

pub(super) async fn pair_limit(db: &mut Tx<'_>) -> Result<i64, sqlx::Error> {
    let limits = crate::app::messenger::native_input::history_limits(db).await?;
    Ok(limits.messages / 2)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum HistoryFormat {
    Legacy,
    Plain,
    Attributed(context::Audience),
}

pub(super) async fn history(
    db: &mut Tx<'_>,
    room_id: Uuid,
    session_id: Uuid,
    format: HistoryFormat,
    pairs_limit: Option<i64>,
) -> Result<Vec<PromptMessage>, sqlx::Error> {
    let legacy = format == HistoryFormat::Legacy;
    let pairs = sqlx::query_as::<_, (Uuid, String, Option<Uuid>, Option<String>, bool)>(
        "SELECT input.id, input.text, reply.id, reply.text, d.redirects_submission_id IS NOT NULL
         FROM public.deep_submissions d
         JOIN public.deep_sessions s ON s.id = d.session_id AND s.room_id = $2
         JOIN public.messenger_messages input ON input.id = d.message_id
              AND input.messenger_room_id = $2 AND input.platform = 'internal' AND input.direction = 'inbound'
              AND input.requester_user_id = s.requester_user_id
              AND input.status = 'admitted' AND input.deleted_at IS NULL
         LEFT JOIN public.messenger_messages reply ON reply.id = d.response_message_id
              AND reply.messenger_room_id = $2 AND reply.connection_id = input.connection_id
              AND reply.platform = 'internal' AND reply.direction = 'outbound'
              AND reply.status IN ('accepted','sent') AND reply.deleted_at IS NULL
         WHERE d.session_id = $1 AND d.state = 'completed'
         ORDER BY coalesce(reply.journal_position, input.journal_position) DESC
         LIMIT $3
         FOR SHARE OF d, input",
    ).bind(session_id).bind(room_id).bind(if legacy { Some(50) } else { pairs_limit })
     .fetch_all(&mut **db).await?;
    let mut history = Vec::with_capacity(pairs.len().saturating_mul(2));
    for (input_id, input, reply_id, reply, redirected) in pairs.into_iter().rev() {
        let input = if legacy {
            input.chars().take(100_000).collect()
        } else {
            input
        };
        let text =
            command_argument(&input, if redirected { "@steer" } else { "@deep" }).unwrap_or(&input);
        history.push((input_id, PromptMessage {
            role: PromptRole::User,
            content: if legacy {
                text.chars().take(3000).collect()
            } else {
                text.to_owned()
            },
        }));
        if let (Some(id), Some(content)) = (reply_id, reply) {
            history.push((id, PromptMessage {
                role: PromptRole::Assistant,
                content: if legacy {
                    content.chars().take(3000).collect()
                } else {
                    content
                },
            }));
        }
    }
    if let HistoryFormat::Attributed(audience) = format {
        context::attributed(db, room_id, history, None, audience, crate::app::inference::facade::strip_history_headers).await
    } else {
        Ok(history.into_iter().map(|(_, message)| message).collect())
    }
}

async fn freeze_history(
    db: &mut Tx<'_>,
    target: &Target,
    session: &SessionContext,
    message_id: Uuid,
    limit: i64,
) -> Result<(Vec<PromptMessage>, Option<String>), TextRejection> {
    let History::Canonical { archive, workspace } = session.history else {
        let format = HistoryFormat::Attributed(context::Audience::Internal);
        let messages = history(db, target.room_id, session.id, format, Some(limit)).await?;
        return Ok((messages, None));
    };
    let history = canonical_history::snapshot(
        db,
        &canonical_history::Scope {
            room: target.room_id,
            agent: target.agent_id,
            requester: target.requester,
            archive,
            successor: session.id,
            input: message_id,
            workspace,
        },
        Some(limit),
        None,
    )
    .await
    .map_err(TextRejection::Inference)?;
    Ok((history.messages, Some(history.digest)))
}

#[cfg(test)]
#[path = "tests/deep_text_admission/mod.rs"]
mod tests;
