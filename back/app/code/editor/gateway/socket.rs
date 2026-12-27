use super::*;
use base64::engine::general_purpose::STANDARD;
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
    gate: Gate,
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
    let mut revoked = Box::pin(gate.watch());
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
mod tests {
    use super::*;
    use tokio::{io::duplex, sync::oneshot};

    #[tokio::test]
    async fn editor_frames_over_sixteen_mib_arrive_before_the_close() {
        let (client, browser) = duplex(64 * 1024);
        let (remote, server) = duplex(64 * 1024);
        let mut client =
            WebSocketStream::from_raw_socket(client, Role::Client, Some(limits())).await;
        let browser = WebSocketStream::from_raw_socket(browser, Role::Server, Some(limits())).await;
        let remote = WebSocketStream::from_raw_socket(remote, Role::Client, Some(limits())).await;
        let mut server =
            WebSocketStream::from_raw_socket(server, Role::Server, Some(limits())).await;
        let relay = tokio::spawn(bridge(browser, remote, std::future::pending()));
        timeout(Duration::from_secs(30), async {
            let binary = Message::Binary(vec![23; 16 * 1024 * 1024 + 1].into());
            server.send(binary.clone()).await.unwrap();
            let received = client.next().await.unwrap().unwrap();
            assert!(received == binary);
            server.close(None).await.unwrap();
            assert!(matches!(
                client.next().await.unwrap().unwrap(),
                Message::Close(_)
            ));
            relay.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn editor_frames_are_bidirectional_and_revocation_closes_the_socket() {
        let (client, browser) = duplex(1024);
        let (remote, server) = duplex(1024);
        let mut client = WebSocketStream::from_raw_socket(client, Role::Client, Some(limits())).await;
        let browser = WebSocketStream::from_raw_socket(browser, Role::Server, Some(limits())).await;
        let remote = WebSocketStream::from_raw_socket(remote, Role::Client, Some(limits())).await;
        let mut server = WebSocketStream::from_raw_socket(server, Role::Server, Some(limits())).await;
        let (revoke, revoked) = oneshot::channel();
        let relay = tokio::spawn(bridge(browser, remote, async move { let _ = revoked.await; }));
        timeout(Duration::from_secs(3), async {
            let binary = Message::Binary(vec![0, 1, 255].into());
            client.send(binary.clone()).await.unwrap();
            assert_eq!(server.next().await.unwrap().unwrap(), binary);
            let text = Message::Text("workbench".into());
            server.send(text.clone()).await.unwrap();
            assert_eq!(client.next().await.unwrap().unwrap(), text);
            revoke.send(()).unwrap();
            let Message::Close(Some(frame)) = client.next().await.unwrap().unwrap() else {
                panic!("expected editor close frame")
            };
            assert_eq!(frame.code, CloseCode::Policy);
            relay.await.unwrap();
        }).await.unwrap();
    }
}
