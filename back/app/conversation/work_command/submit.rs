//! A conversation tool can only enqueue a Work for its own agent.
//! The accepted model call and exact input are proved again at queue time.
use super::*;
use crate::app::{
    conversation::inference::RoundClaim,
    dispatch::Effort,
    conversation::execution_port::checkpoint::effects::EffectCall,
    messenger::native_input,
    services::native_capabilities as caps,
    conversation::execution_port::work::{
        chat_admission::{self, Submission},
        progress,
    },
};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(crate) fn schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["objective"],"properties":{
        "objective":{"type":"string","description":"Self-contained Work objective."},
        "label":{"type":"string"},
        "mode":{"type":"string","enum":["auto","exec","plan"]},
        "target_work_id":{"type":"string","description":"Exact galaris://work URI from the latest work_list or work_get in this conversation."},
        "expected_revision":{"type":"integer","minimum":1},
        "reason":{"type":"string"},
        "disposition":{"type":"string","enum":["CREATE_NEW","AMEND_QUEUED","AMEND_CURRENT","REPLACE"]}
    }})
}

pub(super) struct Request {
    predecessor: Option<(Uuid, i32)>,
    pub label: String,
    pub objective: String,
    pub action: String,
    pub route: Option<&'static str>,
    pub effort: Option<Effort>,
}

pub(super) fn parse(call: &EffectCall) -> Option<Request> {
    let args = &call.arguments;
    if args.iter().any(|(k, v)| match k.as_str() {
        "label" | "objective" => !v.is_string(),
        "mode" => !v.is_null() && !v.is_string(),
        "disposition" => v != "CREATE_NEW" && v != "REPLACE",
        "agent_id" | "project_task_uri" => !v.is_null(),
        // Ignored in Chat CREATE_NEW according to the public tool contract.
        "effort" | "document_access" | "target_work_id" | "expected_revision" | "reason" => false,
        _ => true,
    }) {
        return None;
    }
    let submitted = args.get("objective")?.as_str()?.trim();
    let objective = chat_admission::normalize_context_html(submitted)?;
    let supplied = args
        .get("label")
        .and_then(Value::as_str)
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(400)
        .collect::<String>();
    let identity = if supplied.is_empty() {
        submitted.chars().take(120).collect::<String>()
    } else {
        supplied.clone()
    };
    let label = if supplied.is_empty() {
        scraper::Html::parse_fragment(&objective)
            .root_element()
            .text()
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(120)
            .collect()
    } else {
        supplied
    };
    if label.is_empty() || label.contains('\0') {
        return None;
    }
    let mode = args.get("mode").and_then(Value::as_str).unwrap_or("auto");
    let (route, effort, parts) = match mode {
        "auto" => (None, None, vec![identity.as_str(), submitted, "standard"]),
        "plan" => (
            Some("PLAN"),
            Some(Effort::High),
            vec![identity.as_str(), submitted, mode, "auto"],
        ),
        "exec" => (
            Some("EXEC"),
            None,
            vec![identity.as_str(), submitted, mode, "auto"],
        ),
        _ => return None,
    };
    let digest = Sha256::digest(parts.join("\x1f").as_bytes());
    let mut action = format!("submit:{}", hex::encode(&digest[..16]));
    let predecessor = if args.get("disposition") == Some(&json!("REPLACE")) {
        let text = args.get("target_work_id")?.as_str()?.trim();
        let old = Uuid::parse_str(text.strip_prefix("galaris://work/").unwrap_or(text)).ok()?;
        let revision = i32::try_from(args.get("expected_revision")?.as_i64()?).ok()?;
        let hash = Sha256::digest(format!("{old}\x1f{submitted}").as_bytes());
        action = format!("replace:{}", hex::encode(&hash[..16]));
        Some((old, revision))
    } else {
        None
    };
    Some(Request {
        predecessor,
        objective,
        label,
        route,
        effort,
        action,
    })
}

#[derive(FromRow)]
pub(crate) struct Source {
    topic_id: Option<Uuid>,
    contact: Option<Uuid>,
    pub(super) input: Uuid,
    pub(crate) room: Uuid,
    pub(super) language: String,
    pub(super) text: String,
}

