//! Standalone handoff for a shared-queue submission that Python claimed
//! before shutdown. Reauthorize and reserve atomically, never replay a run.
use super::*;
use crate::app::orchestration::work::{legacy_recovery, native_create};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
#[path = "../tests/work/legacy_dispatch/mod.rs"]
pub(in crate::app::orchestration::work) mod tests;

const READY: &str = "w.status IN ('CREATE','DISPATCH') AND w.attempt_count BETWEEN 1 AND 2
    AND w.lease_owner IS NULL AND w.lease_token IS NULL AND w.lease_expires_at IS NULL
    AND NOT w.paused AND NOT w.cancel_requested AND w.deleted_at IS NULL
    AND w.data#>'{native_initial,coexist}' IS NOT NULL
    AND (w.next_attempt_at IS NULL OR w.next_attempt_at<=clock_timestamp())";

pub(crate) async fn serve(
    pool: PgPool,
    encryption: Option<Arc<Encryption>>,
    shutdown: CancellationToken,
) {
    let Some(key) = encryption else {
        shutdown.cancelled().await;
        return;
    };
    let mut clock = crate::app::signals::SUBMISSION.clock(Duration::from_secs(2));
    let mut cursor = None;
    loop {
        tokio::select! {biased;
            _=shutdown.cancelled()=>return,
            _=async {
                clock.tick().await;
                let batch=sqlx::query_scalar::<_,Uuid>(sqlx::AssertSqlSafe(format!(
                    "SELECT w.id FROM public.work w WHERE {READY}
                     ORDER BY (w.id<=$1::uuid),w.id LIMIT 10"
                ))).bind(cursor).fetch_all(&pool).await;
                if let Ok(ids)=batch{
                    if !ids.is_empty(){clock.retry();}
                    cursor=ids.last().copied();
                    for id in ids {
                        let outcome=async {
                            let mut tx=pool.begin().await?;
                            if Box::pin(reserve(&pool,&mut tx,id,&key)).await? {tx.commit().await?;}
                            Ok::<_,LaunchError>(())
                        }.await;
                        if let Err(LaunchError::Storage(_)|LaunchError::Inference(_))=outcome {
                            tracing::warn!(%id,"Historical Work reservation deferred");
                        }
                    }
                } else {clock.retry();tracing::warn!("Could not read historical Work submissions");}
                clock.deadline(sqlx::query_scalar("SELECT min(next_attempt_at) FROM public.work
                    WHERE status IN ('CREATE','DISPATCH') AND deleted_at IS NULL AND NOT paused
                    AND lease_owner IS NULL AND data#>'{native_initial,coexist}' IS NOT NULL")
                    .fetch_one(&pool).await);
            }=>{}
        }
    }
}

#[derive(FromRow)]
struct Submission {
    requester_user_id: i32,
    objective: String,
    data: Value,
    attempt_count: i32,
    dispatch_result: Option<Value>,
    consecutive_failures: i32,
}

async fn reserve(
    pool: &PgPool,
    tx: &mut Tx<'_>,
    id: Uuid,
    key: &Encryption,
) -> Result<bool, LaunchError> {
    // Full UPDATE locks exclude new FK references while we check the journals.
    let Some(w)=sqlx::query_as::<_,Submission>(sqlx::AssertSqlSafe(format!(
        "SELECT requester_user_id,objective,data,attempt_count,dispatch_result,consecutive_failures
         FROM public.work w WHERE {READY} AND w.id=$1 AND w.created_by=w.requester_user_id
           AND w.updated_by=w.created_by AND w.agent_id IS NOT NULL AND NOT w.ai
           AND w.project_task_id IS NULL AND w.objective IS NOT NULL AND w.objective_media_type='text/html'
           AND w.objective_legacy_source IS NULL AND w.cost=0 AND w.feedback IS NULL
           AND w.execution_result IS NULL AND w.effort='standard'
           AND (w.forced_route IS NULL OR w.forced_route='EXEC')
           AND (w.forced_effort IS NULL OR w.forced_effort='standard')
           AND ((w.status='CREATE' AND w.dispatch_result IS NULL)
             OR (w.status='DISPATCH' AND w.forced_route='EXEC' AND w.forced_effort='standard'
                AND w.dispatch_result @> $2::jsonb
                AND w.dispatch_result->'messages'='[]'::jsonb
                AND w.dispatch_result->'tools_used'='[]'::jsonb
                AND w.dispatch_result->'contact_infos'='[]'::jsonb
                AND w.dispatch_result#>'{{decision,clarification_questions}}'='[]'::jsonb))
         FOR UPDATE OF w SKIP LOCKED"
    ))).bind(id).bind(json!({"decision":{"route":"EXEC","effort":"standard","organization":"direct",
              "clarification_questions":[]},"success":true,"cost":0,"prompt":"",
              "decision_inference":null,"driver_code":"internal"}))
        .fetch_optional(&mut **tx).await? else{return Ok(false)};
    let user = w.requester_user_id;
    let Some(role) = initial::coexist::role(id, user, &w.data["native_initial"], Some(key)) else {
        return Ok(false);
    };
    let mut expected = json!({"execution_scope":native_create::draft_scope(id,&w.objective,1),
        "_original_demand":w.objective,"language":w.data["language"],"native_initial":w.data["native_initial"]});
    if w.dispatch_result.is_some() && w.data["organization"] == "direct" {
        expected["organization"] = json!("direct");
    }
    let language = match w.data["language"].as_str() {
        Some("en") => Language::En,
        Some("fr") => Language::Fr,
        Some("zh") => Language::Zh,
        _ => return Ok(false),
    };
    if expected != w.data {
        return Ok(false);
    }
    let attempts =
        sqlx::query_as::<_, (Uuid, bool, bool)>(include_str!("legacy_dispatch/attempts.sql"))
            .bind(id)
            .fetch_all(&mut **tx)
            .await?;
    if attempts.len() != w.attempt_count as usize
        || !matches!(
            (
                w.dispatch_result.is_some(),
                w.consecutive_failures,
                attempts.as_slice()
            ),
            (false, 1, [(_, false, true)])
                | (true, 0, [(_, true, false)])
                | (true, 1, [(_, true, false), (_, false, true)])
        )
        || !legacy_recovery::no_effect(tx, id).await?
    {
        return Ok(false);
    }
    let scope = crate::app::orchestration::work::native_read::Scope::lock(tx, user, Some(role), &["WORK_EDIT"])
        .await?
        .ok_or(LaunchError::Forbidden)?;
    let draft = read_draft(tx, id, user, scope.global, None).await?;
    if !draft.text_only || draft.agent_driver != "internal" {
        return Ok(false);
    }
    let objective = plain_objective(&w.objective, "text/html").ok_or(LaunchError::Unsupported)?;
    let policy =
        DriverPolicy::for_driver(Some("internal")).map_err(|_| LaunchError::Unsupported)?;
    let controls = (
        draft.forced_route.as_deref(),
        draft.forced_effort.as_deref(),
    );
    if crate::app::dispatch::human_work_controls(policy, &objective, controls.0, controls.1)
        != controls
    {
        return Ok(false);
    }
    let lang = w.data["language"]
        .as_str()
        .ok_or(LaunchError::Unsupported)?;
    let selection = work_dispatch(
        policy,
        WorkConstraints {
            forced_route: controls.0,
            forced_effort: controls.1,
            current_message: &objective,
            language: lang,
            ..WorkConstraints::default()
        },
    )
    .map_err(|_| LaunchError::Unsupported)?;
    // A previous decision is admissible only when independently reproducible.
    // Never submit a second dispatcher call or rerun contact extraction.
    let selection = match selection {
        DispatchSelection::Deterministic { ref decision, .. }
            if controls == (Some("EXEC"), Some("standard"))
                && decision.choice.route == Route::Exec
                && decision.choice.effort == Effort::Standard
                && decision.organization == Organization::Direct
                && decision.clarification_questions.is_empty() =>
        {
            selection
        }
        DispatchSelection::Infer(_) if w.dispatch_result.is_none() && controls == (None, None) => {
            // Automatic planning with a historical prefix requires a separate
            // plan proof. Only the canonical text-only fallback is eligible.
            if catalog::resolve_dispatch(tx, draft.agent_id, user, Some(key))
                .await?
                .is_some()
            {
                return Ok(false);
            }
            selection
        }
        _ => return Ok(false),
    };
    let target = catalog::resolve_execution(
        tx,
        draft.agent_id,
        user,
        Effort::Standard,
        draft.reasoning_effort_override.as_deref(),
        Some(key),
    )
    .await?;
    check_capacity(
        tx,
        id,
        draft.agent_id,
        draft.owner_id,
        target.parallel_work_items,
    )
    .await?;
    let contacts = if w.dispatch_result.is_none() {
        crate::app::contact::acquisition::capture_work_in(tx, draft.agent_id, id, &objective)
            .await?
    } else {
        Vec::new()
    };
    let proof = json!({"previous":attempts[w.attempt_count as usize-1].0,"dispatch":w.dispatch_result,
        "user":user,"role":role,"agent":draft.agent_id,"scope":w.data["execution_scope"]});
    sqlx::query("UPDATE public.work SET lease_owner=$2,status='CREATE',next_attempt_at=NULL,
        last_error=NULL,dispatch_result=NULL,data=(data-'native_initial'-'organization') ||
        jsonb_build_object('native_dispatch_number',attempt_count+1,'native_legacy_dispatch',$3::jsonb)
        WHERE id=$1").bind(id).bind(WORKER).bind(proof).execute(&mut **tx).await?;
    let store = InferenceStore::new(pool.clone());
    let (run, request) = text_turn(&target, id, draft.agent_id, 0.0, objective, lang);
    if let DispatchSelection::Infer(choices) = selection {
        reserve_dispatch_in(
            &store,
            tx,
            run,
            request,
            DispatchStart {
                profile: target.profile,
                // Preserve the driver of this historical dispatch prefix.
                executor_driver: target.driver,
                contact_infos: contacts,
                choices,
                language,
                requester: user,
                actor_id: user,
                reasoning_override: draft.reasoning_effort_override,
                chat_link: None,
                encryption: Some(key),
            },
        )
        .await?;
    } else {
        let lease = Uuid::new_v4();
        let DispatchSelection::Deterministic { decision, .. } = selection else {
            return Err(LaunchError::Unsupported);
        };
        persist_claim(
            tx,
            &run,
            lease,
            user,
            ExplicitStart {
                effort: Effort::Standard,
                chat_link: None,
                text_only: false,
            },
            &deterministic_dispatch(&decision, "internal", policy, &contacts),
        )
        .await?;
        execution::submit_in(&store, tx, run.inference_id, &request, &run.claim, lease).await?;
    }
    Ok(true)
}
