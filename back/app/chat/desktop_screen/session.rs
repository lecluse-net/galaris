//! Desktop registrations, leases and one-shot request ownership.
//! No database connection is retained across the long-poll wait.

use super::*;

pub(super) enum Open {
    Poll,
    Observation,
    Control(String),
}

pub(super) async fn register(
    tx: &mut Tx<'_>,
    actor: &Actor,
    id: Uuid,
    mode: Open,
) -> Result<(), ApiError> {
    let (binding, extend) = match mode {
        Open::Poll => (None, true),
        Open::Observation => (None, false),
        Open::Control(binding) => (Some(binding), false),
    };
    // Only the original HTTP polling session can extend an existing tab.
    // Relay registration cannot reuse a tab or elevate a screenshot session.
    let inserted = sqlx::query(
        "INSERT INTO chat_desktop_screen_sessions AS s(id,user_id,web_family,expires_at,control_binding)
         VALUES($1,$2,$3,clock_timestamp()+interval '18 seconds',$4)
         ON CONFLICT(id) DO UPDATE SET expires_at=excluded.expires_at
         WHERE $5 AND s.user_id=$2 AND s.web_family=$3 AND s.control_binding IS NULL",
    )
    .bind(id)
    .bind(actor.user.id)
    .bind(&actor.session_family)
    .bind(binding)
    .bind(extend)
    .execute(&mut **tx)
    .await?;
    if inserted.rows_affected() != 1 {
        return Err(denied());
    }
    Ok(())
}

pub(super) async fn renew(
    tx: &mut Tx<'_>,
    actor: &Actor,
    tabs: &[Uuid],
    control: bool,
) -> Result<(), ApiError> {
    check_grant(tx, actor).await?;
    let renewed = sqlx::query(
        "UPDATE chat_desktop_screen_sessions
         SET expires_at=clock_timestamp()+interval '18 seconds'
         WHERE id=ANY($1) AND user_id=$2 AND web_family=$3
           AND (control_binding IS NOT NULL)=$4 AND expires_at>clock_timestamp()",
    )
    .bind(tabs)
    .bind(actor.user.id)
    .bind(&actor.session_family)
    .bind(control)
    .execute(&mut **tx)
    .await?;
    if renewed.rows_affected() != tabs.len() as u64 {
        return Err(denied());
    }
    Ok(())
}

pub(super) enum Owner<'a> {
    Poll(&'a Actor),
    Control(&'a Actor),
    // Only IDs registered on this socket, even during disconnect cleanup.
    Observation,
}

pub(super) async fn release(
    pool: &PgPool,
    tabs: &[Uuid],
    owner: Owner<'_>,
) -> Result<(), ApiError> {
    let (actor, control) = match owner {
        Owner::Poll(actor) => (Some(actor), None),
        Owner::Control(actor) => (Some(actor), Some(true)),
        Owner::Observation => (None, Some(false)),
    };
    let mut tx = pool.begin().await?;
    let pending = sqlx::query_scalar::<_, bool>(
        "DELETE FROM chat_desktop_screen_sessions s WHERE s.id=ANY($1)
           AND ($2::integer IS NULL OR (s.user_id=$2 AND s.web_family=$3))
           AND ($4::boolean IS NULL OR (s.control_binding IS NOT NULL)=$4)
         RETURNING EXISTS(SELECT FROM chat_desktop_screen_requests r WHERE r.session_id=s.id)",
    )
    .bind(tabs)
    .bind(actor.map(|actor| actor.user.id))
    .bind(actor.and_then(|actor| actor.session_family.as_deref()))
    .bind(control)
    .fetch_all(&mut *tx)
    .await?;
    if pending.contains(&true) {
        wake(&mut tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(super) async fn wait(
    state: &AppState,
    actor: &Actor,
    id: Uuid,
    active: Option<Uuid>,
) -> Result<Option<Request>, ApiError> {
    let deadline = Instant::now() + Duration::from_secs(8);
    // Subscribe before claiming. A request committed during the scan must
    // wake this poll too. The signal never contains a tab or a screenshot.
    let delay = if active.is_some() { 500 } else { 250 };
    let mut clock = crate::app::signals::DESKTOP_SCREEN.clock(Duration::from_millis(delay));
    loop {
        tokio::select! {
            biased;
            _ = state.shutdown.cancelled() => break,
            _ = sleep_until(deadline) => break,
            _ = clock.tick() => {}
        }
        if let Some(active) = active {
            let remaining: i64 = sqlx::query_scalar(
                "SELECT ceil(1000*extract(epoch FROM expires_at-clock_timestamp()))::bigint
                 FROM chat_desktop_screen_requests
                 WHERE session_id=$1 AND id=$2 AND outcome IS NULL AND expires_at>clock_timestamp()",
            )
            .bind(id)
            .bind(active)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| ApiError::new(StatusCode::GONE, "Gone"))?;
            clock.after(Duration::from_millis(remaining.clamp(1, 2000) as u64));
        } else if let Some(request) = claim(&state.pool, actor, &[id]).await? {
            return Ok(Some(request));
        } else {
            // Retry skipped locks even if no subsequent insert arrives.
            clock.after(Duration::from_secs(4));
        }
    }
    Ok(None)
}

pub(super) async fn claim(
    pool: &PgPool,
    actor: &Actor,
    tabs: &[Uuid],
) -> Result<Option<Request>, ApiError> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query_as::<_, Request>(
        "UPDATE chat_desktop_screen_requests
        SET claimed_at=clock_timestamp() WHERE id=(
          SELECT id FROM chat_desktop_screen_requests WHERE session_id=ANY($1)
           AND claimed_at IS NULL AND outcome IS NULL AND expires_at>clock_timestamp()
          ORDER BY expires_at,id LIMIT 1 FOR UPDATE SKIP LOCKED)
        RETURNING id,expires_at,agent_label AS agent,reason,room_id,session_id",
    )
    .bind(tabs)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(request) = &row {
        check_grant(&mut tx, actor).await?;
        if native_history::membership(&mut tx, request.room_id, actor.user.id)
            .await?
            .is_none()
        {
            return Err(denied());
        }
    }
    tx.commit().await?;
    Ok(row)
}
