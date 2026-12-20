//! Recheck live editor leases every ten seconds. Login-family expiry, grant
//! revocation and failures on the remote host have no common notification.

use super::*;
pub(in crate::app::code) use super::sessions::transition;
use std::time::Duration;
use tokio::time;

const INTERVAL: Duration = Duration::from_secs(10);

pub(crate) async fn serve(state: AppState) {
    let mut tick = crate::app::signals::EDITOR.clock(INTERVAL);
    let mut rotate = false;
    loop {
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tick.tick() => (),
        }
        let next = time::Instant::now() + INTERVAL;
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            result = time::timeout(Duration::from_secs(90), reconcile(&state, rotate)) => {
                rotate = !matches!(&result, Ok(Ok(_)));
                match result {
                    // Committed starts and failures wake an idle server. The
                    // clock also covers reconnects and abandoned reservations.
                    Ok(Ok(false)) => continue,
                    Ok(Ok(true)) => (),
                    Ok(Err(error)) => tracing::warn!(status = %error.status(), "Editor reconciliation interrupted"),
                    Err(_) => tracing::warn!("Editor reconciliation batch timed out"),
                }
            },
        }
        tick.fixed_tick(next);
    }
}

async fn reconcile(state: &AppState, interrupted: bool) -> Result<bool, ApiError> {
    let (sessions, backlog) = sessions::pending(&state.pool).await?;
    let busy = !sessions.is_empty();
    for id in sessions {
        match transition(state, id, backlog || interrupted).await {
            Ok(Some(connection)) => {
                let stopped = time::timeout(Duration::from_secs(5), close(state, id, connection)).await;
                if !matches!(stopped, Ok(Ok(()))) {
                    tracing::warn!(session=%id, "Editor cleanup pending");
                }
            }
            Ok(None) => (),
            Err(error) => tracing::warn!(session=%id, status=%error.status(), "Editor lease check failed"),
        }
    }
    Ok(busy)
}

async fn close(state: &AppState, id: Uuid, connection: i32) -> Result<(), ApiError> {
    let mut tx = state.pool.begin().await?;
    let Some(console) = sessions::closing(&mut tx, state, id, connection).await? else {
        return Ok(());
    };
    match console.editor(&mut tx, state, id, "stop", json!(false)).await {
        Ok(()) | Err("gone") => (),
        Err(reason) => return Err(offline(reason)),
    }
    sessions::closed(&mut tx, id).await?;
    tx.commit().await?;
    Ok(())
}
