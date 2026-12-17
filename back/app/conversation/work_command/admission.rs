//! Reserve the model preparation of an explicit direct Chat Work.

use serde_json::json;
use uuid::Uuid;

use super::{
    Tx,
    preparation::{
        OUTPUT_RETRIES, PREPARATION_WORKER, PURPOSE, REQUEST_LIMIT, WorkObjectiveSeal,
        output_schema, source_digest, valid_reasoning_effort,
    },
};
use crate::{
    app::{
        conversation::{
            inference::RoundClaim,
            text_admission::{self, TextRejection, TextTier},
        },
        dispatch::Effort,
        harness::{
            contracts::{InferenceError, InferenceRequest, ModelParameters, Output, PromptRole},
            inference::InferenceFacade,
        },
        llm::store::{InferenceAuthority, InferenceStore},
        messenger::native_input::{self, Target},
        work::{LaunchError, chat_admission::validate_auto_models_in},
    },
    core::params::crypto::Encryption,
};

const LEASE_SECONDS: i32 = 45;

pub(crate) struct Command<'a> {
    pub message_id: Uuid,
    pub raw: &'a str,
    pub demand: &'a str,
    pub language: &'a str,
    pub effort: Option<Effort>,
    pub reasoning_effort_override: Option<&'a str>,
    pub role_id: Option<i32>,
}

/// Determine whether this already-authorized direct dialogue can prepare and
/// dispatch a bare Work command. No attempt is reserved by this read.
pub(crate) async fn ready(
    db: &mut Tx<'_>,
    target: &Target,
    encryption: Option<&Encryption>,
) -> Result<bool, TextRejection> {
    if crate::app::harnesses::external::selected(db, target.agent_id).await? {
        if crate::app::harnesses::external::resolve(db, target.agent_id, encryption)
            .await?
            .is_none_or(|endpoint| endpoint.target.principal.is_none())
        {
            return Ok(false);
        }
        return match text_admission::model_context(
            db,
            target.agent_id,
            "en",
            TextTier::StandardExecution,
        )
        .await
        {
            Ok(_) => Ok(true),
            Err(TextRejection::Unsupported | TextRejection::ModelUnavailable) => Ok(false),
            Err(error) => Err(error),
        };
    }
    match validate_auto_models_in(db, target.agent_id, target.requester, encryption).await {
        Ok(()) => Ok(true),
        Err(LaunchError::Storage(error)) => Err(TextRejection::Storage(error)),
        Err(LaunchError::Inference(InferenceError::Storage)) => Err(storage()),
        Err(_) => Ok(false),
    }
}

