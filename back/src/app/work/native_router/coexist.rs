//! Commands for work that still runs under the Python scheduler. Signal it
//! after commit and leave its attempts, leases and checkpoints in its care.
use super::*;
use crate::core::websocket::notify;

pub(super) async fn pause(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    control(state, actor, headers, id, Command::Pause).await
}

pub(super) async fn resume(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    control(state, actor, headers, id, Command::Resume).await
}

pub(super) async fn run(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    control(state, actor, headers, id, Command::Run).await
}

#[derive(Clone, Copy, PartialEq)]
enum Command {
    Pause,
    Resume,
    Run,
}

async fn control(
    state: AppState,
    actor: Actor,
    headers: HeaderMap,
    id: Uuid,
    command: Command,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let global = lock_scope(&mut tx, &actor, &[EDIT], &headers).await?;
    let (agent, status, manual, native): (i32, String, bool, bool) = sqlx::query_as(
        "SELECT w.agent_id,w.status::text,
            EXISTS(SELECT FROM jsonb_array_elements_text(CASE WHEN jsonb_typeof(w.data->'pause_reasons')='array'
              THEN w.data->'pause_reasons' ELSE '[]' END) r WHERE r='user' OR r LIKE 'agent:%'),
            w.lease_owner IS NOT DISTINCT FROM $4
         FROM public.work w JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE w.id=$1 AND w.deleted_at IS NULL AND ($2 OR a.user_id=$3)
         FOR NO KEY UPDATE OF w FOR SHARE OF a",
    )
    .bind(id).bind(global).bind(actor.user.id).bind(native_text::WORKER)
    .fetch_optional(&mut *tx).await?.ok_or_else(|| not_found(&headers))?;
    if native {
        return Err(map_error(LaunchError::Conflict, &headers));
    }
    let changed = if command == Command::Run {
        if matches!(status.as_str(), "SUCCESS" | "ERROR") || manual {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                localized(
                    &headers,
                    [
                        "Resume paused work before running it. Terminal work cannot be started again.",
                        "Reprenez les travaux en pause avant de les lancer. Un travail terminé ne peut pas redémarrer.",
                        "请先恢复暂停的工作，已完成的工作无法再次启动。",
                    ],
                ),
            ));
        }
        // Equivalent to preempting a lease held by another Python process.
        sqlx::query_scalar::<_, Uuid>(
            "UPDATE public.work SET cancel_requested=true,
                status=CASE WHEN status='EXEC' THEN 'DISPATCH'::workstatus ELSE status END,
                revision=revision+1,updated_at=clock_timestamp(),updated_by=$4
             WHERE agent_id=$1 AND id<>$2 AND lease_owner IS DISTINCT FROM $3
               AND lease_token IS NOT NULL AND lease_expires_at>clock_timestamp()
               AND NOT cancel_requested AND deleted_at IS NULL AND status NOT IN ('SUCCESS','ERROR')
             RETURNING id",
        )
        .bind(agent)
        .bind(id)
        .bind(native_text::WORKER)
        .bind(actor.user.id)
        .fetch_all(&mut *tx)
        .await?
    } else {
        Vec::new()
    };
    let tree = if command == Command::Run {
        vec![id]
    } else {
        lock_tree(&mut tx, id, &headers).await?
    };
    let updated = sqlx::query_scalar::<_, Uuid>(include_str!("coexist/control.sql"))
        .bind(&tree)
        .bind(command == Command::Pause)
        .bind(command == Command::Run)
        .bind(actor.user.id)
        .fetch_all(&mut *tx)
        .await?;
    for work in changed.into_iter().chain(updated) {
        notify(&mut tx, "task.update", None, json!({"id":work})).await?;
    }
    if command != Command::Pause {
        notify(&mut tx, "task.wake", None, json!({"id":id})).await?;
    }
    let work = work_projection(&mut tx, actor.user.id, global, id, &headers).await?;
    tx.commit().await?;
    Ok(Json(work))
}

/// Revisit the tree after acquiring its locks. A peer may have committed
/// a child while this transaction was waiting for its parent.
async fn lock_tree(
    tx: &mut Transaction<'_, Postgres>,
    root: Uuid,
    headers: &HeaderMap,
) -> Result<Vec<Uuid>, ApiError> {
    let mut previous = vec![root];
    loop {
        let rows: Vec<(Uuid, bool)> = sqlx::query_as(
            "WITH RECURSIVE tree(id) AS (
                 SELECT $1::uuid UNION
                 SELECT w.id FROM public.work w JOIN tree t ON t.id=w.parent_id WHERE w.deleted_at IS NULL
             )
             SELECT w.id,w.lease_owner IS NOT DISTINCT FROM $2
             FROM public.work w JOIN tree t ON t.id=w.id
             WHERE w.deleted_at IS NULL ORDER BY w.id FOR NO KEY UPDATE OF w",
        )
        .bind(root).bind(native_text::WORKER).fetch_all(&mut **tx).await?;
        if rows.iter().any(|(_, native)| *native) {
            return Err(map_error(LaunchError::Conflict, headers));
        }
        let current: Vec<_> = rows.into_iter().map(|(id, _)| id).collect();
        if current == previous {
            return Ok(current);
        }
        previous = current;
    }
}

