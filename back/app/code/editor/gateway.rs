//! Same-origin IDE streams. Authorization is checked before connecting and
//! throughout each transfer, without reserving a database connection.

#[cfg(test)]
#[path = "../tests/editor/gateway/mod.rs"]
mod tests;

use super::*;
use super::runtime::EditorEndpoint;
use axum::{
    extract::Request,
    http::Method,
    routing::{MethodFilter, on},
};
use futures_util::{FutureExt, future::{BoxFuture, Shared}};
use sqlx::postgres::PgConnectOptions;
use std::{sync::{Arc, Mutex, Weak}, time::Duration};
use tokio::time::timeout;

pub(super) fn routes() -> Router<AppState> {
    let methods = MethodFilter::GET
        .or(MethodFilter::HEAD)
        .or(MethodFilter::POST)
        .or(MethodFilter::PUT)
        .or(MethodFilter::PATCH)
        .or(MethodFilter::DELETE)
        .or(MethodFilter::OPTIONS);
    Router::new()
        .route("/api/code/gateway/{id}/editor/", on(methods, relay))
        .route("/api/code/gateway/{id}/editor/{*path}", on(methods, relay))
}

#[derive(Deserialize)]
struct Route {
    id: Uuid,
    #[serde(default)]
    path: String,
}

struct Gate {
    state: AppState,
    id: Uuid,
    cookie: String,
}

// Admission is always independent. Only the subsequent ten-second revocation
// checks can be shared by streams carrying the same scoped cookie digest.
struct Watch {
    source: Weak<PgConnectOptions>,
    id: Uuid,
    digest: String,
    revoked: Shared<BoxFuture<'static, ()>>,
}

static WATCHES: Mutex<Vec<Weak<Watch>>> = Mutex::new(Vec::new());

fn unavailable() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Editor access unavailable")
}

fn disconnected() -> ApiError {
    offline("Editor transport unavailable")
}

impl Gate {
    fn new(state: AppState, id: Uuid, headers: &HeaderMap) -> Result<Self, ApiError> {
        let mut cookies = headers.get_all(header::COOKIE).iter()
            .filter_map(|header| header.to_str().ok())
            .flat_map(|line| line.split(';'))
            .filter_map(|pair| pair.trim().strip_prefix("galaris_code="));
        let raw = cookies.next().filter(|v| !v.is_empty()).ok_or_else(unavailable)?;
        if cookies.any(|other| other != raw) {
            return Err(unavailable());
        }
        Ok(Self { state, id, cookie: digest(raw) })
    }

    async fn authorize(&self, tx: &mut Transaction<'_, Postgres>) -> Result<BoundConsole, ApiError> {
        let row = Permit::lock(tx, self.id, false).await.map_err(|_| unavailable())?;
        let expected = row.cookie_digest.as_deref().ok_or_else(unavailable)?;
        if !bool::from(expected.as_bytes().ct_eq(self.cookie.as_bytes())) {
            return Err(unavailable());
        }
        row.connection(&self.state, tx).await.map_err(|_| unavailable())
    }

    async fn endpoint(&self) -> Result<EditorEndpoint, ApiError> {
        let mut tx = self.state.pool.begin().await?;
        let console = self.authorize(&mut tx).await?;
        let endpoint = EditorEndpoint::resolve(&console, &mut tx, &self.state, self.id)
            .await.map_err(|_| disconnected())?;
        tx.commit().await?;
        Ok(endpoint)
    }

    fn subscribe(self) -> Arc<Watch> {
        let source = Arc::downgrade(&self.state.pool.connect_options());
        let mut watches = WATCHES.lock().unwrap();
        watches.retain(|entry| entry.strong_count() > 0);
        if let Some(active) = watches.iter().filter_map(Weak::upgrade).find(|entry| {
            entry.id == self.id && entry.source.ptr_eq(&source)
                && entry.digest == self.cookie && entry.revoked.peek().is_none()
        }) {
            return active;
        }
        let watch = Arc::new(Watch {
            source,
            id: self.id,
            digest: self.cookie.clone(),
            revoked: self.recheck(Duration::from_secs(10)).boxed().shared(),
        });
        watches.push(Arc::downgrade(&watch));
        watch
    }

    async fn watch(self) {
        let watch = self.subscribe();
        // No detached worker. Dropping the final stream cancels an in-flight
        // check and releases its database transaction.
        watch.revoked.clone().await;
    }

    async fn recheck(self, interval: Duration) {
        let checks = async {
            let mut next = tokio::time::Instant::now() + interval;
            loop {
                // Joining a check already in flight must not add the duration
                // of that query to the next stream's revocation interval.
                tokio::time::sleep_until(next).await;
                next = tokio::time::Instant::now() + interval;
                let check = async {
                    let mut tx = self.state.pool.begin().await?;
                    self.authorize(&mut tx).await?;
                    tx.commit().await?;
                    Ok::<_, ApiError>(())
                };
                if !matches!(timeout(interval, check).await, Ok(Ok(()))) {
                    return;
                }
            }
        };
        tokio::select! {
            _ = self.state.shutdown.cancelled() => (),
            _ = checks => (),
        }
    }
}

async fn relay(
    State(state): State<AppState>,
    Extension(origin): Extension<Origin>,
    Path(route): Path<Route>,
    request: Request,
) -> Result<Response, ApiError> {
    let origin = origin.check(request.headers())?.to_owned();
    let websocket = request.headers().contains_key(header::UPGRADE);
    if websocket && (request.method() != Method::GET || !request.headers().contains_key(header::ORIGIN)) {
        return Err(unavailable());
    }
    let relative = runtime::encode_path(&route.path)?;
    let gate = Gate::new(state, route.id, request.headers())?;
    let endpoint = gate.endpoint().await?;
    endpoint.proxy(relative, origin, request, gate.state.shutdown.clone(), gate.watch()).await
}
