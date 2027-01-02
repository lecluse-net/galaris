//! One physical compact send under the normal inference lease and accounting.
use crate::app::inference::rig::{ModelDriver, Compact};

use super::*;
use crate::app::inference::chat_proxy::{COMPACT_PURPOSE, gateway_status};
use crate::app::inference::context_warning::{ContextWarning, content};
use serde_json::json;

pub(super) async fn execute(
    store: &InferenceStore,
    pool: &PgPool,
    encryption: Option<&Encryption>,
    claim: &Claim,
    request: &InferenceRequest,
    shutdown: &CancellationToken,
) -> Result<(), StoreError> {
    let api = &claim.request["api_request"];
    if request.purpose != COMPACT_PURPOSE
        || api["stream"] != false
        || api["request_limit"] != 1
        || claim.authority.profile_fallback.is_some()
    {
        return end_without_call(
            store,
            pool,
            encryption,
            claim,
            request,
            InferenceError::InvalidRequest("Invalid Compact authority"),
            false,
        )
        .await;
    }
    let model = match select_model(pool, encryption, claim, request, request.llm_id, None).await {
        Ok(model) if model.driver.supports_external_compact() => model,
        Ok(_) => {
            return end_without_call(
                store,
                pool,
                encryption,
                claim,
                request,
                InferenceError::ModelNotFound,
                false,
            )
            .await;
        }
        Err(error) => {
            return end_without_call(store, pool, encryption, claim, request, error, false).await;
        }
    };
    let timeout = call_timeout_minutes(pool).await?;
    let Some(Admission::Call(call_id, _scope)) = wait_for_call(
        store, pool, encryption, claim, request, &model, None, None, shutdown,
    )
    .await?
    else {
        return Ok(());
    };
    let warning = ContextWarning::check(model.driver.context_window(), || {
        content(&api["compact_body"]["instructions"]) + content(&api["compact_body"]["input"])
    });
    store.warn_context(call_id, request.llm_id, warning).await;
    let start = Instant::now();
    let mut result = AIResult::new(request);
    let deadline = tokio::time::sleep(Duration::from_secs_f64(call_deadline(claim, timeout)));
    let call = model
        .driver
        .compact_call(request.run_id, call_id, &api["compact_body"]);
    tokio::pin!(call, deadline);
    let mut clock = tokio::time::interval(WORKER_INTERVAL);
    clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut interrupted = false;
    let mut awaiting_grant = claim.authority.work_gateway.is_some();
    let outcome = loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => {
                interrupted = true;
                break Err((InferenceError::Cancelled, None));
            }
            _ = &mut deadline => break Err((InferenceError::Deadline, None)),
            _ = clock.tick() => {
                let control = store.heartbeat(&claim.lease).await?;
                if control != ExecutionControl::Running {
                    break Err((control_failure(control), None));
                }
                if let Err(error) = check_origin(pool, encryption, claim, request).await {
                    break Err((error, None));
                }
                awaiting_grant = false;
            }
            outcome = &mut call, if !awaiting_grant => break outcome,
        }
    };
    result.execution_time = start.elapsed().as_secs_f64();
    result
        .metadata
        .insert("llm_call_ids".into(), json!([call_id]));
    match outcome {
        Ok((document, usage)) => {
            result.usage = usage;
            result
                .metadata
                .insert(NATIVE_RESPONSES_DOCUMENT.into(), document);
        }
        Err((error, status)) => {
            result.fail(error);
            result.metadata.insert(
                "gateway_status".into(),
                json!(status.unwrap_or_else(|| gateway_status(error).as_u16())),
            );
        }
    }
    let accounting = account_physical(&mut result, model.pricing);
    if let Some(gateway) = &claim.authority.work_gateway {
        let mut tx = pool.begin().await?;
        authorize_gateway_result(&mut tx, gateway, encryption, &mut result).await?;
        store
            .settle_call_in(
                &mut tx,
                &claim.lease,
                call_id,
                &result,
                accounting,
                interrupted,
            )
            .await?;
        tx.commit().await?;
        return Ok(());
    }
    store
        .settle_call(&claim.lease, call_id, &result, accounting, interrupted)
        .await?;
    Ok(())
}