pub(super) async fn lock_status(
    tx: &mut Transaction<'_, Postgres>,
    scope: Scope,
    id: Uuid,
    headers: &HeaderMap,
) -> Result<(bool, i32, bool), ApiError> {
    sqlx::query_as(
        "SELECT w.status NOT IN ('SUCCESS','ERROR'),w.revision,
                w.lease_owner IS NOT DISTINCT FROM $4
         FROM public.work w JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE w.id=$1 AND w.deleted_at IS NULL AND ($2 OR a.user_id=$3)
         FOR NO KEY UPDATE OF w FOR SHARE OF a",
    )
    .bind(id)
    .bind(scope.global)
    .bind(scope.user)
    .bind(native_text::WORKER)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| not_found(headers))
}

pub(super) async fn cancel(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(command): Json<WorkCommand>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let global = lock_scope(&mut tx, &actor, &[EDIT], &headers).await?;
    if command.expected_revision < 1 {
        return Err(invalid_query(&headers));
    }
    let scope = Scope {
        user: actor.user.id,
        global,
    };
    let (active, revision, native) = lock_status(&mut tx, scope, id, &headers).await?;
    if !active || revision != command.expected_revision {
        return Err(map_error(LaunchError::Conflict, &headers));
    }
    let message = localized(
        &headers,
        [
            "Work cancelled by the user.",
            "Travail annulé par l’utilisateur.",
            "工作事项已由用户取消。",
        ],
    );
    if native {
        native_control::cancel_in(&mut tx, id, scope.user, global, revision, message, false)
            .await
            .map_err(|error| map_error(error, &headers))?;
    } else {
        // A live Python worker sees cancel_requested on its next heartbeat.
        // Leave the lease and attempt in place until the worker acknowledges.
        sqlx::query("UPDATE public.work SET status='ERROR',cancel_requested=lease_token IS NOT NULL,
            paused=false,next_attempt_at=NULL,last_error=$2,feedback=$2,
            data=CASE WHEN jsonb_typeof(data)='object' THEN nullif(data-'pause_reasons','{}'::jsonb) ELSE data END,
            updated_at=clock_timestamp(),updated_by=$3,revision=revision+1 WHERE id=$1")
            .bind(id).bind(message).bind(scope.user).execute(&mut *tx).await?;
    }
    if !native {
        notify(
            &mut tx,
            "task.cancel",
            None,
            json!({"id":id,"revision":revision+1}),
        )
        .await?;
    }
    notify(&mut tx, "task.update", None, json!({"id":id})).await?;
    let snapshot = work_projection(&mut tx, scope.user, global, id, &headers).await?;
    tx.commit().await?;
    Ok(Json(snapshot))
}

pub(super) async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let mut tx = state.pool.begin().await?;
    let global = lock_scope(&mut tx, &actor, &[EDIT], &headers).await?;
    let scope = Scope {
        user: actor.user.id,
        global,
    };
    let reason = localized(
        &headers,
        [
            "Work force-terminated by a user.",
            "Travail terminé de force par un utilisateur.",
            "工作事项已由用户强制终止。",
        ],
    );
    let descendants = native_retention::deletion_tree(&mut tx, scope, id)
        .await
        .map_err(|error| map_error(error, &headers))?;
    let mut goals = Vec::new();
    for work in descendants.into_iter().rev() {
        let (active, _, _) = lock_status(&mut tx, scope, work, &headers).await?;
        native_control::force_terminate(&mut tx, scope, work, reason)
            .await
            .map_err(|error| map_error(error, &headers))?;
        let (revision, goal, deleted): (i32,Option<Uuid>,chrono::DateTime<chrono::Utc>) =
            sqlx::query_as("UPDATE public.work SET deleted_at=clock_timestamp(),deleted_by=$2,
                data=CASE WHEN jsonb_typeof(data)='object' THEN data-'retention_reasons' ELSE data END,
                updated_at=clock_timestamp(),updated_by=$2,revision=revision+1
                WHERE id=$1 RETURNING revision,goal_id,deleted_at")
            .bind(work).bind(scope.user).fetch_one(&mut *tx).await?;
        if goal.is_some() {
            goals.push((work, revision, deleted));
        }
        if active {
            notify(
                &mut tx,
                "task.terminal",
                None,
                json!({"id":work,"revision":revision}),
            )
            .await?;
        }
        notify(&mut tx, "task.delete", None, json!({"id":work})).await?;
    }
    tx.commit().await?;
    for (work, revision, deleted) in goals {
        if !matches!(
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                crate::app::goal::close_cycle_after_forced_work(
                    &state.pool,
                    work,
                    revision,
                    deleted
                )
            )
            .await,
            Ok(Ok(_))
        ) {
            tracing::warn!(%work, "Work deletion committed, Goal closure failed");
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

mod retry;
pub(super) use retry::retry;
