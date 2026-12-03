//! Task-owned hold for an exact, deferred private inventory creation.

use super::*;
use galaris_database::Connection;

struct Question {
    request: Option<String>,
    context: Value,
}

async fn question(
    tx: &mut Tx<'_>,
    flight: &Flight,
    account: InventoryAccount,
) -> Result<Question, Error> {
    let row = query(
        "SELECT a.data->>'native_inventory_authorization' AS request,
            jsonb_build_object('task_id',d.id::text,'objective',d.objective,'effort',d.effort) AS context
         FROM public.tasks d JOIN public.task_attempts a ON a.task_id=d.id AND a.lease_token=d.lease_token
         WHERE d.id=$1::text::uuid AND a.id=$2::text::uuid AND d.lease_token=$3::text::uuid
           AND d.lease_owner=$4 AND a.worker_id=$4 AND a.status='CLAIMED' AND a.phase='EXEC'
           AND a.finished_at IS NULL AND a.data->'agent_run'=d.data->'_agent_run_identity'
           AND a.data #>> '{agent_run,request_run_id}'=$5 AND a.data #>> '{agent_run,standalone_plan_root}'=$6
           AND a.data #> '{agent_run,standalone_plan_discovery}'='true'::jsonb
           AND a.data #> '{agent_run,standalone_plan_inventory_ask}'='true'::jsonb
           AND a.data #> '{agent_run,standalone_plan_inventory_account}'=jsonb_build_array($7::integer,$8::integer)
           AND NOT d.paused AND NOT d.cancel_requested AND d.deleted_at IS NULL AND d.status='EXEC'
           AND d.lease_expires_at>clock_timestamp()",
    )
    .bind(&flight.task)
    .bind(&flight.attempt)
    .bind(&flight.lease)
    .bind(WORKER)
    .bind(&flight.run)
    .bind(&flight.root)
    .bind(account.service)
    .bind(account.connection)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| protocol("native inventory approval lost its exact discovery claim"))?;
    Ok(Question {
        request: row.try_get("request")?,
        context: row.try_get("context")?,
    })
}

pub(super) async fn admit<W: Wire>(
    tx: &mut Tx<'_>,
    encryption: &ParameterEncryption,
    flight: &Flight,
    account: InventoryAccount,
    name: &str,
    content: &str,
) -> Result<InventoryAdmission<W::InventoryClaim>, Error> {
    let Question { request, context } = question(tx, flight, account).await?;
    let decision = W::inventory_authorization(
        tx,
        encryption,
        InventoryRequest {
            account,
            agent: flight.agent,
            task: &flight.task,
            operation: &flight.run,
            name,
            content,
            context_snapshot: &context,
            expected_request: request.as_deref(),
        },
    )
    .await?;
    if let InventoryAdmission::Pending(id) = &decision {
        if let Some(expected) = &request {
            if expected != id {
                return Err(protocol("native inventory changed its approval identity"));
            }
            // Observation can race a policy writer. The caller rolls back the
            // attempted reacquisition, keeping the already recorded hold.
            return Ok(InventoryAdmission::Busy);
        }
        hold(tx, flight, id).await?;
    } else if request.is_none()
        && matches!(
            &decision,
            InventoryAdmission::Permit(_) | InventoryAdmission::Completed(_)
        )
    {
        return Err(protocol("native inventory permit has no durable Task hold"));
    }
    Ok(decision)
}

