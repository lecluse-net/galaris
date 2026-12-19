use super::*;
use crate::core::params::crypto::Encryption;
use sqlx::PgConnection;
use tokio::time::{Duration, Instant, sleep};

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
    let mut tx = state.pool.begin().await?;
    authenticate(&mut tx, relay, token, true).await?;
    sqlx::query("UPDATE desktop_mcp_relays SET last_seen_at=CASE WHEN $2 THEN NULL ELSE clock_timestamp() END WHERE id=$1")
        .bind(relay).bind(offline).execute(&mut *tx).await?;
    if offline {
        sqlx::query("DELETE FROM desktop_mcp_requests WHERE relay_id=$1")
            .bind(relay)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Ok(Value::Null);
    }
    tx.commit().await?;
    let end = Instant::now() + Duration::from_secs(8);
    while Instant::now() < end {
        let mut tx = state.pool.begin().await?;
        // A service may have been deleted and its relay registered anew.
        if !authenticate(&mut tx, relay, token, true).await? {
            return Ok(Value::Null);
        }
        let job = claim(state, &mut tx, relay).await?;
        tx.commit().await?;
        if !job.is_null() {
            return Ok(job);
        }
        tokio::select! {
            _=state.shutdown.cancelled()=>break,
            _=sleep(Duration::from_millis(500))=>(),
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

pub(super) async fn complete(
    state: &AppState,
    relay: Uuid,
    token: &str,
    data: Completion,
) -> Result<(), ApiError> {
    let mut tx = state.pool.begin().await?;
    authenticate(&mut tx, relay, token, true).await?;
    let response = key(state)?.encrypt(&Value::Object(data.response).to_string());
    sqlx::query("UPDATE desktop_mcp_requests SET response_ciphertext=$3
        WHERE relay_id=$1 AND id=$2 AND claimed AND expires_at>clock_timestamp() AND response_ciphertext IS NULL")
        .bind(relay).bind(data.request).bind(response).execute(&mut *tx).await?;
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
    // Expiry runs independently. Admission never waits for cleanup of
    // another relay's requests, and expired rows consume no capacity.
    let pending:i64=sqlx::query_scalar("SELECT count(*) FROM desktop_mcp_requests WHERE relay_id=$1 AND expires_at>clock_timestamp()")
        .bind(relay).fetch_one(&mut *tx).await?;
    if pending >= 16 {
        return Err(unavailable());
    }
    let id = Uuid::new_v4();
    let encryption = key(state)?;
    let cipher = message.map(|value| encryption.encrypt(&value.to_string()));
    sqlx::query("INSERT INTO desktop_mcp_requests(id,relay_id,session_key,expires_at,claimed,message_ciphertext)
        VALUES($1,$2,$3,clock_timestamp()+interval '25 seconds',false,$4)")
        .bind(id).bind(relay).bind(session).bind(cipher).execute(&mut *tx).await?;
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
            _=sleep(Duration::from_secs(25))=>Err(unavailable()),
        };
        let removed = sqlx::query("DELETE FROM desktop_mcp_requests WHERE id=$1")
            .bind(id)
            .execute(&state.pool)
            .await;
        let _ = sender.send(removed.map_err(ApiError::from).and(answer));
    });
    receiver.await.map_err(|_| unavailable())?
}

async fn wait(state: &AppState, id: Uuid) -> Result<Value, ApiError> {
    loop {
        let response:Option<String>=sqlx::query_scalar("SELECT response_ciphertext FROM desktop_mcp_requests WHERE id=$1 AND expires_at>clock_timestamp()")
            .bind(id).fetch_optional(&state.pool).await?.ok_or_else(unavailable)?;
        if let Some(cipher) = response {
            return open(state, &cipher);
        }
        sleep(Duration::from_millis(150)).await;
    }
}
