use super::*;
use crate::{app::signals::DESKTOP_MCP, core::params::crypto::Encryption};
use sqlx::PgConnection;
use tokio::time::{Duration, Instant, sleep_until};

/// Reconcile a missed notice, a locked job or an older Desktop writer even
/// when LISTEN is healthy. Clocks fall back to the original cadence offline.
pub(super) const RECONCILE: Duration = Duration::from_secs(4);

pub(super) async fn changed(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify(db, "desktop_mcp.wake", None, json!({})).await
}

fn unavailable() -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "Desktop MCP unavailable")
}
fn key(state: &AppState) -> Result<&Encryption, ApiError> {
    state.encryption.as_deref().ok_or_else(ApiError::internal)
}
fn open(state: &AppState, encrypted: &str) -> Result<Value, ApiError> {
    let raw = key(state)?
        .decrypt(encrypted)
        .map_err(|_| ApiError::internal())?;
    serde_json::from_str::<Map<String, Value>>(&raw)
        .map(Value::Object)
        .map_err(|_| ApiError::internal())
}

// Serialize admission, presence changes and removals for one relay. The
// transaction ends before waiting for a peer or sleeping between attempts.
async fn authenticate(
    db: &mut PgConnection,
    relay: Uuid,
    token: &str,
    desktop: bool,
) -> Result<bool, ApiError> {
    let (device,service,online):(String,String,bool)=sqlx::query_as(
        "SELECT desktop_digest,service_digest,coalesce(last_seen_at>=clock_timestamp()-interval '20 seconds',false)
         FROM desktop_mcp_relays WHERE id=$1 FOR UPDATE")
        .bind(relay).fetch_optional(db).await?.ok_or_else(forbidden)?;
    if !matches_digest(if desktop { &device } else { &service }, token) {
        return Err(forbidden());
    }
    Ok(online)
}

pub(super) async fn poll(
    state: &AppState,
    relay: Uuid,
    token: &str,
    offline: bool,
) -> Result<Value, ApiError> {
    let mut delivery = DESKTOP_MCP.clock(Duration::from_millis(500));
    delivery.tick().await;
    let timeout = crate::core::params::remote_finalization_timeout(&state.pool).await;
    let mut tx = state.pool.begin().await?;
    authenticate(&mut tx, relay, token, true).await?;
    sqlx::query("UPDATE desktop_mcp_relays SET last_seen_at=CASE WHEN $2 THEN NULL ELSE clock_timestamp() END WHERE id=$1")
        .bind(relay).bind(offline).execute(&mut *tx).await?;
    if offline {
        let removed = sqlx::query("DELETE FROM desktop_mcp_requests WHERE relay_id=$1 AND response_ciphertext IS NULL")
            .bind(relay)
            .execute(&mut *tx)
            .await?;
        if removed.rows_affected() != 0 {
            changed(&mut tx).await?;
        }
        tx.commit().await?;
        return Ok(Value::Null);
    }
    let end = Instant::now() + Duration::from_secs(8);
    loop {
        let mut job = claim(state, &mut tx, relay).await?;
        tx.commit().await?;
        if !job.is_null() {
            job["completion_timeout_seconds"] = json!(timeout.as_secs());
            return Ok(job);
        }
        delivery.after(RECONCILE);
        tokio::select! {
            biased;
            _=state.shutdown.cancelled()=>break,
            _=sleep_until(end)=>break,
            _=delivery.tick()=>(),
        }
        tx = state.pool.begin().await?;
        // A service may have been deleted and its relay registered anew.
        if !authenticate(&mut tx, relay, token, true).await? {
            return Ok(Value::Null);
        }
    }
    Ok(Value::Null)
}

pub(super) async fn claim(
    state: &AppState, db: &mut PgConnection, relay: Uuid,
) -> Result<Value, ApiError> {
    let job: Option<(Uuid, Uuid, Option<String>)> = sqlx::query_as(
        "UPDATE desktop_mcp_requests SET claimed=true WHERE id=(
            SELECT id FROM desktop_mcp_requests WHERE relay_id=$1 AND NOT claimed
            AND expires_at>clock_timestamp() ORDER BY expires_at LIMIT 1 FOR UPDATE SKIP LOCKED)
         RETURNING id,session_key,message_ciphertext",
    )
    .bind(relay)
    .fetch_optional(db)
    .await?;
    if let Some((request, session, cipher)) = job {
        let message = cipher
            .as_deref()
            .map(|value| open(state, value))
            .transpose()?;
        return Ok(json!({"request":request,"session":session,"message":message}));
    }
    Ok(Value::Null)
}