async fn hold(tx: &mut Tx<'_>, flight: &Flight, request: &str) -> Result<(), Error> {
    let attempt = query("UPDATE public.task_attempts SET data=data || jsonb_build_object('native_inventory_authorization',$2::text)
         WHERE id=$1::text::uuid AND status='CLAIMED' AND phase='EXEC' AND finished_at IS NULL
           AND NOT (coalesce(data,'{}'::jsonb) ? 'native_inventory_authorization')")
        .bind(&flight.attempt).bind(request).execute(&mut **tx).await?;
    let lifecycle_timing =
        query_scalar("SELECT lifecycle_timing FROM public.tasks WHERE id=$1::text::uuid")
            .bind(&flight.task)
            .fetch_one(&mut **tx)
            .await?;
    let timing = crate::timing::transition(
        lifecycle_timing,
        "EXEC",
        false,
        true,
        false,
        None,
        scheduler_outcome::clock(tx).await?,
    );
    let task = query("UPDATE public.tasks SET paused=true,lease_expires_at=clock_timestamp(),
            data=data || jsonb_build_object('pause_reasons','[\"approval\"]'::jsonb),
            lifecycle_timing=$3::text::jsonb,revision=revision+1,updated_at=clock_timestamp()
         WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND lease_expires_at>clock_timestamp()
           AND NOT paused AND NOT cancel_requested AND status='EXEC'
           AND coalesce(nullif(data->'pause_reasons','null'::jsonb),'[]'::jsonb)='[]'::jsonb")
        .bind(&flight.task).bind(&flight.lease).bind(timing.map(|t| t.to_string()))
        .execute(&mut **tx).await?;
    if attempt.rows_affected() != 1 || task.rows_affected() != 1 {
        return Err(protocol(
            "native inventory could not bind its approval hold",
        ));
    }
    crate::task_events::notify_update(tx, &flight.task).await
}

pub(super) async fn resume<W: Wire>(
    tx: &mut Tx<'_>,
    encryption: &ParameterEncryption,
    root: &PgRow,
    holder: &PgRow,
    member: &PgRow,
    trace: &Value,
) -> Result<Action, Error> {
    let task: &str = member.try_get("id")?;
    let group: &str = holder.try_get("id")?;
    let agent: i32 = root.try_get("agent_id")?;
    let data: Value = member.try_get("data")?;
    let attempt_trace = &data["_agent_run_identity"];
    let Some(lease) = member.try_get::<Option<&str>, _>("lease")? else {
        return Ok(Action::Idle);
    };
    if data["pause_reasons"] != json!(["approval"])
        || !member.try_get::<bool, _>("expired")?
        || member.try_get::<Option<&str>, _>("lease_owner")? != Some(WORKER)
        || !belongs(attempt_trace, root)?
        || attempt_trace["standalone_plan_stage"] != Kind::Leaf.stage()
        || attempt_trace["standalone_plan_group"] != group
        || attempt_trace["standalone_plan_discovery"] != true
        || inventory_account(attempt_trace) != inventory_account(trace)
    {
        return Ok(Action::Idle);
    }
    let marker: Option<String> = query_scalar(
        "SELECT a.data->>'native_inventory_authorization'
         FROM public.task_attempts a WHERE a.task_id=$1::text::uuid AND a.lease_token=$2::text::uuid
           AND a.worker_id=$3 AND a.phase='EXEC' AND a.status='CLAIMED' AND a.finished_at IS NULL
           AND a.data->'agent_run'=$4::text::jsonb AND a.data ? 'native_inventory_authorization'",
    )
    .bind(task)
    .bind(lease)
    .bind(WORKER)
    .bind(attempt_trace.to_string())
    .fetch_optional(&mut **tx)
    .await?;
    let Some(request) = marker.filter(|id| crate::recent_read::uuid(id).as_deref() == Some(id))
    else {
        return Ok(Action::Idle);
    };
    if matches!(
        W::inventory_review(tx, &request, agent, task).await?,
        InventoryObservation::Pending
    ) || !scheduler_storage::lock_standalone_agent(tx, agent, task).await?
    {
        return Ok(Action::Idle);
    }
    // The observation is advisory. If claiming the actual owner permit is
    // busy, roll back the temporary lease and retain the same hold and marker.
    let mut resume = (&mut **tx).begin().await?;
    let changed = query("UPDATE public.tasks SET paused=false,data=data-'pause_reasons'
        WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND lease_owner=$3
          AND lease_expires_at<=clock_timestamp() AND status='EXEC' AND paused AND NOT cancel_requested
          AND data->'pause_reasons'='[\"approval\"]'::jsonb AND deleted_at IS NULL")
        .bind(task).bind(lease).bind(WORKER).execute(&mut *resume).await?;
    if changed.rows_affected() != 1 {
        resume.rollback().await?;
        return Ok(Action::Idle);
    }
    let Some(flight) = current_flight(&mut resume, root, member, Kind::Leaf, None).await? else {
        resume.rollback().await?;
        return Ok(Action::Idle);
    };
    let State::Complete { text, cost, usage } = W::receipt(&mut resume, &flight).await? else {
        resume.rollback().await?;
        return Ok(Action::Idle);
    };
    let timing = crate::timing::transition(
        member.try_get("lifecycle_timing")?,
        "EXEC",
        true,
        false,
        false,
        None,
        scheduler_outcome::clock(&mut resume).await?,
    );
    query("UPDATE public.tasks SET lifecycle_timing=$2::text::jsonb WHERE id=$1::text::uuid")
        .bind(task)
        .bind(timing.map(|t| t.to_string()))
        .execute(&mut *resume)
        .await?;
    let step = commit_discovery::<W>(
        &mut resume,
        encryption,
        root,
        holder,
        &flight,
        trace,
        &text,
        cost,
        usage,
    )
    .await?;
    match step {
        Action::Progress => {
            resume.commit().await?;
            Ok(Action::Progress)
        }
        Action::Idle => {
            resume.rollback().await?;
            Ok(Action::Idle)
        }
        _ => Err(protocol(
            "approval recovery cannot submit or close a model call",
        )),
    }
}

/// Reuse ordinary PLAN failure settlement, including each parent's cost and
/// failing-child evidence. The permit and all three Tasks settle together.
pub(super) async fn close(
    tx: &mut Tx<'_>,
    root: &PgRow,
    holder: &PgRow,
    flight: &Flight,
    cost: f64,
) -> Result<Action, Error> {
    let group: &str = holder.try_get("id")?;
    let root_id = &flight.root;
    fail(
        tx,
        root,
        &flight.task,
        &flight.lease,
        flight.kind,
        "The one-time inventory creation authorization did not permit a file.",
        cost,
    )
    .await?;
    let members = children(tx, group, 1).await?;
    if members.len() != 1
        || members[0].try_get::<&str, _>("id")? != flight.task
        || !matches!(
            abort_node(
                tx,
                root,
                holder,
                &members,
                0,
                Placement::Collection {
                    root: root_id,
                    discovery: &flight.task
                }
            )
            .await?,
            Action::Progress
        )
    {
        return Err(protocol(
            "native inventory could not settle its denied collection",
        ));
    }
    let groups = children(tx, root_id, 1).await?;
    if groups.len() != 1
        || groups[0].try_get::<&str, _>("id")? != group
        || !matches!(
            abort_node(tx, root, root, &groups, 0, Placement::Flat).await?,
            Action::Progress
        )
    {
        return Err(protocol(
            "native inventory could not settle its denied PLAN",
        ));
    }
    Ok(Action::Progress)
}
