//! Seekable playback keeps the upstream response only as long as the consumer.
use super::*;
use crate::app::file_share::{console_browser::unavailable, media::Span};
use axum::body::Body;

pub(in crate::app::file_share::console_browser) async fn playback(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    headers: &HeaderMap,
    head: bool,
) -> Result<Response, ApiError> {
    authorize(state, actor, agent, headers).await?;
    let resource = Resource::parse(uri, None)?;
    let reply = bounded(resource.request(Method::HEAD, None)).await?;
    let media = media_type(reply.headers()).to_ascii_lowercase();
    let size = size(reply.headers())
        .filter(|_| media.starts_with("video/"))
        .ok_or_else(|| unavailable(headers))?;
    let Some(span) = Span::select(headers, size, None) else {
        return content::unsatisfiable(size);
    };
    let body = if head || span.length == 0 {
        Body::empty()
    } else {
        bounded(async {
            let end = span.first + span.length - 1;
            let source = resource
                .request(Method::GET, Some((span.first, end)))
                .await?;
            selected(source, span, size).await
        })
        .await?
    };
    authorize(state, actor, agent, headers).await?;
    span.response(&media, None, body)
}

pub(super) async fn selected(reply: Remote, span: Span, size: u64) -> Result<Body, ApiError> {
    use crate::app::file_share::browser::playback::{provider_body, provider_skip};
    use futures_util::{StreamExt, stream};
    let skip =
        provider_skip(reply.status(), reply.headers(), span, size, None).ok_or_else(upstream)?;
    // Fail an empty or unreachable upstream before sending successful headers.
    let mut chunks = provider_body(reply, skip, span.length).into_data_stream();
    let first = chunks
        .next()
        .await
        .ok_or_else(upstream)?
        .map_err(|_| upstream())?;
    let first = stream::once(std::future::ready(Ok::<_, axum::Error>(first)));
    Ok(Body::from_stream(first.chain(chunks)))
}