/// Share the admitting room lock with Messenger and commit the source with its
/// exact pending inference so a client replay cannot start another preparation.
pub(crate) async fn admit(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    target: &Target,
    command: Command<'_>,
    encryption: Option<&Encryption>,
) -> Result<(), TextRejection> {
    if !matches!(command.language, "en" | "fr")
        || !valid_reasoning_effort(command.reasoning_effort_override)
    {
        return Err(TextRejection::Unsupported);
    }
    if text_admission::deep_pending(db, target.room_id).await?
        || text_admission::ordinary_round_pending(db, target.room_id).await?
    {
        return Err(TextRejection::Busy);
    }
    let driver = sqlx::query_scalar::<_, String>(
        "SELECT agent_driver FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(target.agent_id)
    .fetch_optional(&mut **db)
    .await?;
    let route = crate::app::dispatch::requested_route(command.raw);
    let plan = route == Some("PLAN");
    let external_target = match driver.as_deref() {
        Some("internal" | "claude_embedded") => None,
        Some(crate::app::harnesses::external::DRIVER)
            if !plan
                && command.effort != Some(Effort::High)
                && command.reasoning_effort_override.is_none() =>
        {
            let endpoint =
                crate::app::harnesses::external::resolve(db, target.agent_id, encryption)
                    .await?
                    .filter(|endpoint| endpoint.target.principal.is_some())
                    .ok_or(TextRejection::Unsupported)?;
            Some(endpoint.target)
        }
        _ => return Err(TextRejection::Unsupported),
    };
    if plan || (route.is_none() && command.effort == Some(Effort::High)) {
        crate::app::work::chat_admission::validate_high_in(
            db,
            plan,
            target.agent_id,
            target.requester,
            command.reasoning_effort_override,
            encryption,
        )
        .await
        .map_err(|error| match error {
            LaunchError::Storage(error) => TextRejection::Storage(error),
            LaunchError::Inference(InferenceError::Storage) => storage(),
            _ => TextRejection::Unsupported,
        })?;
    } else if external_target.is_none()
        && command.effort.is_none()
        && !ready(db, target, encryption).await?
    {
        return Err(TextRejection::ModelUnavailable);
    }
    let (model, _) = text_admission::model_context(
        db,
        target.agent_id,
        command.language,
        TextTier::StandardExecution,
    )
    .await?;
    let system_prompt = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name='ai.work-objective-system-prompt' FOR SHARE",
    )
    .fetch_optional(&mut **db)
    .await?
    .flatten()
    .filter(|value| !value.trim().is_empty())
    .unwrap_or_else(|| {
        include_str!("work-objective-default.md")
            .trim_end()
            .to_owned()
    });
    let history = native_input::history(db, target, command.message_id).await?;
    let chronology = history
        .into_iter()
        .filter_map(|message| {
            let speaker = match message.role {
                PromptRole::User => "User",
                PromptRole::Assistant => "Assistant",
                _ => return None,
            };
            Some(format!("{speaker}: {}", message.content))
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let prompt = prompt(command.raw, command.demand, &chronology);
    let claim = RoundClaim {
        round_id: Uuid::new_v4(),
        attempt_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
        agent_id: target.agent_id,
        model_id: model.id,
        model_code: model.code,
        reasoning_effort: command
            .reasoning_effort_override
            .map(str::to_owned)
            .or(model.reasoning_effort),
        request_limit: Some(REQUEST_LIMIT),
    };
    let request = InferenceRequest {
        run_id: claim.round_id,
        llm_id: claim.model_id,
        origin: claim.origin(),
        prompt,
        system_prompt: system_prompt.trim().to_owned(),
        history: Vec::new(),
        parameters: ModelParameters {
            temperature: Some(0.0),
            additional: claim
                .reasoning_effort
                .iter()
                .map(|effort| ("reasoning_effort".into(), json!(effort)))
                .collect(),
            ..ModelParameters::default()
        },
        output: Output::ToolJson {
            name: "final_result".to_owned(),
            schema: output_schema(),
        },
        purpose: PURPOSE.to_owned(),
        deadline_seconds: None,
    };
    InferenceFacade::validate(&request).map_err(TextRejection::Inference)?;
    let contact = sqlx::query_scalar::<_,Option<Uuid>>(
        "SELECT contact_memory_item_id FROM public.messenger_messages WHERE id=$1 AND messenger_room_id=$2 FOR SHARE")
        .bind(command.message_id).bind(target.room_id).fetch_one(&mut **db).await?;
    sqlx::query(
        "INSERT INTO public.conversation_rounds (id,room_id,requester_user_id,language,
             driver_code,status,lease_owner,lease_token,lease_expires_at,attempt_count,topic_id,contact_memory_item_id)
         VALUES($1,$2,$3,$4,'internal','RUNNING',$5,$6,
                clock_timestamp()+make_interval(secs=>$7),1,$8,$9)",
    )
    .bind(claim.round_id)
    .bind(target.room_id)
    .bind(target.requester)
    .bind(command.language)
    .bind(PREPARATION_WORKER)
    .bind(claim.lease_token)
    .bind(LEASE_SECONDS)
    .bind(target.topic_id)
    .bind(contact)
    .execute(&mut **db)
    .await?;
    sqlx::query(
        "INSERT INTO public.conversation_round_messages (round_id,message_id,role,sequence)
         VALUES($1,$2,'input',1)",
    )
    .bind(claim.round_id)
    .bind(command.message_id)
    .execute(&mut **db)
    .await?;
    sqlx::query(
        "INSERT INTO public.conversation_round_attempts (id,round_id,attempt_number,worker_id,
             lease_token,status,inference_admission)
         VALUES($1,$2,1,$3,$4,'CLAIMED',$5)",
    )
    .bind(claim.attempt_id)
    .bind(claim.round_id)
    .bind(PREPARATION_WORKER)
    .bind(claim.lease_token)
    .bind(
        json!({"model_id":claim.model_id,"model_code":claim.model_code,
                 "reasoning_effort":claim.reasoning_effort,"request_limit":REQUEST_LIMIT}),
    )
    .execute(&mut **db)
    .await?;
    let mut payload = serde_json::to_value(&request).map_err(|_| storage())?;
    payload["agent_id"] = json!(target.agent_id);
    payload["api_request"] = json!({"request_limit":REQUEST_LIMIT,"output_retries":OUTPUT_RETRIES});
    let id = claim.attempt_id;
    let authority = InferenceAuthority {
        requester_user_id: Some(target.requester),
        source_kind: Some("conversation".to_owned()),
        source_id: Some(format!("round:{}:attempt:{id}", claim.round_id)),
        conversation_input_id: Some(command.message_id),
        origin_claim: Some(
            serde_json::to_value(WorkObjectiveSeal {
                topic_id: target.topic_id,
                contact,
                external_target,
                kind: "work_objective".to_owned(),
                round: claim,
                input_id: command.message_id,
                role_id: command.role_id,
                effort: command.effort,
                reasoning_effort_override: command.reasoning_effort_override.map(str::to_owned),
                source_digest: source_digest(command.raw),
            })
            .map_err(|_| storage())?,
        ),
        ..Default::default()
    };
    crate::app::conversation::execution::submit_profile(db, store, id, &payload, &authority, None)
        .await
        .map_err(TextRejection::Inference)?;
    Ok(())
}

fn storage() -> TextRejection {
    TextRejection::Inference(InferenceError::Storage)
}

fn prompt(source: &str, demand: &str, chronology: &str) -> String {
    let hint =
        json!({"label_hint":demand.chars().take(120).collect::<String>(),"objective_hint":demand});
    let mut prompt = format!(
        "# Work creation input\n\n\
         The server will quote the source request unchanged in the Work objective. \
         Your objective field supplies complementary execution context, not a replacement. \
         The executor has no conversation history: preserve applicable earlier requirements \
         and corrections, resolve references, and identify this Work's assigned scope. \
         Do not weaken a requirement or silently substitute a different deliverable. \
         This Work accepts only a text result. Supply text context in paragraphs and an empty write_targets list.\n\n\
         ## Source request preserved by the server\n\n{}\n\n\
         ## Work submission hint\n\n{hint:#}",
        source.trim(),
    );
    if !chronology.trim().is_empty() {
        prompt.push_str("\n\n## Canonical conversation chronology\n\n");
        prompt.push_str(chronology);
    }
    prompt
}