impl Source {
    pub(crate) fn digest(
        &self,
        claim: &RoundClaim,
        requester: i32,
    ) -> Result<[u8; 32], InferenceError> {
        let mut digest = Sha256::new();
        if let Some(contact) = self.contact {
            digest.update(b"contact:");
            digest.update(contact.as_bytes());
        }
        if let Some(topic) = self.topic_id {
            digest.update(topic.as_bytes());
        }
        digest.update(
            serde_json::to_vec(&(
                claim,
                requester,
                self.room,
                self.input,
                &self.language,
                &self.text,
            ))
            .map_err(|_| InferenceError::Storage)?,
        );
        Ok(digest.finalize().into())
    }

    pub(super) fn draft<'a>(
        &'a self,
        req: &'a Request,
        round: Uuid,
        link: Uuid,
        operation: Uuid,
        connection: i32,
    ) -> PreparedChatWork<'a> {
        PreparedChatWork {
            submission: Some(Submission {
                predecessor: req.predecessor.map(|v| v.0),
                operation,
                connection,
                route: req.route,
            }),
            external_target: None,
            input_id: self.input,
            round_id: round,
            link_id: link,
            action_key: &req.action,
            role_id: None,
            language: &self.language,
            source_text: &self.text,
            label: &req.label,
            context_html: &req.objective,
            effort: req.effort,
            reasoning_effort_override: None,
            preparation_cost: 0.0,
        }
    }
}

