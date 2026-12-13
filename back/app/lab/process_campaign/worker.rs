//! Each transition and the corresponding Process
//! admission share a transaction. The row lock disappears on interruption.
use super::*;
use crate::app::process;
use sqlx::{Acquire, PgPool};
use tokio_util::sync::CancellationToken;

pub(in crate::app::lab) async fn serve(pool: &PgPool, shutdown: CancellationToken) {
    let mut timer = tokio::time::interval(std::time::Duration::from_secs(1));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>return,
            _=timer.tick()=>{}
        }
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>return,
            result=tick(pool)=>if result.is_err(){tracing::warn!("Lab campaign scan awaits retry");}
        }
    }
}

async fn tick(pool: &PgPool) -> Result<(), sqlx::Error> {
    let ids=sqlx::query_scalar::<_,Uuid>("SELECT id FROM lab_process_campaigns
        WHERE owner_user_id IS NOT NULL AND deleted_at IS NULL AND status IN ('running','cancelling')
        AND (lease_until IS NULL OR lease_until<now())
        ORDER BY coalesce(updated_at,created_at),id LIMIT 50").fetch_all(pool).await?;
    for id in ids {
        if step(pool, id).await.is_err() {
            tracing::warn!("Lab campaign case awaits retry");
        }
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Campaign {
    id: Uuid,
    owner_user_id: i32,
    role_id: Option<i32>,
    owner_agent_id: i32,
    process_code: String,
    simulation: bool,
    delegated: bool,
    status: String,
}

pub(crate) async fn step(pool: &PgPool, id: Uuid) -> Result<(), ApiError> {
    let mut tx = pool.begin().await?;
    let Some(campaign) = sqlx::query_as::<_, Campaign>(
        "SELECT id,owner_user_id,owner_agent_id,process_code,status,
          coalesce(execution_profile->>'delegated'='true',false) AS delegated,
          (execution_profile->>'http_role_id')::integer AS role_id,
          coalesce(execution_profile->>'mode'='simulation',false) AS simulation
         FROM lab_process_campaigns WHERE id=$1 AND deleted_at IS NULL AND owner_user_id IS NOT NULL
           AND status IN ('running','cancelling') AND (lease_until IS NULL OR lease_until<now())
         FOR UPDATE SKIP LOCKED",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(());
    };
    let mut savepoint = tx.begin().await?;
    match Box::pin(advance(&mut savepoint, &campaign)).await {
        Ok(()) => {
            savepoint.commit().await?;
            sqlx::query("UPDATE lab_process_campaigns SET
                status=CASE WHEN EXISTS (SELECT FROM lab_process_cases WHERE campaign_id=$1
                   AND deleted_at IS NULL AND status IN ('queued','running')) THEN status
                   WHEN status='cancelling' THEN 'cancelled' ELSE 'completed' END,
                lease_token=NULL,lease_until=NULL,updated_at=clock_timestamp(),updated_by=$2 WHERE id=$1")
                .bind(id).bind(campaign.owner_user_id).execute(&mut *tx).await?;
        }
        Err(error)
            if error.status().is_client_error()
                && error.status() != StatusCode::TOO_MANY_REQUESTS =>
        {
            savepoint.rollback().await?;
            // Losing access after admission must never imply that the Process stopped.
            sqlx::query(
                "UPDATE lab_process_cases SET
               status=CASE WHEN run_id IS NULL THEN 'error' ELSE status END,
               evidence=$2,updated_at=now(),updated_by=$3 WHERE campaign_id=$1
               AND deleted_at IS NULL AND status IN ('queued','running')",
            )
            .bind(id)
            .bind(json!({"error":error.status().canonical_reason().unwrap_or("Case rejected")}))
            .bind(campaign.owner_user_id)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE lab_process_campaigns SET status='failed',
              lease_token=NULL,lease_until=NULL,updated_at=now(),updated_by=$2 WHERE id=$1",
            )
            .bind(id)
            .bind(campaign.owner_user_id)
            .execute(&mut *tx)
            .await?;
        }
        Err(error) => return Err(error),
    }
    tx.commit().await?;
    Ok(())
}

pub(super) async fn operator(
    tx: &mut Transaction<'_, Postgres>,
    owner: i32,
    role_id: Option<i32>,
) -> Result<Actor, ApiError> {
    Ok(Actor {
        user: crate::core::user::profile(&mut **tx, owner).await?,
        role_id,
        web_session: false,
        session_family: None,
        auth_version: 0,
        api_token_label: None,
        api_token_hash: None,
    })
}

async fn advance(tx: &mut Transaction<'_, Postgres>, campaign: &Campaign) -> Result<(), ApiError> {
    let owner = campaign.owner_user_id;
    for grants in [
        &["PROCESS_EVALUATION_EDIT"][..],
        &["PROCESS_LAUNCH", "PROCESS_ADMIN"][..],
    ] {
        if !authorize::lock_any(tx, owner, campaign.role_id, grants).await? {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Campaign access denied",
            ));
        }
    }
    let actor = operator(tx, owner, campaign.role_id).await?;
    let agent = campaign.owner_agent_id;
    start::managed(tx, &actor, agent).await?;
    if campaign.status == "cancelling" {
        return Box::pin(cancel_local(
            tx,
            &actor,
            campaign.id,
            agent,
            "cancelling",
            false,
        ))
        .await;
    }
    let row: Option<(Uuid, Option<Uuid>, Value)> = sqlx::query_as(
        "SELECT id,run_id,to_jsonb(c) FROM lab_process_cases c WHERE campaign_id=$1
         AND deleted_at IS NULL AND status IN ('queued','running')
         ORDER BY updated_at NULLS FIRST,position LIMIT 1 FOR UPDATE",
    )
    .bind(campaign.id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((id, run, case)) = row else {
        return Ok(());
    };
    let code = &campaign.process_code;
    if campaign.delegated && run.is_none() {
        start::delegated::target(tx, agent, code).await?;
    }
    let (state, run, evidence) = if let Some(run) = run {
        let mut receipt = Box::pin(process::lab_run_evidence(tx, &actor, agent, run)).await?;
        if matches!(
            receipt["status"].as_str(),
            Some("success" | "error" | "cancelled")
        ) {
            receipt["exact_check"] = if case["expected"].is_null() {
                Value::Null
            } else {
                json!(receipt["output"] == case["expected"])
            };
            (
                receipt["status"].as_str().unwrap().to_owned(),
                Some(run),
                receipt,
            )
        } else {
            ("running".to_owned(), Some(run), case["evidence"].clone())
        }
    } else if campaign.simulation {
        let receipt = Box::pin(process::simulate_lab_case(
            tx, &actor, code, &case, campaign.delegated.then_some(agent),
        )).await?;
        let Some(status @ ("success" | "error")) = receipt["status"].as_str() else {
            return Err(ApiError::internal());
        };
        (status.to_owned(), None, receipt)
    } else {
        let run = Box::pin(process::launch_lab_case(tx, &actor, agent, code, &case)).await?;
        ("running".to_owned(), Some(run), json!({}))
    };
    sqlx::query(
        "UPDATE lab_process_cases SET status=$2,run_id=$3,evidence=$4,
         updated_at=clock_timestamp(),updated_by=$5 WHERE id=$1",
    )
    .bind(id)
    .bind(state)
    .bind(run)
    .bind(evidence)
    .bind(owner)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
