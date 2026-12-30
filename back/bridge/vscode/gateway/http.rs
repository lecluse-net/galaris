use super::*;
use axum::http::HeaderName;
use futures_util::StreamExt;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;

fn filtered(headers: &HeaderMap) -> HeaderMap {
    let mut result = HeaderMap::new();
    for (name, value) in headers {
        if matches!(name.as_str(),
            "host" | "cookie" | "authorization" | "connection" | "upgrade" | "keep-alive"
            | "proxy-authorization" | "proxy-authenticate" | "proxy-connection"
            | "transfer-encoding" | "te" | "trailer" | "content-length" | "set-cookie"
            | "forwarded" | "x-real-ip" | "x-galaris-application-origin"
            | "content-security-policy" | "x-frame-options"
        ) || name.as_str().starts_with("x-forwarded-")
            || name.as_str().starts_with("sec-websocket-")
            || name.as_str().starts_with("x-galaris-")
        {
            continue;
        }
        result.append(name.clone(), value.clone());
    }
    for value in headers.get_all(header::CONNECTION) {
        if let Ok(value) = value.to_str() {
            for hop in value.split(',') {
                if let Ok(name) = HeaderName::from_bytes(hop.trim().as_bytes()) {
                    result.remove(name);
                }
            }
        }
    }
    result
}

fn response_headers(headers: &HeaderMap, id: Uuid, origin: &str) -> Result<HeaderMap, ApiError> {
    let mut result = filtered(headers);
    if let Some(location) = result.get(header::LOCATION).and_then(|v| v.to_str().ok())
        && location.starts_with('/') && !location.starts_with("//")
    {
        let local = format!("/api/code/gateway/{id}/editor/{location}", location=&location[1..]);
        result.insert(header::LOCATION, local.parse().map_err(|_| disconnected())?);
    }
    let csp = format!("frame-ancestors 'self' {origin}");
    result.insert(header::CONTENT_SECURITY_POLICY, csp.parse().map_err(|_| disconnected())?);
    result.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("SAMEORIGIN"));
    result.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    result.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(result)
}

fn bootstrap_page(html: &str, id: Uuid, origin: &str) -> String {
    let ready = json!({"type":"galaris.code.ready","session":id});
    let target = json!(origin).to_string().replace('<', "\\u003c");
    let script = format!(r#"<script>(()=>{{
const ready=()=>{{if(!document.querySelector('.monaco-workbench'))return false;
parent.postMessage({ready},{target});return true}};
if(!ready()){{const observer=new MutationObserver(()=>{{if(ready())observer.disconnect()}});
observer.observe(document.documentElement,{{childList:true,subtree:true}})}}
}})();</script></body>"#);
    html.replacen("</body>", &script, 1)
}

// Dropping a downstream request or response must also cancel the upload,
// including when the remote side has stopped reading.
struct Driver(tokio::task::JoinHandle<()>);

impl Drop for Driver {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(super) async fn proxy(
    revoked: impl Future<Output = ()> + Send + 'static,
    upstream: Upstream,
    request: Request,
) -> Result<Response, ApiError> {
    let Upstream { id, origin, path, host, headers, bootstrap, stream } = upstream;
    let (parts, body) = request.into_parts();
    let mut outbound = axum::http::Request::builder().method(parts.method).uri(path)
        .body(body).map_err(|_| unavailable())?;
    let outgoing = outbound.headers_mut();
    *outgoing = filtered(&parts.headers);
    outgoing.extend(headers);
    outgoing.insert(header::HOST, host.parse().map_err(|_| disconnected())?);
    outgoing.insert("x-galaris-application-origin", origin.parse().map_err(|_| unavailable())?);
    if bootstrap {
        outgoing.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    }
    let (mut client, connection) = http1::handshake(TokioIo::new(stream))
        .await.map_err(|_| disconnected())?;
    let driver = Driver(tokio::spawn(async move {
        tokio::select! {
            _ = connection => (),
            _ = revoked => (),
        }
    }));
    let response = client.send_request(outbound).await.map_err(|_| disconnected())?;
    let status = response.status();
    let mut headers = response_headers(response.headers(), id, &origin)?;
    let bootstrap = bootstrap && status == StatusCode::OK
        && headers.get(header::CONTENT_TYPE).and_then(|h| h.to_str().ok())
            .is_some_and(|s| s.contains("text/html"));
    let incoming = Body::new(response.into_body());
    let body = if bootstrap {
        if headers.remove(header::CONTENT_ENCODING).is_some_and(|v| v != "identity") {
            return Err(disconnected());
        }
        let bytes = crate::core::http::read_body(incoming)
            .await
            .map_err(|_| disconnected())?;
        let html = std::str::from_utf8(&bytes).map_err(|_| disconnected())?;
        Body::from(bootstrap_page(html, id, &origin))
    } else {
        Body::from_stream(async_stream::stream! {
            let _driver = driver;
            let mut chunks = incoming.into_data_stream();
            while let Some(chunk) = chunks.next().await {
                yield chunk;
            }
        })
    };
    let mut response = Response::new(body);
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    Ok(response)
}
