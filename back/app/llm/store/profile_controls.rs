//! Recheck profile access in the domain that admitted the run. The caller
//! authenticates the session and takes these locks before the inference lock.
use super::StoreError;
use crate::app::harness::contracts::InferenceError;
#[cfg(test)]
use super::InferenceStore;
#[cfg(test)]
use crate::{
    app::{
        agent::dialogue::lock_human_dialogue_for_role,
        conversation::{
            deep_control,
            execution::NATIVE_TEXT_WORKER,
            round_control::{self, Action, Control},
        },
        file_share::resolve_chat_image,
        messenger::native_input::{
            ConversationImage, channel_enabled, lock_draft_target, lock_target,
        },
        work::{self, LaunchError},
    },
    core::{authorize, params::crypto::Encryption, user::Actor},
};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
#[cfg(test)]
type Code = &'static str;

#[cfg(test)]
fn storage(_: sqlx::Error) -> Code {
    "storage"
}

#[cfg(test)]
enum Owner {
    Work,
    Round {
        room: Uuid,
        round: Uuid,
        number: i32,
    },
    Deep {
        room: Uuid,
        submission: Uuid,
        active: bool,
    },
}

/// An external sender's contact, the owning agent and a human Chat member
/// are distinct principals. Only a current member may open a Chat profile.
#[cfg(test)]
async fn lock_chat(
    tx: &mut Tx<'_>,
    actor: &Actor,
    room: Uuid,
    agent: i32,
    editing: bool,
    deep: bool,
    image: Option<sqlx::types::Json<ConversationImage>>,
) -> Result<bool, Code> {
    let user = actor.user.id;
    let target = if deep {
        lock_target(tx, room, user).await
    } else {
        lock_draft_target(tx, room, user).await
    }
    .map_err(InferenceError::code)?;
    let grant = if editing { "CHAT_SEND" } else { "CHAT_ACCESS" };
    if !target.is_some_and(|target| target.agent_id == agent)
        || !authorize::lock_any(tx, user, actor.role_id, &[grant])
            .await
            .map_err(storage)?
        || !lock_human_dialogue_for_role(tx, agent, user, actor.role_id)
            .await
            .map_err(storage)?
        || !channel_enabled(tx).await.map_err(storage)?
    {
        return Ok(false);
    }
    if let Some(image) = image {
        let binding = &image.binding;
        if Some(binding.role_id) != actor.role_id
            || resolve_chat_image(tx, room, agent, user, binding.role_id, &image.uri)
                .await
                .map_err(InferenceError::code)?
                != Some(binding.file_id)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
async fn lock_owner(
    tx: &mut Tx<'_>,
    actor: &Actor,
    run: Uuid,
    editing: bool,
) -> Result<Option<Owner>, Code> {
    let user = actor.user.id;
    let Some((origin, image)) = sqlx::query_as::<_, (String, Option<sqlx::types::Json<ConversationImage>>)>(
        "SELECT request#>>'{origin,kind}',authority->'conversation_image' FROM public.llm_inferences
         WHERE id=$1 AND requester_user_id=$2 AND request ? 'run_file'
           AND authority->'requester_user_id'=to_jsonb($2::integer)
           AND authority->'authenticated_direct' IS DISTINCT FROM 'true'::jsonb
           AND authority->'messenger_origin' IS DISTINCT FROM 'true'::jsonb
           AND request#>>'{execution,level}'='agent_run'
           AND request#>>'{execution,origin}'=authority->>'source_kind'
           AND (request#>>'{origin,kind}'=authority->>'source_kind'
             OR (request#>>'{origin,kind}'='deep' AND authority->>'source_kind'='conversation'))",
    )
    .bind(run)
    .bind(user)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?
    else {
        return Ok(None);
    };
    match origin.as_str() {
        "work" => {
            let grants = authorize::lock_granted_codes_in(
                tx, user, actor.role_id, &["WORK_ACCESS", "WORK_EDIT", "AGENT_MANAGE_ALL"],
            ).await.map_err(storage)?;
            if !grants.contains("WORK_EDIT") && (editing || !grants.contains("WORK_ACCESS")) {
                return Ok(None);
            }
            let global = grants.contains("AGENT_MANAGE_ALL");
            let valid = sqlx::query_scalar::<_, bool>(
                "SELECT true FROM public.llm_inferences i
                 JOIN public.work_attempts p ON p.id=(i.request#>>'{origin,attempt_id}')::uuid
                 JOIN public.work w ON w.id=p.work_id AND w.deleted_at IS NULL
                 JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
                 WHERE i.id=$1 AND (a.user_id=$2 OR $3) AND w.requester_user_id=$2
                   AND i.request->'agent_id'=to_jsonb(w.agent_id)
                   AND i.request#>'{origin,work_id}'=to_jsonb(w.id)
                   AND i.authority->'source_id'=to_jsonb(w.id)
                   AND i.authority#>'{origin_claim,inference_id}'=to_jsonb(i.id)
                   AND i.authority#>'{origin_claim,claim,agent_id}'=to_jsonb(w.agent_id)
                   AND CASE WHEN i.authority#>>'{origin_claim,claim,driver}'='openai_messages'
                       THEN i.authority->'manual_driver'='true'::jsonb
                         AND i.request->>'purpose'='agent.exec'
                         AND i.request->'run_id'=to_jsonb(i.id)
                         AND i.request->'llm_id'='null'::jsonb
                         AND i.authority#>'{origin_claim,claim,model_id}'='null'::jsonb
                         AND p.data#>'{agent_run,request_run_id}'=to_jsonb(i.id)
                         AND p.data#>'{native_external,context,agent}'=to_jsonb(w.agent_id)
                         AND p.data#>'{native_external,context,requester}'=to_jsonb(w.requester_user_id)
                         AND p.data#>'{native_external,attempt_id}'=to_jsonb(p.id)
                         AND i.authority#>'{origin_claim,lease_token}'=p.data#>'{native_external,lease_token}'
                       ELSE i.authority#>'{origin_claim,lease_token}'=to_jsonb(p.lease_token)
                         AND i.authority#>>'{origin_claim,claim,driver}' IN ('internal','claude_embedded')
                         AND (i.authority#>>'{origin_claim,claim,driver}'='claude_embedded')
                             =coalesce(i.authority->'manual_driver'='true'::jsonb,false)
                       END
                   AND i.authority#>'{origin_claim,claim,attempt_id}'=to_jsonb(p.id)
                   AND i.authority#>'{origin_claim,claim,work_id}'=to_jsonb(w.id)
                   AND i.authority#>'{origin_claim,claim,run_id}'=i.request->'run_id'
                 FOR NO KEY UPDATE OF w FOR SHARE OF a",
            )
            .bind(run)
            .bind(user)
            .bind(global)
            .fetch_optional(&mut **tx)
            .await
            .map_err(storage)?;
            Ok(valid.map(|_| Owner::Work))
        }
        "conversation" => {
            let Some((room, round, number, agent)) = sqlx::query_as::<_, (Uuid, Uuid, i32, i32)>(
                "SELECT r.room_id, r.id, a.attempt_number, (i.request->>'agent_id')::integer
                 FROM public.llm_inferences i
                 JOIN public.conversation_round_attempts a ON a.id=i.id
                 JOIN public.conversation_rounds r ON r.id=a.round_id
                 WHERE i.id=$1 AND r.requester_user_id=$2
                   AND a.worker_id=$3 AND r.driver_code='internal'
                   AND i.authority->'manual_driver' IS DISTINCT FROM 'true'::jsonb
                   AND i.request->>'purpose'='conversation.text'
                   AND i.request->'run_id'=to_jsonb(r.id)
                   AND i.request#>'{origin,round_id}'=to_jsonb(r.id)
                   AND i.authority->>'source_id'=concat('round:',r.id,':attempt:',a.id)
                   AND i.authority#>>'{origin_claim,kind}'='round'
                   AND i.authority#>'{origin_claim,agent_id}'=i.request->'agent_id'
                   AND i.authority#>'{origin_claim,round_id}'=to_jsonb(r.id)
                   AND i.authority#>'{origin_claim,attempt_id}'=to_jsonb(a.id)
                   AND i.authority#>'{origin_claim,lease_token}'=to_jsonb(a.lease_token)",
            )
            .bind(run)
            .bind(user)
            .bind(NATIVE_TEXT_WORKER)
            .fetch_optional(&mut **tx)
            .await
            .map_err(storage)?
            else {
                return Ok(None);
            };
            if !lock_chat(tx, actor, room, agent, editing, false, image).await? {
                return Ok(None);
            }
            // Keep the native room -> round -> inference lock order, including
            // when a command first authorizes a prior receipt for replay.
            let owned = sqlx::query_scalar::<_, bool>(
                "SELECT true FROM public.conversation_rounds
                 WHERE id=$1 AND room_id=$2 AND requester_user_id=$3 FOR NO KEY UPDATE",
            )
            .bind(round)
            .bind(room)
            .bind(user)
            .fetch_optional(&mut **tx)
            .await
            .map_err(storage)?;
            Ok(owned.map(|_| Owner::Round {
                room,
                round,
                number,
            }))
        }
        "deep" => {
            let Some((room, submission, agent)) = sqlx::query_as::<_, (Uuid, Uuid, i32)>(
                "SELECT s.room_id,d.id,s.agent_id FROM public.llm_inferences i
                 JOIN public.deep_submissions d ON d.id=(i.request->>'run_id')::uuid
                 JOIN public.deep_sessions s ON s.id=d.session_id
                 WHERE i.id=$1 AND s.requester_user_id=$2 AND i.request->>'purpose'='conversation.deep'
                   AND i.request->'agent_id'=to_jsonb(s.agent_id)
                   AND i.request#>'{origin,session_id}'=to_jsonb(s.id)
                   AND i.request#>'{origin,submission_id}'=to_jsonb(d.id)
                   AND i.authority->>'source_id'=concat('deep:',s.id,':submission:',d.id)
                   AND i.authority#>>'{origin_claim,kind}'='deep'
                   AND i.authority#>'{origin_claim,agent_id}'=to_jsonb(s.agent_id)
                   AND i.authority#>'{origin_claim,session_id}'=to_jsonb(s.id)
                   AND i.authority#>'{origin_claim,submission_id}'=to_jsonb(d.id)
                   AND i.authority#>'{origin_claim,lease_token}'=to_jsonb(i.id)",
            )
            .bind(run)
            .bind(user)
            .fetch_optional(&mut **tx)
            .await
            .map_err(storage)?
            else {
                return Ok(None);
            };
            if !lock_chat(tx, actor, room, agent, editing, true, image).await? {
                return Ok(None);
            }
            // The submission lease disappears on settlement. Its admission
            // still identifies the exact generation. A later approval may
            // have changed that binding while we waited for the room lock.
            let owned = sqlx::query_scalar::<_, bool>(
                "SELECT d.state IN ('queued','running','waiting_approval') AND NOT d.stop_requested
                      AND d.response_message_id IS NULL AND s.closed_at IS NULL AND NOT s.fork_pending
                 FROM public.llm_inferences i
                 JOIN public.deep_submissions d ON d.id=$2
                 JOIN public.deep_sessions s ON s.id=d.session_id
                 WHERE i.id=$1 AND s.room_id=$3 AND s.requester_user_id=$4 AND s.agent_id=$5
                   AND i.request#>'{origin,session_id}'=to_jsonb(s.id)
                   AND s.driver_code=i.authority#>>'{origin_claim,driver}'
                   AND d.inference_admission->'claim'=to_jsonb(i.id)
                   AND (d.lease_token IS NULL OR d.lease_token=i.id)
                   AND (NOT (i.authority ? 'conversation_image')
                        OR (s.driver_code='claude_embedded'
                          AND i.authority#>'{conversation_image,message_id}'=to_jsonb(d.message_id)))
                   AND coalesce(i.authority->'manual_driver'='true'::jsonb,false)=(s.driver_code<>'internal')
                   AND CASE WHEN s.driver_code='openai_messages'
                        THEN d.inference_admission->'native_external'='true'::jsonb
                         AND i.request->'llm_id'='null'::jsonb
                         AND i.authority#>'{origin_claim,model_id}'='null'::jsonb
                         AND d.inference_admission->'call_id'=i.authority#>'{origin_claim,call_id}'
                         AND d.inference_admission->'digest'=i.authority#>'{origin_claim,digest}'
                         AND d.inference_admission->'role_id'=i.authority#>'{origin_claim,role_id}'
                         AND i.authority#>'{origin_claim,message_id}'=to_jsonb(d.message_id)
                        ELSE s.driver_code IN ('internal','claude_embedded')
                         AND d.inference_admission->'model_id'=i.authority#>'{origin_claim,model_id}'
                         AND d.inference_admission->'model_code'=i.authority#>'{origin_claim,model_code}'
                         AND i.request->'llm_id'=i.authority#>'{origin_claim,model_id}'
                       END
                 FOR NO KEY UPDATE OF d FOR SHARE OF s",
            )
            .bind(run)
            .bind(submission)
            .bind(room)
            .bind(user)
            .bind(agent)
            .fetch_optional(&mut **tx)
            .await
            .map_err(storage)?;
            Ok(owned.map(|active| Owner::Deep {
                room,
                submission,
                active,
            }))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
pub(crate) async fn access(tx: &mut Tx<'_>, actor: &Actor, run: Uuid) -> Result<bool, Code> {
    Ok(lock_owner(tx, actor, run, false).await?.is_some())
}

#[cfg(test)]
pub(crate) async fn access_command(
    tx: &mut Tx<'_>,
    actor: &Actor,
    run: Uuid,
) -> Result<bool, Code> {
    Ok(lock_owner(tx, actor, run, true).await?.is_some())
}

#[derive(Default)]
#[cfg(test)]
pub(crate) struct View {
    pub pending_publication: bool,
    /// Only the owner's accepted conclusion may expose dependent content.
    pub suppress_stream: bool,
    pub hold: bool,
    pub stop: bool,
}

#[cfg(test)]
fn publication_pending(state: &str) -> Result<bool, Code> {
    match state {
        "pending" => Ok(true),
        "published" | "active" => Ok(false),
        _ => Err("forbidden"),
    }
}

/// Called only after locking the authenticated source and inference. A paid
/// inference can still fail an owner's final authorization or be superseded.
#[cfg(test)]
pub(crate) async fn view(
    tx: &mut Tx<'_>,
    actor: &Actor,
    run: Uuid,
    domain: &str,
    current: bool,
) -> Result<View, Code> {
    let mut view = View::default();
    let mut image = false;
    if domain == "work" {
        let publication = sqlx::query_as::<_, (bool, String)>(
            "SELECT coalesce(i.authority->'manual_driver'='true'::jsonb,false), CASE
               WHEN i.status<>'completed' THEN 'active'
               WHEN w.status='EXEC' AND p.status='CLAIMED' AND p.finished_at IS NULL
                    AND w.lease_token=p.lease_token AND w.attempt_count=p.attempt_number
                    AND NOT w.cancel_requested THEN 'pending'
               WHEN w.status='SUCCESS' AND p.status='SUCCESS' AND p.finished_at IS NOT NULL
                    AND w.attempt_count=p.attempt_number
                    AND CASE WHEN i.authority#>>'{origin_claim,claim,driver}'='openai_messages'
                        THEN p.data#>'{agent_run,request_run_id}'=to_jsonb(i.id)
                         AND p.data ? 'native_external'
                        ELSE p.data#>'{native_text,inference_id}'=to_jsonb(i.id)
                         AND p.data #> ARRAY['agent_inference_receipts',i.id::text]
                             =jsonb_build_object('run_id',i.request->'run_id','status','completed')
                        END
                    AND w.execution_result->'success'='true'::jsonb
                    AND w.execution_result#>'{native_result,inference}'=to_jsonb(i.id)
                    AND w.execution_result#>'{native_result,attempt}'=to_jsonb(a.id)
                    AND w.execution_result#>'{native_result,digest}'=a.result->'run_file'
                    THEN 'published'
               ELSE 'denied' END
             FROM public.llm_inferences i
             JOIN public.llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
             JOIN public.work_attempts first_attempt ON first_attempt.id=(i.request#>>'{origin,attempt_id}')::uuid
             JOIN public.work w ON w.id=first_attempt.work_id
             LEFT JOIN public.work_attempts p ON p.work_id=w.id AND p.attempt_number=w.attempt_count
                    AND (p.id=first_attempt.id OR
                        (i.authority#>>'{origin_claim,claim,driver}'='openai_messages'
                         AND p.data->'native_external'=first_attempt.data->'native_external'
                         AND p.data#>'{agent_run,request_run_id}'=to_jsonb(i.id)))
             WHERE i.id=$1 AND i.request->>'purpose'='agent.exec'
               AND (i.authority->'manual_driver'='true'::jsonb
                 OR first_attempt.data ?| ARRAY['native_tools','native_context'])",
        )
        .bind(run)
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage)?;
        if let Some((manual, publication)) = publication {
            view.suppress_stream = manual;
            view.pending_publication = publication_pending(&publication)?;
        }
    } else {
        let (is_deep, has_image, publication, stoppable) =
            sqlx::query_as::<_, (bool, bool, String, bool)>(
                "SELECT i.request->>'purpose'='conversation.deep',
                        i.authority ? 'conversation_image',
                    CASE
                     WHEN i.status<>'completed' THEN 'active'
                     WHEN d.state='running' AND d.lease_token=i.id AND NOT d.stop_requested
                      AND d.response_message_id IS NULL THEN 'pending'
                     WHEN d.state='completed' AND NOT d.stop_requested
                      AND d.inference_admission->'claim'=to_jsonb(i.id) THEN 'published'
                     WHEN r.status IN ('CLAIMED','RUNNING') AND p.status='CLAIMED'
                      AND r.lease_token=p.lease_token AND r.control_action IS NULL THEN 'pending'
                     WHEN r.status='SUCCEEDED' AND p.status='SUCCESS'
                      AND r.execution_result->'success'='true'::jsonb
                      AND r.execution_result#>'{native_result,inference}'=to_jsonb(i.id)
                      AND r.execution_result#>'{native_result,attempt}'=to_jsonb(a.id)
                      AND r.execution_result#>'{native_result,digest}'=a.result->'run_file'
                        THEN 'published'
                     ELSE 'denied' END,
                    coalesce(d.state IN ('queued','running','waiting_approval')
                     AND NOT d.stop_requested AND d.response_message_id IS NULL
                     AND s.closed_at IS NULL AND NOT s.fork_pending
                     AND s.target#>'{metadata,rust_native_text}'='true'::jsonb,false)
                 FROM public.llm_inferences i
                 JOIN public.llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
                 LEFT JOIN public.conversation_round_attempts p ON p.id=i.id
                      AND i.request->>'purpose'='conversation.text'
                 LEFT JOIN public.conversation_rounds r ON r.id=p.round_id AND p.attempt_number=r.attempt_count
                 LEFT JOIN public.deep_submissions d ON d.id=(i.request->>'run_id')::uuid
                      AND i.request->>'purpose'='conversation.deep'
                 LEFT JOIN public.deep_sessions s ON s.id=d.session_id
                 WHERE i.id=$1",
            )
            .bind(run)
            .fetch_one(&mut **tx)
            .await
            .map_err(storage)?;
        image = has_image;
        view.suppress_stream = is_deep || image;
        view.pending_publication = publication_pending(&publication)?;
        if is_deep {
            view.stop = current
                && !view.pending_publication
                && stoppable
                && authorize::lock_any(tx, actor.user.id, actor.role_id, &["CHAT_SEND"])
                    .await
                    .map_err(storage)?;
            return Ok(view);
        }
    }
    let grant = if domain == "work" {
        "WORK_EDIT"
    } else {
        "CHAT_SEND"
    };
    if current
        && !view.pending_publication
        && authorize::lock_any(tx, actor.user.id, actor.role_id, &[grant])
            .await
            .map_err(storage)?
    {
        (view.hold, view.stop) = if domain == "work" {
            work::execution_controls(tx, run).await.map_err(storage)?
        } else {
            round_control::execution_controls(tx, run)
                .await
                .map_err(storage)?
        };
        if image {
            view.hold = false;
        }
    }
    Ok(view)
}

/// Mirror a change made through the existing owner API before it releases
/// the source lock. The worker may still be draining a provider response.
/// A v1 command will see this new revision and reuse it for its receipt.
async fn owner_changed(
    db: &mut PgConnection,
    run: Uuid,
    source: &str,
) -> Result<(), InferenceError> {
    let updated = sqlx::query(
        "UPDATE public.llm_inferences i SET revision=revision+1
         WHERE i.id=$1 AND i.request ? 'run_file' AND i.authority->>'source_kind'=$2
           AND EXISTS (SELECT FROM public.llm_execution_states s
               WHERE s.inference_id=i.id AND s.revision=i.revision
                 AND s.state IN ('queued','running','pausing','paused','waiting'))",
    )
    .bind(run)
    .bind(source)
    .execute(&mut *db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if updated.rows_affected() == 1 {
        super::record_control(db, run)
            .await
            .map_err(|_| InferenceError::Storage)?;
    }
    Ok(())
}

pub(crate) async fn round_changed(db: &mut PgConnection, run: Uuid) -> Result<(), InferenceError> {
    owner_changed(db, run, "conversation").await
}

/// Closing a Claude approval and settling its provider turn may race. Lock
/// the matching inference even when it is still running. In that case the
/// worker will project the failure when it records the original conclusion.
/// Otherwise only append a state revision to the already parked execution.
pub(crate) async fn deep_approval_failed(
    db: &mut PgConnection,
    claim: &crate::app::conversation::inference::DeepClaim,
    requester: i32,
) -> Result<(), InferenceError> {
    let settled = sqlx::query_scalar::<_, bool>(
        "SELECT i.status IN ('interrupted','failed') FROM public.llm_inferences i
         WHERE i.id=$1 AND i.requester_user_id=$2 AND i.request ? 'run_file'
           AND i.request->>'purpose'='conversation.deep' AND i.request->'run_id'=to_jsonb($3::uuid)
           AND i.authority->>'source_kind'='conversation'
           AND i.authority->>'source_id'=concat('deep:',$4::uuid,':submission:',$3::uuid)
           AND i.authority->'manual_driver'='true'::jsonb
           AND i.authority#>>'{origin_claim,driver}'='claude_embedded'
           AND i.authority#>'{origin_claim,lease_token}'=to_jsonb(i.id)
           AND i.authority#>'{origin_claim,submission_id}'=to_jsonb($3::uuid)
           AND i.authority#>'{origin_claim,session_id}'=to_jsonb($4::uuid)
           AND i.authority#>'{origin_claim,agent_id}'=to_jsonb($5::integer)
         FOR UPDATE",
    )
    .bind(claim.lease_token)
    .bind(requester)
    .bind(claim.submission_id)
    .bind(claim.session_id)
    .bind(claim.agent_id)
    .fetch_optional(&mut *db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if settled == Some(true) {
        round_changed(db, claim.lease_token).await?;
    }
    Ok(())
}

pub(crate) async fn work_changed(db: &mut PgConnection, work: Uuid) -> Result<(), InferenceError> {
    let run = sqlx::query_scalar(
        "SELECT i.id FROM public.work w
         JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
         JOIN public.llm_inferences i
           ON i.id=CASE WHEN pg_input_is_valid(a.data#>>'{native_text,inference_id}','uuid')
                        THEN (a.data#>>'{native_text,inference_id}')::uuid
                        WHEN a.data ? 'native_external'
                         AND pg_input_is_valid(a.data#>>'{agent_run,request_run_id}','uuid')
                        THEN (a.data#>>'{agent_run,request_run_id}')::uuid END
         WHERE w.id=$1 AND i.request ? 'run_file' AND i.request->>'purpose'='agent.exec'
           AND i.authority->'source_id'=to_jsonb(w.id)
           AND (i.request#>'{origin,attempt_id}'=to_jsonb(a.id)
               OR (i.authority#>>'{origin_claim,claim,driver}'='openai_messages'
                 AND i.request#>'{origin,attempt_id}'=a.data#>'{native_external,attempt_id}'
                 AND i.authority#>'{origin_claim,lease_token}'=a.data#>'{native_external,lease_token}'))",
    )
    .bind(work)
    .fetch_optional(&mut *db)
    .await
    .map_err(|_| InferenceError::Storage)?;
    if let Some(run) = run {
        owner_changed(db, run, "work").await?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) async fn command(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    key: Option<&Encryption>,
    actor: &Actor,
    run: Uuid,
    action: &str,
) -> Result<(), Code> {
    let owner = lock_owner(tx, actor, run, true).await?.ok_or("forbidden")?;
    // A live approval owns a paid turn and a durable checkpoint. Hold that
    // batch in place so the same worker can continue after a human answer.
    // Already parked Work approvals remain under Work's pause_reasons.
    if matches!(action, "pause" | "resume") {
        let changed = sqlx::query(
            "UPDATE public.llm_inferences i
                SET authority=jsonb_set(i.authority,'{approval_batch,paused}',to_jsonb($2::boolean))
              WHERE i.id=$1 AND i.status IN ('running','queued') AND i.request ? 'run_file'
                AND NOT (i.authority ? 'conversation_image')
                AND i.authority#>'{approval_batch,settled}'='false'::jsonb
                AND ($2 OR i.authority#>'{approval_batch,paused}'='true'::jsonb)
                AND EXISTS (SELECT FROM public.llm_inference_attempts t
                    WHERE t.inference_id=i.id AND t.number=i.generation
                      AND i.authority#>'{approval_batch,attempt}'=to_jsonb(t.id))
                AND ((i.request->>'purpose'='conversation.text' AND EXISTS (
                    SELECT FROM public.conversation_round_attempts a
                    JOIN public.conversation_rounds r ON r.id=a.round_id
                    WHERE a.id=i.id AND a.attempt_number=r.attempt_count
                      AND r.status IN ('CLAIMED','RUNNING') AND r.control_action IS NULL
                      AND r.lease_token=a.lease_token AND a.status='CLAIMED'))
                  OR (i.request->>'purpose'='agent.exec' AND EXISTS (
                    SELECT FROM public.work_attempts p JOIN public.work w ON w.id=p.work_id
                    WHERE p.id=(i.request#>>'{origin,attempt_id}')::uuid
                      AND p.attempt_number=w.attempt_count AND p.status='CLAIMED'
                      AND p.lease_token=w.lease_token AND w.status='EXEC'
                      AND NOT w.paused AND NOT w.cancel_requested)))",
        )
        .bind(run)
        .bind(action == "pause")
        .execute(&mut **tx)
        .await
        .map_err(storage)?;
        if changed.rows_affected() == 1 {
            return Ok(());
        }
    }
    match owner {
        Owner::Deep {
            room,
            submission,
            active,
        } => {
            if action != "stop" {
                return Err("unsupported");
            }
            // Native Chat treats a stop on an already interrupted submission
            // as successful. Do not allocate a revision for that no-op here.
            if !active {
                return Err("conflict");
            }
            match deep_control::stop(tx, room, submission, key)
                .await
                .map_err(InferenceError::code)?
            {
                deep_control::Stop::Accepted => Ok(()),
                deep_control::Stop::NotFound => Err("not_found"),
                deep_control::Stop::Unsupported => Err("unsupported"),
            }
        }
        Owner::Work => work::control_execution(tx, actor, run, action)
            .await
            .map_err(|error| match error {
                LaunchError::InvalidInput => "invalid_request",
                LaunchError::Forbidden => "forbidden",
                LaunchError::NotFound => "not_found",
                LaunchError::Conflict => "conflict",
                LaunchError::Unsupported => "unsupported",
                LaunchError::Inference(error) => error.code(),
                LaunchError::Storage(_) => "storage",
            }),
        Owner::Round {
            room,
            round,
            number,
        } => {
            let action = match action {
                "pause" => Action::Pause,
                "stop" => Action::Stop,
                "resume" => Action::Resume,
                _ => return Err("unsupported"),
            };
            match round_control::request(tx, store, room, round, actor.user.id, actor.role_id, number, action)
                .await
                .map_err(InferenceError::code)?
            {
                Control::Accepted(_) => Ok(()),
                Control::NotFound => Err("not_found"),
                Control::AttemptChanged => Err("stale_revision"),
                Control::Unavailable => Err("conflict"),
            }
        }
    }
}

/// Only follow a manual pause or an explicit transfer of an interrupted
/// tool journal. A plain retry of a failed run starts a separate execution.
pub(crate) async fn successor(tx: &mut Tx<'_>, run: Uuid) -> Result<Option<Uuid>, StoreError> {
    Ok(sqlx::query_scalar(
        "WITH source AS (
             SELECT id, status, authority, request, requester_user_id FROM public.llm_inferences
             WHERE id=$1 AND request ? 'run_file'
         ), resumed AS (
             SELECT (a.data#>>'{native_text,inference_id}')::uuid AS id
             FROM source i
             JOIN public.work_attempts p ON p.id=(i.request#>>'{origin,attempt_id}')::uuid
                 AND p.data#>'{native_text,inference_id}'=to_jsonb(i.id)
             JOIN public.work_attempts a ON a.work_id=p.work_id
                 AND a.attempt_number=p.attempt_number+1
                 AND a.data->'native_retry_of'=to_jsonb(p.id)
             WHERE i.authority->>'source_kind'='work' AND i.request->>'purpose'='agent.exec'
               AND i.authority->'source_id'=to_jsonb(p.work_id)
               AND ((p.status='CANCELLED' AND p.data ? 'native_pause_by')
                 OR (i.status='interrupted' AND p.status='ERROR' AND p.finished_at IS NOT NULL
                   AND a.data->'native_restore_from'=to_jsonb(p.id)
                   AND p.data#>'{native_text,claim,run_id}'=i.request->'run_id'
                   AND a.data#>'{native_text,claim,run_id}'=i.request->'run_id'
                   AND p.data #> ARRAY['agent_inference_receipts',i.id::text]
                       =jsonb_build_object('run_id',i.request->'run_id','status','interrupted')
                   AND (a.data#>'{native_tools,effects}') @> (p.data#>'{native_tools,effects}')))
             UNION ALL
             SELECT a.id FROM source i
             JOIN public.conversation_round_attempts p ON p.id=i.id AND p.status='USER_PAUSED'
             JOIN public.conversation_round_attempts a ON a.round_id=p.round_id
                 AND a.attempt_number=p.attempt_number+1
             WHERE i.authority->>'source_kind'='conversation'
               AND i.request->>'purpose'='conversation.text'
               AND i.request->'run_id'=to_jsonb(p.round_id)
         )
         SELECT n.id FROM source i CROSS JOIN resumed a
         JOIN public.llm_inferences n ON n.id=a.id
         WHERE n.request ? 'run_file' AND n.requester_user_id=i.requester_user_id
           AND n.authority->'source_kind'=i.authority->'source_kind'
           AND n.request->'agent_id'=i.request->'agent_id'
           AND n.request->'run_id'=i.request->'run_id'
           AND n.request->'purpose'=i.request->'purpose'",
    )
    .bind(run)
    .fetch_optional(&mut **tx)
    .await?)
}

/// This projection can run while settling an inference. Take no owner locks
/// here. A manual hold takes precedence over a pending approval without
/// resolving that approval or publishing a late supplier response. Work can
/// finish a parked actor before updating its own row in the same transaction.
pub(crate) async fn projected_state(
    db: &mut PgConnection,
    run: Uuid,
    default_state: &str,
    has_waits: bool,
) -> Result<String, StoreError> {
    let Some(control) = sqlx::query_scalar::<_, Option<String>>(
        "SELECT CASE
           WHEN d.stop_requested OR d.state='cancelled' THEN 'stop'
           WHEN d.state='waiting_approval' THEN 'parked'
           WHEN d.state='failed' AND i.authority#>>'{origin_claim,driver}'='claude_embedded'
               AND i.status IN ('interrupted','failed') THEN 'failed'
           WHEN w.cancel_requested OR (w.status='ERROR' AND p.status IN
               ('WAITING_APPROVAL','WAITING_CHILDREN','CANCELLED')) THEN 'stop'
           WHEN r.control_action='stop' OR r.status='CANCELLED' THEN 'stop'
           WHEN p.data ? 'native_external' AND w.status='DISPATCH' AND w.paused
               AND p.status IN ('WAITING_APPROVAL','WAITING_CHILDREN') THEN 'external_hold'
           WHEN w.paused AND (p.data ? 'native_pause_by' OR w.data->'pause_reasons' ? 'user')
               THEN 'pause'
           WHEN w.paused AND w.data->'pause_reasons' ? 'child' THEN 'waiting'
           WHEN w.status='DISPATCH' AND p.status='WAITING_APPROVAL' THEN 'approval'
           WHEN NOT w.paused AND w.status='DISPATCH' AND p.data ? 'native_pause_by'
               AND w.data#>'{native_retry,previous_attempt}'=to_jsonb(p.id) THEN 'resume'
           WHEN r.control_action='pause' OR r.status='PAUSED' THEN 'pause'
           WHEN r.id IS NULL AND a.status='USER_PAUSED' THEN 'resume'
         END
         FROM public.llm_inferences i
         LEFT JOIN (public.work_attempts p JOIN public.work w ON w.id=p.work_id
             AND p.attempt_number=w.attempt_count)
             ON i.authority->>'source_kind'='work'
             AND i.request->>'purpose'='agent.exec'
             AND w.id=(i.request#>>'{origin,work_id}')::uuid
             AND ((p.id=(i.request#>>'{origin,attempt_id}')::uuid
                    AND p.data#>'{native_text,inference_id}'=to_jsonb(i.id))
               OR (i.authority#>>'{origin_claim,claim,driver}'='openai_messages'
                    AND p.data#>'{agent_run,request_run_id}'=to_jsonb(i.id)
                    AND p.data#>'{native_external,attempt_id}'=i.request#>'{origin,attempt_id}'
                    AND p.data#>'{native_external,lease_token}'=i.authority#>'{origin_claim,lease_token}'))
         LEFT JOIN public.conversation_round_attempts a ON a.id=i.id
             AND i.authority->>'source_kind'='conversation'
             AND i.request->>'purpose'='conversation.text'
         LEFT JOIN public.conversation_rounds r ON r.id=a.round_id AND a.attempt_number=r.attempt_count
         LEFT JOIN public.deep_submissions d ON d.id=(i.request->>'run_id')::uuid
             AND i.authority->>'source_kind'='conversation'
             AND i.request->>'purpose'='conversation.deep'
             AND d.inference_admission->'claim'=to_jsonb(i.id)
             AND i.authority#>'{origin_claim,session_id}'=to_jsonb(d.session_id)
         WHERE i.id=$1 AND i.request ? 'run_file'
           AND i.request->>'purpose' IN ('agent.exec','conversation.text','conversation.deep')",
    )
    .bind(run)
    .fetch_optional(db)
    .await?
    else {
        return Ok(default_state.to_owned());
    };
    let active = matches!(default_state, "running" | "queued" | "pausing" | "stopping");
    Ok(match control.as_deref() {
        Some("stop") if active => "stopping",
        Some("stop") => "cancelled",
        Some("failed") => "failed",
        Some("external_hold") if active || default_state == "paused" => "paused",
        Some("parked") => "paused",
        Some("pause") if active => "pausing",
        Some("pause") => "paused",
        Some("resume") => "queued",
        Some("waiting") => "waiting",
        Some("approval") if !has_waits && default_state == "paused" => "queued",
        _ if has_waits && matches!(default_state, "running" | "queued" | "paused") => "waiting",
        _ => default_state,
    }
    .to_owned())
}
