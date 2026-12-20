//! Same-origin IDE streams. Authorization is checked before connecting and
//! throughout each transfer, without reserving a database connection.

mod http;
mod socket;
#[cfg(test)]
mod tests;

use super::*;
use crate::app::console::{EditorEndpoint, EditorStream};
use axum::{
    body::Body,
    extract::Request,
    http::{HeaderValue, Method},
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
        if cookies.next().is_some() {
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
        let endpoint = console.editor_endpoint(&mut tx, &self.state, self.id)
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
            revoked: self.recheck().boxed().shared(),
        });
        // Match the SSH stream budget. Additional streams still check their
        // own lease without enlarging the process-wide registry.
        if watches.len() < 128 {
            watches.push(Arc::downgrade(&watch));
        }
        watch
    }

    async fn watch(self) {
        let watch = self.subscribe();
        // No detached worker. Dropping the final stream cancels an in-flight
        // check and releases its database transaction.
        watch.revoked.clone().await;
    }

    async fn recheck(self) {
        const INTERVAL: Duration = Duration::from_secs(10);
        let checks = async {
            let mut next = tokio::time::Instant::now() + INTERVAL;
            loop {
                // Joining a check already in flight must not add the duration
                // of that query to the next stream's revocation interval.
                tokio::time::sleep_until(next).await;
                next = tokio::time::Instant::now() + INTERVAL;
                let check = async {
                    let mut tx = self.state.pool.begin().await?;
                    self.authorize(&mut tx).await?;
                    tx.commit().await?;
                    Ok::<_, ApiError>(())
                };
                if !matches!(timeout(INTERVAL, check).await, Ok(Ok(()))) {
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

fn encode_path(path: &str) -> Result<String, ApiError> {
    use std::fmt::Write as _;
    // Axum has decoded one level. Check the additional layer decoded by the
    // broker before encoding a fresh, relative request target.
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(byte) = path.get(index+1..index+3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            decoded.push(byte);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    for value in [bytes, decoded.as_slice()] {
        if value.starts_with(b"/") || value.iter().any(|b| *b == b'\\' || b.is_ascii_control())
            || value.split(|b| *b == b'/').any(|part| part == b"..")
        {
            return Err(unavailable());
        }
    }
    let mut result = String::new();
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || b"/._-~".contains(&byte) {
            result.push(char::from(byte));
        } else {
            let _ = write!(result, "%{byte:02X}");
        }
    }
    Ok(result)
}

struct Upstream {
    id: Uuid,
    origin: String,
    path: String,
    host: String,
    headers: HeaderMap,
    bootstrap: bool,
    stream: EditorStream,
}

fn forwarding(origin: &str, credential: Option<&str>) -> Result<HeaderMap, ApiError> {
    let (scheme, host) = origin.split_once("://").ok_or_else(unavailable)?;
    let mut headers = HeaderMap::new();
    headers.insert("x-forwarded-host", host.parse().map_err(|_| unavailable())?);
    headers.insert("x-forwarded-proto", scheme.parse().map_err(|_| unavailable())?);
    if let Some(value) = credential {
        let mut auth = HeaderValue::from_str(&format!("Bearer {value}")).map_err(|_| disconnected())?;
        auth.set_sensitive(true);
        headers.insert(header::AUTHORIZATION, auth);
    }
    Ok(headers)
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
    let relative = encode_path(&route.path)?;
    let gate = Gate::new(state, route.id, request.headers())?;
    let endpoint = gate.endpoint().await?;
    let native = endpoint.credential.is_none();
    let mut path = if native {
        format!("/{relative}")
    } else {
        format!("/sessions/{}/editor/{relative}", route.id)
    };
    if let Some(query) = request.uri().query() {
        path.push('?');
        path.push_str(query);
    }
    let headers = forwarding(&origin, endpoint.credential.as_deref())?;
    let host = endpoint.host.clone();
    let stream = timeout(Duration::from_secs(20), endpoint.connect())
        .await.map_err(|_| disconnected())?.map_err(|_| disconnected())?;
    let upstream = Upstream {
        id: route.id,
        origin,
        path,
        host,
        headers,
        bootstrap: native && relative.is_empty(),
        stream,
    };
    if websocket {
        socket::proxy(gate, upstream, request).await
    } else {
        http::proxy(gate, upstream, request).await
    }
}