pub(super) async fn pending(pool: &sqlx::PgPool, relay: Uuid, request: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT FROM desktop_mcp_requests
        WHERE relay_id=$1 AND id=$2 AND claimed AND expires_at>clock_timestamp() AND response_ciphertext IS NULL)")
        .bind(relay).bind(request).fetch_one(pool).await
}

pub(super) async fn complete(
    state: &AppState,
    relay: Uuid,
    token: &str,
    data: Completion,
) -> Result<(), ApiError> {
    let mut tx = state.pool.begin().await?;
    authenticate(&mut tx, relay, token, true).await?;
    let response = key(state)?.encrypt(&Value::Object(data.response).to_string());
    let updated = sqlx::query("UPDATE desktop_mcp_requests SET response_ciphertext=$3
        WHERE relay_id=$1 AND id=$2 AND claimed AND expires_at>clock_timestamp() AND response_ciphertext IS NULL")
        .bind(relay).bind(data.request).bind(response).execute(&mut *tx).await?;
    if updated.rows_affected() != 0 {
        changed(&mut tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(super) async fn notify(state: &AppState, relay: Uuid, token: &str) -> Result<(), ApiError> {
    let mut db = state.pool.acquire().await?;
    authenticate(&mut db, relay, token, false).await?;
    Ok(())
}

pub(super) async fn request(
    state: &AppState,
    relay: Uuid,
    token: &str,
    session: Uuid,
    message: Option<&Value>,
) -> Result<Value, ApiError> {
    let mut tx = state.pool.begin().await?;
    if !authenticate(&mut tx, relay, token, false).await? {
        return Err(unavailable());
    }
    // The row is leased to this caller. A live caller renews it until a
    // response, cancellation or loss of the device. Crashes leave expiring rows.
    let id = Uuid::new_v4();
    let encryption = key(state)?;
    let cipher = message.map(|value| encryption.encrypt(&value.to_string()));
    sqlx::query("INSERT INTO desktop_mcp_requests(id,relay_id,session_key,expires_at,claimed,message_ciphertext)
        VALUES ($1,$2,$3,clock_timestamp()+interval '25 seconds',false,$4)")
        .bind(id).bind(relay).bind(session).bind(cipher).execute(&mut *tx).await?;
    changed(&mut tx).await?;
    // Own the commit and cleanup in one task so a disconnected caller cannot
    // leave a claimable job behind while waiting for the desktop.
    let state = state.clone();
    let (mut sender, receiver) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        if let Err(e) = tx.commit().await {
            let _ = sender.send(Err(e.into()));
            return;
        }
        let answer = tokio::select! {
            result=wait(&state,id)=>result,
            _=sender.closed()=>Err(unavailable()),
            _=state.shutdown.cancelled()=>Err(unavailable()),
        };
        let removed = sqlx::query("DELETE FROM desktop_mcp_requests WHERE id=$1")
            .bind(id)
            .execute(&state.pool)
            .await;
        if sender.is_closed() {
            DESKTOP_MCP.wake();
        }
        let _ = sender.send(removed.map_err(ApiError::from).and(answer));
    });
    receiver.await.map_err(|_| unavailable())?
}

async fn wait(state: &AppState, id: Uuid) -> Result<Value, ApiError> {
    let mut responses = DESKTOP_MCP.clock(Duration::from_millis(150));
    loop {
        responses.tick().await;
        let (response, renew): (Option<String>, bool) = sqlx::query_as(
            "SELECT r.response_ciphertext, r.expires_at <= clock_timestamp()+interval '12 seconds'
             FROM desktop_mcp_requests r JOIN desktop_mcp_relays d ON d.id=r.relay_id
             WHERE r.id=$1 AND (r.response_ciphertext IS NOT NULL OR
                  (r.expires_at>clock_timestamp() AND d.last_seen_at>=clock_timestamp()-interval '20 seconds'))",
        )
        .bind(id).fetch_optional(&state.pool).await?.ok_or_else(unavailable)?;
        if let Some(cipher) = response {
            return open(state, &cipher);
        }
        if renew {
            // Update only the lease. A job that has already been claimed
            // must never become claimable again, including after a retry.
            sqlx::query(
                "UPDATE desktop_mcp_requests
                SET expires_at=clock_timestamp()+interval '25 seconds'
                WHERE id=$1 AND expires_at>clock_timestamp() AND response_ciphertext IS NULL",
            )
            .bind(id)
            .execute(&state.pool)
            .await?;
        }
        responses.after(RECONCILE);
    }
}