pub(crate) async fn source(
    db: &mut Tx<'_>,
    claim: &RoundClaim,
    requester: i32,
) -> Result<Source, InferenceError> {
    let input=sqlx::query_as::<_,Source>(
        concat!("SELECT ", crate::app::dream::live::topic_at_admission!("r.topic_id", "m.id", "r.id"),
        " AS topic_id,r.contact_memory_item_id contact,r.room_id room,r.language,m.id input,m.text
        FROM public.conversation_rounds r
        JOIN public.conversation_round_messages i ON i.round_id=r.id AND i.role='input' AND i.sequence=1
        JOIN public.messenger_messages m ON m.id=i.message_id AND m.messenger_room_id=r.room_id
        WHERE r.id=$1 AND r.requester_user_id=$2 AND r.driver_code='internal'
        AND m.contact_memory_item_id IS NOT DISTINCT FROM r.contact_memory_item_id
        AND m.requester_user_id=$2 AND m.deleted_at IS NULL AND m.status='admitted'
        AND m.platform='internal' AND m.direction='inbound' AND m.text IS NOT NULL
        AND NOT EXISTS(SELECT FROM public.conversation_round_messages more
          WHERE more.round_id=r.id AND more.role='input' AND more.message_id<>m.id)
        FOR SHARE OF i,m")
    ).bind(claim.round_id).bind(requester).fetch_optional(&mut **db).await.map_err(storage)?
    .ok_or(InferenceError::Forbidden)?;
    if !chat_admission::valid_source_text(&input.text)
        || !matches!(input.language.as_str(), "en" | "fr" | "zh")
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(input)
}

pub(crate) async fn submit(
    db: &mut Tx<'_>,
    claim: &RoundClaim,
    requester: i32,
    connection: i32,
    source: Source,
    call: &EffectCall,
    encryption: &Encryption,
    reads: &[crate::app::conversation::mcp_port::native::ToolReceipt],
) -> Result<Value, InferenceError> {
    let conflict = |code: &str| {
        let mut reply = json!({"created":false,"action":"CONFLICT","conflict":code});
        if code == "replacement_unavailable" {
            reply["next_action"] =
                json!("Re-read the target and its dependencies before choosing an action.");
        }
        Value::String(reply.to_string())
    };
    if call.arguments.get("disposition") == Some(&json!("REPLACE")) {
        let identifier = call
            .arguments
            .get("target_work_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if identifier.is_empty()
            || call
                .arguments
                .get("expected_revision")
                .is_none_or(Value::is_null)
        {
            return Ok(conflict("incomplete_replacement_target"));
        }
        if Uuid::parse_str(
            identifier
                .strip_prefix("galaris://work/")
                .unwrap_or(identifier),
        )
        .is_err()
        {
            return Ok(conflict("replacement_unavailable"));
        }
    }
    let req = parse(call).ok_or(InferenceError::InvalidRequest("Invalid work submission"))?;
    let target = native_input::lock_work_target(db, source.room, requester, source.input)
        .await?
        .filter(|t| t.agent_id == claim.agent_id && t.topic_id == source.topic_id)
        .ok_or(InferenceError::Forbidden)?;
    let mut existing=sqlx::query_scalar::<_,Uuid>("SELECT work_id FROM public.conversation_work_links WHERE round_id=$1 AND action_key=$2 FOR SHARE")
    .bind(claim.round_id).bind(&req.action).fetch_optional(&mut **db).await.map_err(storage)?;
    if let Some((old, revision)) = req.predecessor
        && existing.is_none()
    {
        if progress::conversation::observed_revision(reads, old) != Some(revision) {
            return Ok(conflict("replacement_unavailable"));
        }
        existing = previous_successor(db, claim, requester, connection, &source, old, &req).await?;
    }
    let id = if let Some(id) = existing {
        id
    } else {
        chat_admission::validate_auto_models_in(db, claim.agent_id, requester, Some(encryption))
            .await
            .map_err(admission_error)?;
        if req.route == Some("PLAN") {
            chat_admission::validate_high_in(
                db,
                true,
                claim.agent_id,
                requester,
                None,
                Some(encryption),
            )
            .await
            .map_err(admission_error)?;
        }
        let mut creation = db.begin().await.map_err(storage)?;
        let id = chat_admission::queue_submission_in(
            &mut creation,
            &target,
            source.draft(
                &req,
                claim.round_id,
                Uuid::new_v4(),
                call.operation_id,
                connection,
            ),
        )
        .await
        .map_err(admission_error)?;
        if let Some((old, revision)) = req.predecessor {
            let result =
                chat_admission::replacement::confirm(&mut creation, id, old, revision, requester)
                    .await;
            if let Err(error) = result {
                creation.rollback().await.map_err(storage)?;
                return match error {
                    LaunchError::Storage(_) | LaunchError::Inference(InferenceError::Storage) => {
                        Err(InferenceError::Storage)
                    }
                    _ => Ok(conflict("replacement_unavailable")),
                };
            }
        }
        creation.commit().await.map_err(storage)?;
        id
    };
    let arguments = serde_json::Map::from_iter([("work_id".to_string(), json!(id))]);
    let raw = progress::conversation::read(
        db,
        claim.agent_id,
        connection,
        source.room,
        false,
        &arguments,
    )
    .await?;
    let mut result: Value = serde_json::from_str(raw.as_str().ok_or(InferenceError::Storage)?)
        .map_err(|_| InferenceError::Storage)?;
    result["created"] = json!(existing.is_none());
    result["amended"] = json!(false);
    let disposition = if req.predecessor.is_some() {
        "REPLACE"
    } else {
        "CREATE_NEW"
    };
    result["action"] = json!(disposition);
    result["requested_action"] = json!(disposition);
    result["queued"] = json!(result["operational_state"] == "QUEUED");
    Ok(Value::String(result.to_string()))
}

// A repeat in another turn can identify a previous successor. It does
// not create another submission, release a queue or redirect delivery.
async fn previous_successor(
    db: &mut Tx<'_>,
    claim: &RoundClaim,
    requester: i32,
    connection: i32,
    source: &Source,
    old: Uuid,
    req: &Request,
) -> Result<Option<Uuid>, InferenceError> {
    let id=sqlx::query_scalar::<_,Uuid>(
        "SELECT w.id FROM public.work w
        JOIN public.conversation_work_links l ON l.work_id=w.id
        JOIN public.conversation_rounds r ON r.id=l.round_id
        JOIN public.messenger_rooms room ON room.id=r.room_id AND room.connection_id=w.messenger_connection_id
        JOIN public.conversation_round_attempts a ON a.round_id=r.id AND a.attempt_number=r.attempt_count
        WHERE w.source_work_id=$1 AND l.action_key=$2 AND l.round_id<>$3
          AND w.agent_id=$4 AND w.requester_user_id=$5 AND w.message_group_id=$6::uuid::text
          AND w.message_platform='internal' AND w.deleted_at IS NULL AND w.parent_id IS NULL
          AND r.room_id=$6 AND r.requester_user_id=$5 AND r.status='SUCCEEDED' AND r.delivery_state='DELIVERED'
          AND a.status='SUCCESS' AND a.worker_id='rust-native-chat'
          AND a.inference_admission->'native_submissions'->(w.id::text)=w.data#>'{native_chat_submission,operation}'
          AND w.data#>'{native_chat_submission,connection}'=to_jsonb($7::int)
          AND w.data#>>'{native_chat_submission,objective}'=$8 AND w.data->>'conversation_action_key'=l.action_key
          FOR SHARE OF w,l,r,a,room"
    ).bind(old).bind(&req.action).bind(claim.round_id).bind(claim.agent_id).bind(requester)
     .bind(source.room).bind(connection).bind(&req.objective).fetch_optional(&mut **db).await.map_err(storage)?;
    if let Some(work) = id
        && !chat_admission::replacement::confirmed(db, work, old)
            .await
            .map_err(storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(id)
}

pub(in crate::app::conversation) fn result_id(result: &Value, created: bool) -> Option<Uuid> {
    let result = serde_json::from_str::<Value>(result.as_str()?).ok()?;
    let id = Uuid::parse_str(result["id"].as_str()?).ok()?;
    (matches!(result["action"].as_str(), Some("CREATE_NEW" | "REPLACE"))
        && result["resource_uri"] == format!("galaris://work/{id}")
        && (!created || result["created"] == true))
        .then_some(id)
}

pub(crate) async fn verify(
    db: &mut Tx<'_>,
    claim: &RoundClaim,
    requester: i32,
    connection: i32,
    source: &Source,
    call: &EffectCall,
    result: &Value,
) -> Result<(), InferenceError> {
    if call.arguments.get("disposition") == Some(&json!("REPLACE"))
        && result
            .as_str()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .is_some_and(|v| v["action"] == "CONFLICT" && v["created"] == false)
    {
        return Ok(());
    }
    let id = result_id(result, false).ok_or(InferenceError::Forbidden)?;
    let req = parse(call).ok_or(InferenceError::Forbidden)?;
    if let Some((old, _)) = req.predecessor {
        if result_id(result, true).is_none()
            && previous_successor(db, claim, requester, connection, source, old, &req).await?
                == Some(id)
        {
            return Ok(());
        }
        if !chat_admission::replacement::confirmed(db, id, old)
            .await
            .map_err(storage)?
        {
            return Err(InferenceError::Forbidden);
        }
    }
    let valid=sqlx::query_scalar::<_,bool>(
    "SELECT true FROM public.conversation_work_links l JOIN public.work w ON w.id=l.work_id
    WHERE l.work_id=$1 AND l.round_id=$2 AND l.action_key=$3 AND w.agent_id=$4 AND w.requester_user_id=$5
    AND w.messenger_message_id=$6 AND w.message_group_id=$7 AND w.deleted_at IS NULL AND w.parent_id IS NULL
    AND w.data#>'{native_chat_submission,connection}'=to_jsonb($8::int) AND w.label=$9
    AND w.data#>>'{native_chat_submission,objective}'=$10 AND w.forced_route IS NOT DISTINCT FROM $11
    AND ($12::uuid IS NULL OR w.data#>'{native_chat_submission,operation}'=to_jsonb($12::uuid))
    FOR SHARE OF l,w"
 ).bind(id).bind(claim.round_id).bind(req.action).bind(claim.agent_id).bind(requester).bind(source.input).bind(source.room.to_string())
 .bind(connection).bind(req.label).bind(req.objective).bind(req.route).bind(result_id(result,true).map(|_|call.operation_id))
 .fetch_optional(&mut **db).await.map_err(storage)?;
    valid
        .filter(|v| *v)
        .map(|_| ())
        .ok_or(InferenceError::Forbidden)
}

/// Only the authenticated, previously committed effect may release this
/// reservation. In particular a model-authored Work URI is not a receipt.
pub(super) async fn claim(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    key: chat_admission::QueueKey,
    agent: i32,
    requester: i32,
    room: Uuid,
    encryption: Option<&Encryption>,
) -> Result<chat_admission::QueuedClaim, InferenceError> {
    use crate::app::conversation::execution::directory::{Directory, sealed_record};
    let encryption = encryption.ok_or(InferenceError::Forbidden)?;
    let (attempt, lease, record, mut outcome, acknowledgement): (Uuid, Uuid, Value, Value, String) = sqlx::query_as(
        "SELECT a.id,a.lease_token,a.inference_admission->'native_directory',r.execution_result,m.text
        FROM public.conversation_round_attempts a
        JOIN public.conversation_rounds r ON r.id=a.round_id AND r.attempt_count=a.attempt_number
        JOIN public.llm_inferences i ON i.id=a.id AND i.status='completed'
        JOIN public.llm_inference_attempts t ON t.inference_id=i.id AND t.number=i.generation AND t.status='completed'
        JOIN public.conversation_round_messages l ON l.round_id=r.id AND l.role='output' AND l.sequence=1
        JOIN public.messenger_messages m ON m.id=l.message_id AND m.messenger_room_id=r.room_id
        JOIN public.messenger_users u ON u.id=m.sender_messenger_user_id AND u.agent_id=$3 AND u.is_ai AND u.deleted_at IS NULL
        WHERE r.id=$1 AND r.requester_user_id=$2 AND r.status='SUCCEEDED' AND r.delivery_state='DELIVERED'
        AND r.control_action IS NULL AND r.effect_started AND a.status='SUCCESS'
        AND a.inference_admission->'native_effect'='true'::jsonb AND a.inference_admission->>'native_directory' IS NOT NULL
        AND i.request->>'purpose'='conversation.text' AND i.requester_user_id=$2
        AND i.authority->>'source_kind'='conversation' AND i.authority#>>'{origin_claim,kind}'='round'
        AND i.authority#>'{origin_claim,round_id}'=to_jsonb(r.id)
        AND i.authority#>'{origin_claim,attempt_id}'=to_jsonb(a.id)
        AND i.authority#>'{origin_claim,lease_token}'=to_jsonb(a.lease_token)
        AND t.completed_at<=a.finished_at AND r.execution_result->'success'='true'::jsonb
        AND m.direction='outbound' AND m.status='accepted' AND m.deleted_at IS NULL
        AND m.remote_message_id='standalone-round:'||r.id::text
        AND m.metadata->'conversation_round_id'=to_jsonb(r.id)
        AND (NOT (i.request ? 'run_file') OR
            (r.execution_result#>'{native_result,inference}'=to_jsonb(i.id)
                AND r.execution_result#>'{native_result,attempt}'=to_jsonb(t.id)
                AND r.execution_result#>'{native_result,digest}'=t.result->'run_file'))
        FOR SHARE OF a,r,i,t,l,m,u"
    ).bind(key.round_id).bind(requester).bind(agent).fetch_optional(&mut **db).await.map_err(storage)?.ok_or(InferenceError::Forbidden)?;
    crate::app::conversation::execution::projection::hydrate(db, key.round_id, &mut outcome)
        .await
        .map_err(storage)?;
    if outcome["result"] != acknowledgement {
        return Err(InferenceError::Forbidden);
    }
    let record = sealed_record(attempt, &record).await?;
    let text = encryption
        .decrypt(&record)
        .map_err(|_| InferenceError::Forbidden)?;
    let Directory(claim, user, reads, _): Directory<RoundClaim> =
        serde_json::from_str(&text).map_err(|_| InferenceError::Forbidden)?;
    if claim.agent_id != agent
        || user != requester
        || claim.attempt_id != attempt
        || claim.round_id != key.round_id
        || claim.lease_token != lease
    {
        return Err(InferenceError::Forbidden);
    }
    let input = source(db, &claim, user).await?;
    if input.room != room
        || !crate::core::authorize::lock_any(db, requester, None, &["CHAT_SEND"])
            .await
            .map_err(storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    let (service, connection) = caps::work_tool_access(db, agent, &caps::WORK_RUN).await?;
    let receipt = reads
        .iter()
        .find(|r| {
            !r.rejected
                && r.approval.is_none()
                && r.call.tool_name == "work_run"
                && result_id(&r.content, true) == Some(key.work_id)
        })
        .ok_or(InferenceError::Forbidden)?;
    if !receipt.binding.is_submission(
        agent,
        key.round_id,
        service,
        connection,
        input.digest(&claim, user)?,
    ) {
        return Err(InferenceError::Forbidden);
    }
    let req = parse(&receipt.call).ok_or(InferenceError::Forbidden)?;
    let draft = input.draft(
        &req,
        key.round_id,
        key.link_id,
        receipt.call.operation_id,
        connection,
    );
    chat_admission::claim_queued_in(
        db,
        store,
        chat_admission::AcceptedChatWork {
            work_id: key.work_id,
            room_id: room,
            agent_id: agent,
            requester,
            draft,
        },
        Some(encryption),
    )
    .await
    .map_err(admission_error)
}
