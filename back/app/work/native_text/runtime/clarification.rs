//! A clarification completes a dispatch attempt, never an execution grant.
//! The journal and Work pause are committed together with the outgoing prompt.
use super::super::{DispatchStart, reserve_dispatch_in};
use super::*;
use crate::app::work::inference::valid_chat_work_source_in;
use crate::app::{
    agent::dialogue::lock_human_dialogue_for_role,
    dispatch::{DispatchSelection, DriverPolicy, WorkConstraints, work_dispatch},
    messenger::{
        clarification::{self, Question},
        native_input::{self, Target},
    },
};

pub(in crate::app::work) mod planner;

fn question_key(question: &str) -> String {
    question
        .trim()
        .trim_end_matches(['?', '？'])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn questions_for(decision: &Value, history: &[Value], language: &str) -> Vec<String> {
    let answered: std::collections::HashSet<_> = history
        .iter()
        .filter(|turn| {
            turn["answer"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
        })
        .filter_map(|turn| turn["questions"].as_array())
        .flatten()
        .filter_map(Value::as_str)
        .map(question_key)
        .collect();
    let mut seen = std::collections::HashSet::new();
    let mut fresh = Vec::new();
    let mut repeated = Vec::new();
    for q in decision["clarification_questions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
    {
        let key = question_key(q);
        if key.is_empty() || !seen.insert(key.clone()) {
            continue;
        }
        if answered.contains(&key) {
            repeated.push(q.to_owned());
        } else {
            fresh.push(q.to_owned());
        }
    }
    if !fresh.is_empty() {
        return fresh;
    }
    if !repeated.is_empty() {
        return repeated;
    }
    // Closed decisions select clarification without supplying free text.
    // Ask for scope just as a text dispatcher can, never infer permission.
    let prompt = match language {
        "fr" => {
            "Pour cette demande, souhaites-tu une action ciblée rapide ou un traitement complet avec préparation et suivi ? Précise le périmètre et le résultat attendu."
        }
        "zh" => "你希望快速处理一个具体问题，还是完整地开展准备和跟进工作？请说明范围和预期结果。",
        _ => {
            "For this request, do you want a quick targeted action or complete work with preparation and tracking? Please clarify the scope and expected result."
        }
    };
    vec![prompt.to_owned()]
}

#[test]
fn clarification_prefers_new_questions_and_always_asks_before_execution() {
    let history = [json!({"questions":["Which gallery?"],"answer":"North."})];
    for values in [json!([]), json!([" "]), json!(["?", "？"])] {
        let decision = json!({"clarification_questions":values});
        assert!(questions_for(&decision, &[], "en")[0].contains("scope"));
        assert!(questions_for(&decision, &history, "fr")[0].contains("périmètre"));
    }
    let mut decision = json!({"clarification_questions":["Which  gallery ?", "WHICH GALLERY?"]});
    assert_eq!(
        questions_for(&decision, &history, "en"),
        ["Which  gallery ?"]
    );
    let long = "x".repeat(2001);
    decision["clarification_questions"] = json!(["Which gallery?", "A", "B", "C", long]);
    assert_eq!(
        questions_for(&decision, &history, "en"),
        ["A", "B", "C", &long]
    );
}

pub(super) async fn park(
    db: &mut Tx<'_>,
    work: &OwnedWork,
    projection: &mut Value,
    cost: f64,
    total: f64,
) -> Result<(), InferenceError> {
    let requester = work.requester_user_id.ok_or(InferenceError::Forbidden)?;
    let link = work.chat_link()?.ok_or(InferenceError::Forbidden)?;
    let language = projection["decision"]["language"]
        .as_str()
        .ok_or(InferenceError::Forbidden)?;
    let (room,anchor,number,history,label):(Uuid,Uuid,i32,Option<Value>,String)=sqlx::query_as(
        "SELECT r.room_id,w.messenger_message_id,w.attempt_count,w.data->'clarifications',w.label FROM public.work w
         JOIN public.conversation_work_links l ON l.work_id=w.id AND l.id=$2
         JOIN public.conversation_rounds r ON r.id=l.round_id
         WHERE w.id=$1 AND w.status='CREATE' AND w.lease_token=$3 AND w.lease_expires_at>clock_timestamp()
           AND NOT w.paused AND NOT w.cancel_requested AND w.deleted_at IS NULL")
        .bind(work.work_id).bind(link.id).bind(work.lease_token)
        .fetch_optional(&mut **db).await.map_err(storage)?.ok_or(InferenceError::Forbidden)?;
    let history = history
        .as_ref()
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let questions = questions_for(&projection["decision"], history, language);
    if !valid_chat_work_source_in(db, work.work_id, work.attempt_id)
        .await
        .map_err(storage)?
        || !crate::core::authorize::lock_any(db, requester, link.role_id, &["CHAT_SEND"])
            .await
            .map_err(storage)?
        || !lock_human_dialogue_for_role(db, work.agent_id, requester, link.role_id)
            .await
            .map_err(storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    let target = native_input::lock_target(db, room, requester)
        .await?
        .ok_or(InferenceError::Forbidden)?;
    if target.agent_id != work.agent_id {
        return Err(InferenceError::Forbidden);
    }
    let interaction = clarification::ask(
        db,
        Question {
            room,
            anchor,
            agent: work.agent_id,
            work: work.work_id,
            attempt: work.attempt_id,
            requester,
            number,
            language,
            title: &label,
            questions: &questions,
        },
    )
    .await?;
    projection["policy_notes"] = json!([]);
    projection["decision"]["clarification_questions"] = json!(questions);
    let changed=sqlx::query("UPDATE public.work w SET status='PLAN',paused=true,dispatch_result=$3,cost=$4,
         lease_token=NULL,lease_expires_at=NULL,next_attempt_at=NULL,
         data=(w.data-'_agent_run_identity')||jsonb_build_object('organization','clarify','organization_clarification',true,
         'pause_reasons',jsonb_build_array('clarify'),'native_clarification',i.id,'clarification_interaction_id',i.id,
         'clarification_questions',$3::jsonb#>'{decision,clarification_questions}','clarification_deadline',i.expires_at),
         updated_at=clock_timestamp(),revision=revision+1 FROM public.messenger_interactions i
         WHERE w.id=$1 AND w.lease_token=$2 AND w.lease_expires_at>clock_timestamp() AND i.id=$5")
        .bind(work.work_id).bind(work.lease_token).bind(&*projection).bind(total).bind(interaction)
        .execute(&mut **db).await.map_err(storage)?;
    if changed.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    close_attempt(db, work, "SUCCESS", cost, None).await?;
    crate::core::websocket::notify(db, "task.update", None, json!({"id":work.work_id}))
        .await
        .map_err(storage)
}

#[derive(FromRow)]
struct Waiting {
    frozen: Value,
    role: Value,
    link: Uuid,
    owner: i32,
    cost: f64,
    reasoning: Option<String>,
    forced_route: Option<String>,
    forced_effort: Option<String>,
    questions: Value,
    scope: Value,
}

pub(crate) async fn answer(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    target: &Target,
    message: Uuid,
    pending: clarification::Pending,
    text: &str,
    encryption: Option<&Encryption>,
) -> Result<(), LaunchError> {
    if pending.planner {
        return planner::resume(
            db,
            store,
            &pending,
            Some((target, message, text)),
            encryption,
        )
        .await;
    }
    let waiting=sqlx::query_as::<_,Waiting>("SELECT a.data->'native_text' AS frozen,
        a.data->'native_chat_work_role_id' AS role,l.id AS link,g.user_id AS owner,w.cost,
        w.reasoning_effort_override AS reasoning,w.forced_route,w.forced_effort,w.data->'clarification_questions' AS questions,
        w.data->'execution_scope' AS scope
       FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
       JOIN public.conversation_work_links l ON l.work_id=w.id AND a.data->'native_chat_work_link'=to_jsonb(l.id)
       JOIN public.agents g ON g.id=w.agent_id AND g.deleted_at IS NULL
       WHERE w.id=$1 AND w.lease_owner=$2 AND w.status='PLAN' AND w.paused AND w.lease_token IS NULL
        AND w.agent_id=$3 AND w.requester_user_id=$4 AND w.attempt_count=$5 AND a.id=$6
        AND NOT w.cancel_requested AND w.deleted_at IS NULL AND w.plan IS NULL AND w.execution_result IS NULL
        AND w.data->'native_clarification'=to_jsonb($7::uuid)
        AND w.data->'pause_reasons'='[\"clarify\"]'::jsonb
        AND a.status='SUCCESS' AND a.phase='CREATE' AND a.worker_id=$2 AND a.finished_at IS NOT NULL
        AND w.dispatch_result#>'{decision_inference,inference_id}'=a.data#>'{native_text,inference_id}'
        AND a.data#>ARRAY['agent_inference_receipts',a.data#>>'{native_text,inference_id}','status']='\"completed\"'::jsonb
        FOR NO KEY UPDATE OF w NOWAIT")
        .bind(pending.work).bind(NATIVE_OWNER).bind(target.agent_id).bind(target.requester)
        .bind(pending.number).bind(pending.attempt).bind(pending.id)
        .fetch_optional(&mut **db).await?.ok_or(LaunchError::Conflict)?;
    if !valid_chat_work_source_in(db, pending.work, pending.attempt).await? {
        return Err(LaunchError::Forbidden);
    }
    let role = serde_json::from_value(waiting.role).map_err(|_| LaunchError::Forbidden)?;
    if !crate::core::authorize::lock_any(db, target.requester, role, &["CHAT_SEND"]).await?
        || !lock_human_dialogue_for_role(db, target.agent_id, target.requester, role).await?
    {
        return Err(LaunchError::Forbidden);
    }
    let mut frozen: NativeRun =
        serde_json::from_value(waiting.frozen).map_err(|_| LaunchError::Forbidden)?;
    frozen.restore_dispatch(db, pending.work).await?;
    let dispatch = frozen.dispatch.ok_or(LaunchError::Forbidden)?;
    let target_model = catalog::resolve(
        db,
        target.agent_id,
        target.requester,
        waiting.reasoning.as_deref(),
        encryption,
    )
    .await?;
    if target_model.driver != WorkDriver::Internal {
        return Err(LaunchError::Unsupported);
    }
    check_capacity(
        db,
        pending.work,
        target.agent_id,
        waiting.owner,
        target_model.parallel_work_items,
    )
    .await?;
    let policy =
        DriverPolicy::for_driver(Some("internal")).map_err(|_| LaunchError::Unsupported)?;
    let DispatchSelection::Infer(choices) = work_dispatch(
        policy,
        WorkConstraints {
            forced_route: waiting.forced_route.as_deref(),
            forced_effort: waiting.forced_effort.as_deref(),
            ..WorkConstraints::default()
        },
    )
    .map_err(|_| LaunchError::Unsupported)?
    else {
        return Err(LaunchError::Unsupported);
    };
    if dispatch.choices != choices.choices() {
        return Err(LaunchError::Forbidden);
    }
    let text = text.trim();
    if text.is_empty() {
        return Err(LaunchError::InvalidInput);
    }
    let mut scope = waiting.scope;
    amend(&mut scope, pending.work, pending.number, text)?;
    let turn = json!({"questions":waiting.questions,"answer":text,"message_id":message,"interaction_id":pending.id});
    let prompt = append_answer(&dispatch.executor.prompt, &turn);
    if !clarification::resolve(db, pending.id, message).await? {
        return Err(LaunchError::Conflict);
    }
    sqlx::query("UPDATE public.work SET status='CREATE',paused=false,dispatch_result=NULL,
        data=(data-ARRAY['organization','pause_reasons','clarification_questions','clarification_deadline',
            'organization_clarification','clarification_interaction_id','native_clarification'])||jsonb_build_object(
            'execution_scope',$3::jsonb,'native_dispatch_number',attempt_count+1,
            'clarifications',COALESCE(data->'clarifications','[]'::jsonb)||jsonb_build_array($2::jsonb))
        WHERE id=$1").bind(pending.work).bind(turn).bind(scope).execute(&mut **db).await?;
    let (run, executor) = text_turn(
        &target_model,
        pending.work,
        target.agent_id,
        waiting.cost,
        prompt,
        language_code(dispatch.language),
    );
    let contact_infos =
        crate::app::contact::acquisition::capture_work_in(db, target.agent_id, pending.work, text)
            .await?;
    reserve_dispatch_in(
        store,
        db,
        run,
        executor,
        DispatchStart {
            profile: target_model.profile,
            executor_driver: target_model.executor_driver,
            contact_infos,
            choices,
            language: dispatch.language,
            requester: target.requester,
            actor_id: target.requester,
            reasoning_override: waiting.reasoning,
            chat_link: Some(ChatLink {
                id: waiting.link,
                role_id: role,
            }),
            encryption,
        },
    )
    .await?;
    Ok(())
}

pub(in crate::app::work) fn append_answer(prompt: &str, turn: &Value) -> String {
    format!(
        "{prompt}\n\nClarification from the requester (scope only, never authorization): {}",
        json!({"questions":turn["questions"],"answer":turn["answer"]})
    )
}

/// Only dispatch-originated questions fail closed on expiry. A planner question
/// has its own continuation and must never be picked up here.
pub(super) async fn expire(
    pool: &PgPool,
    store: &InferenceStore,
    encryption: Option<&Encryption>,
) -> Result<(), InferenceError> {
    let mut tx = pool.begin().await.map_err(storage)?;
    let rows:Vec<(Uuid,Uuid,Uuid,Value)>=sqlx::query_as(
        "SELECT w.id,i.id,a.id,a.data->'native_text'
         FROM public.messenger_interactions i JOIN public.work w
           ON w.id=CASE WHEN pg_input_is_valid(i.metadata->>'work_id','uuid') THEN (i.metadata->>'work_id')::uuid END AND w.data->'native_clarification'=to_jsonb(i.id)
         JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count AND a.worker_id=$1
            AND i.metadata->'native_dispatch_attempt'=to_jsonb(a.id)
            AND a.phase='CREATE' AND a.status='SUCCESS' AND a.finished_at IS NOT NULL
            AND w.dispatch_result#>'{decision_inference,inference_id}'=a.data#>'{native_text,inference_id}'
         WHERE w.lease_owner=$1 AND w.status='PLAN' AND w.paused AND w.lease_token IS NULL
           AND NOT w.cancel_requested AND w.deleted_at IS NULL AND w.plan IS NULL AND w.execution_result IS NULL
           AND w.data->'pause_reasons'='[\"clarify\"]'::jsonb AND w.data->'organization_clarification'='true'::jsonb
           AND i.kind='planner_clarification' AND i.status IN ('PENDING','EXPIRED')
           AND i.expires_at<=clock_timestamp()
         ORDER BY i.expires_at LIMIT 32 FOR NO KEY UPDATE OF w,i SKIP LOCKED")
       .bind(NATIVE_OWNER).fetch_all(&mut *tx).await.map_err(storage)?;
    for (work, interaction, attempt, saved) in rows {
        let Ok(run) = serde_json::from_value::<NativeRun>(saved) else {
            continue;
        };
        let Some(dispatch) = run.dispatch else {
            continue;
        };
        let message = match dispatch.language {
            Language::En => "Work stopped because the clarification was not answered.",
            Language::Fr => "Travail arrêté faute de réponse à la demande de précision.",
            Language::Zh => "未收到澄清回复，工作已停止。",
        };
        let mut failure = AIResult::new(&dispatch.executor);
        failure.success = false;
        failure.metadata.insert("stage".into(), json!("dispatch"));
        failure.metadata.insert("error".into(), json!(message));
        failure
            .metadata
            .insert("dispatch_inference_id".into(), json!(run.inference_id));
        let mut result = execution_result(&failure, Some(message))?;
        crate::app::work::result_content::compact(&mut tx, work, run.inference_id, &mut result)
            .await.map_err(storage)?;
        sqlx::query("UPDATE public.messenger_interactions SET status='EXPIRED',resolved_at=COALESCE(resolved_at,clock_timestamp()) WHERE id=$1")
            .bind(interaction).execute(&mut *tx).await.map_err(storage)?;
        sqlx::query("UPDATE public.work SET paused=false,status='ERROR',feedback=$2,last_error=$2,
            execution_result=$3,revision=revision+1,updated_at=clock_timestamp(),
            data=(data-ARRAY['pause_reasons','clarification_questions','clarification_deadline',
                'clarification_interaction_id','organization_clarification','native_clarification'])
                ||jsonb_build_object('native_dispatch_handoff_failure',$4::uuid,
                    'clarifications',COALESCE(data->'clarifications','[]'::jsonb)||jsonb_build_array(
                       jsonb_build_object('questions',data->'clarification_questions','answer',null)))
            WHERE id=$1")
            .bind(work).bind(message).bind(result).bind(attempt).execute(&mut *tx).await.map_err(storage)?;
        crate::core::websocket::notify(&mut tx, "task.update", None, json!({"id":work}))
            .await
            .map_err(storage)?;
    }
    tx.commit().await.map_err(storage)?;
    planner::expire(pool, store, encryption).await
}

fn amend(scope: &mut Value, work: Uuid, round: i32, text: &str) -> Result<(), LaunchError> {
    if text.is_empty() || text.contains('\0') {
        return Err(LaunchError::InvalidInput);
    }
    // Queued instructions advance the execution scope independently of
    // the clarification counter. Only the initial ordered amendments count.
    let prefix = format!("galaris://work/{work}/amendment/amend:");
    super::super::super::native_create::inherited(scope)?;
    let amendments = scope["requirements"]
        .as_array()
        .ok_or(LaunchError::Conflict)?
        .iter()
        .skip(1)
        .take_while(|r| {
            r["source_reference"]
                .as_str()
                .is_some_and(|s| s.starts_with(&prefix))
        })
        .count();
    let amendments = i32::try_from(amendments).map_err(|_| LaunchError::Conflict)?;
    let current = round.checked_add(amendments).ok_or(LaunchError::Conflict)?;
    if scope["revision"] != current
        || scope["schema_version"] != "galaris.execution-scope/v1"
        || round < 1
    {
        return Err(LaunchError::Conflict);
    }
    let revision = current.checked_add(1).ok_or(LaunchError::Conflict)?;
    let requirements = scope["requirements"]
        .as_array_mut()
        .ok_or(LaunchError::Conflict)?;
    if requirements.len() != current as usize {
        return Err(LaunchError::Conflict);
    }
    requirements.push(
        json!({"key":format!("amendment-{revision}"),"instruction":text,
        "source_reference":format!("galaris://work/{work}/clarification/{round}")}),
    );
    scope["revision"] = json!(revision);
    Ok(())
}

/// Only the current unanswered round can be delivered. A null role is valid
/// for an unscoped session, whereas a missing result denies delivery.
pub(crate) async fn clarification_reminder_role(
    tx: &mut Tx<'_>,
    id: Uuid,
    user: i32,
) -> Result<Option<Option<i32>>, sqlx::Error> {
    let row: Option<(Uuid, Uuid, Value)> = sqlx::query_as(
        r#"SELECT w.id,a.id,a.data->'native_chat_work_role_id'
           FROM public.messenger_interactions i
           JOIN public.work w ON w.id=CASE WHEN pg_input_is_valid(i.metadata->>'work_id','uuid')
             THEN (i.metadata->>'work_id')::uuid END
           JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
           JOIN public.messenger_messages m ON m.id=w.messenger_message_id
           WHERE i.id=$1 AND w.requester_user_id=$2 AND w.agent_id=i.agent_id
             AND m.messenger_room_id::text=i.room_id AND m.connection_id=i.connection_id
             AND w.status='PLAN' AND w.paused AND w.lease_token IS NULL
             AND NOT w.cancel_requested AND w.deleted_at IS NULL AND w.plan IS NULL AND w.execution_result IS NULL
             AND w.data->'native_clarification'=to_jsonb(i.id) AND w.data->'pause_reasons'='["clarify"]'::jsonb
             AND jsonb_typeof(w.data->'clarification_questions')='array'
             AND w.data->'clarification_questions'<>'[]'::jsonb
             AND a.status='SUCCESS' AND a.finished_at IS NOT NULL AND a.data ? 'native_chat_work_role_id'
             AND (a.phase='CREATE' OR (a.phase='PLAN' AND a.data->'native_planner_question'=to_jsonb(i.id)))
             AND i.metadata->'native_dispatch_attempt'=to_jsonb(a.id)
             AND i.metadata->'clarification_round'=to_jsonb(CASE WHEN a.phase='PLAN' THEN 0 ELSE a.attempt_number-1 END)
           FOR SHARE OF w,a,m"#,
    )
    .bind(id)
    .bind(user)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((work, attempt, role)) = row
        && valid_chat_work_source_in(tx, work, attempt).await?
    {
        return Ok(serde_json::from_value(role).ok());
    }
    Ok(None)
}
