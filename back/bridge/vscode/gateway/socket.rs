use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::timeout;
use tokio_tungstenite::{
    WebSocketStream, client_async_with_config,
    tungstenite::{
        Message, client::IntoClientRequest, handshake::derive_accept_key,
        protocol::{CloseFrame, Role, WebSocketConfig, frame::coding::CloseCode},
    },
};

fn limits() -> WebSocketConfig {
    // Tungstenite reserves a frame buffer from the length in the header.
    // Reject only single allocations this host cannot represent or hold.
    let capacity = crate::core::allocation_capacity();
    WebSocketConfig::default()
        .max_message_size(Some(capacity))
        .max_frame_size(Some(capacity))
        .write_buffer_size(0)
}

fn accept(headers: &HeaderMap) -> Result<String, ApiError> {
    let connection = headers.get_all(header::CONNECTION).iter()
        .filter_map(|h| h.to_str().ok()).flat_map(|h| h.split(','))
        .any(|token| token.trim().eq_ignore_ascii_case("upgrade"));
    let upgrade = headers.get(header::UPGRADE).and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.eq_ignore_ascii_case("websocket"));
    let key = headers.get(header::SEC_WEBSOCKET_KEY).ok_or_else(unavailable)?;
    if !connection || !upgrade
        || !headers.get(header::SEC_WEBSOCKET_VERSION).is_some_and(|v| v == "13")
        || !STANDARD.decode(key.as_bytes()).is_ok_and(|bytes| bytes.len() == 16)
    {
        return Err(unavailable());
    }
    Ok(derive_accept_key(key.as_bytes()))
}

pub(super) async fn proxy(
    revoked: impl Future<Output = ()> + Send + 'static,
    upstream: Upstream,
    mut request: Request,
) -> Result<Response, ApiError> {
    let accept = accept(request.headers())?;
    let mut outbound = format!("ws://{}{}", upstream.host, upstream.path)
        .into_client_request().map_err(|_| unavailable())?;
    outbound.headers_mut().extend(upstream.headers);
    outbound.headers_mut().insert(header::ORIGIN, upstream.origin.parse().map_err(|_| unavailable())?);
    if let Some(protocol) = request.headers().get(header::SEC_WEBSOCKET_PROTOCOL) {
        outbound.headers_mut().insert(header::SEC_WEBSOCKET_PROTOCOL, protocol.clone());
    }
    let mut revoked = Box::pin(revoked);
    let (remote, handshake) = tokio::select! {
        _ = &mut revoked => return Err(unavailable()),
        result = client_async_with_config(outbound, upstream.stream, Some(limits())) =>
            result.map_err(|_| disconnected())?,
    };
    let mut response = axum::http::Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, "websocket")
        .header(header::SEC_WEBSOCKET_ACCEPT, accept);
    if let Some(protocol) = handshake.headers().get(header::SEC_WEBSOCKET_PROTOCOL) {
        response = response.header(header::SEC_WEBSOCKET_PROTOCOL, protocol.clone());
    }
    let response = response.body(Body::empty()).map_err(|_| disconnected())?;
    let upgrade = hyper::upgrade::on(&mut request);
    tokio::spawn(async move {
        let stream = tokio::select! {
            _ = &mut revoked => return,
            result = upgrade => match result { Ok(stream) => stream, Err(_) => return },
        };
        let browser = WebSocketStream::from_raw_socket(
            TokioIo::new(stream), Role::Server, Some(limits()),
        ).await;
        bridge(browser, remote, revoked).await;
    });
    Ok(response)
}

async fn bridge<B, R>(
    mut browser: WebSocketStream<B>,
    mut remote: WebSocketStream<R>,
    revoked: impl std::future::Future<Output = ()>,
) where
    B: AsyncRead + AsyncWrite + Unpin,
    R: AsyncRead + AsyncWrite + Unpin,
{
    // Revocation also interrupts a write stalled by a slow receiver.
    let transfer = async {
        loop {
            let (incoming, to_browser) = tokio::select! {
                payload = browser.next() => (payload, false),
                payload = remote.next() => (payload, true),
            };
            let Some(Ok(message)) = incoming else { break };
            match message {
                Message::Text(_) | Message::Binary(_) => {
                    let result = if to_browser {
                        browser.send(message).await
                    } else {
                        remote.send(message).await
                    };
                    if result.is_err() { break; }
                }
                Message::Close(_) => break,
                _ => (),
            }
        }
    };
    tokio::select! {
        _ = revoked => (),
        _ = transfer => (),
    }
    let close = CloseFrame { code: CloseCode::Policy, reason: "".into() };
    let _ = timeout(Duration::from_secs(1), browser.close(Some(close))).await;
}

#[cfg(test)]
#[path = "../tests/gateway/socket/mod.rs"]
mod tests;
