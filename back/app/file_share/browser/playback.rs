//! Progressive reads never expose an upstream redirect, cookie or unverified
//! Content-Range. A provider returning 200 is consumed only to the selected end.
use super::super::media::Span;
use super::*;
use std::io;

pub(super) async fn affine_info(account: &Account<'_>) -> Result<Value> {
    let Transport::Affine(blobs) = &account.client else {
        return Err(invalid());
    };
    affine_descriptor(blobs,account.path,account.reference).await
}

pub(in crate::app::file_share) async fn affine_descriptor(blobs:&crate::bridge::affine::Blobs,path:&str,reference:&str)->Result<Value>{
    let response = blobs.open(path).await.ok_or_else(missing)?;
    let raw = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .unwrap_or("application/octet-stream")
        .trim()
        .to_ascii_lowercase();
    let path = uri::relative_path(path).ok_or_else(invalid)?;
    let mut name = path.rsplit('/').next().ok_or_else(invalid)?.to_owned();
    if !name.contains('.') {
        let extension = match raw.as_str() {
            "image/jpeg" => Some("jpg"),
            "video/mp4" => Some("mp4"),
            "audio/mpeg" => Some("mp3"),
            "application/octet-stream" => None,
            _ => mime_guess::get_mime_extensions_str(&raw)
                .and_then(|extensions| extensions.first().copied()),
        };
        if let Some(ext) = extension {
            name.push('.');
            name.push_str(ext);
        }
    }
    let etag = response
        .headers()
        .get(header::ETAG)
        .and_then(|v| v.to_str().ok());
    Ok(
        json!({"uri":reference,"is_collection":false,"media_type":raw,"size":response.content_length(),
        "name":name,"entry_name":name,"capabilities":["info","read","copy"],"etag":etag,
        "metadata":{},"indexing_status":"excluded","modified_at":null,"revision":null,"checksum":null,"lock_version":null}),
    )
}

pub(in crate::app::file_share) fn provider_skip(
    status: StatusCode,
    headers: &HeaderMap,
    span: Span,
    size: u64,
    etag: Option<&str>,
) -> Option<u64> {
    if [
        header::CONTENT_ENCODING,
        header::CONTENT_LENGTH,
        header::CONTENT_RANGE,
        header::ETAG,
    ]
    .into_iter()
    .any(|name| headers.get_all(name).iter().count() > 1)
        || headers
            .get(header::CONTENT_ENCODING)
            .is_some_and(|v| v != "identity")
        || etag.is_some_and(|v| {
            headers
                .get(header::ETAG)
                .is_none_or(|tag| tag.as_bytes() != v.as_bytes())
        })
    {
        return None;
    }
    let (skip, advertised) = match status {
        StatusCode::OK => (span.first, size),
        StatusCode::PARTIAL_CONTENT => {
            let value = headers
                .get(header::CONTENT_RANGE)?
                .to_str()
                .ok()?
                .strip_prefix("bytes ")?;
            let (range, total) = value.split_once('/')?;
            let (start, end) = range.split_once('-')?;
            let number = |raw: &str| {
                raw.bytes()
                    .all(|v| v.is_ascii_digit())
                    .then(|| raw.parse::<u64>().ok())
                    .flatten()
            };
            let start = number(start)?;
            let end = number(end)?;
            if start != span.first
                || end >= size
                || end.checked_add(1)? < start.checked_add(span.length)?
                || (total != "*" && number(total)? != size)
            {
                return None;
            }
            (0, end + 1 - start)
        }
        _ => return None,
    };
    if let Some(length) = headers.get(header::CONTENT_LENGTH)
        && length.to_str().ok()?.parse::<u64>().ok()? != advertised
    {
        return None;
    }
    Some(skip)
}

pub(in crate::app::file_share) fn provider_body(
    response: reqwest::Response,
    skip: u64,
    length: u64,
) -> Body {
    Body::from_stream(futures_util::stream::try_unfold(
        (response, skip, length),
        |(mut response, mut skip, mut left)| async move {
            while left != 0 {
                let bytes = response
                    .chunk()
                    .await
                    .map_err(|_| io::Error::from(io::ErrorKind::ConnectionAborted))?
                    .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
                let n = bytes.len() as u64;
                if n <= skip {
                    skip -= n;
                    continue;
                }
                let used = (n - skip).min(left);
                left -= used;
                return Ok::<_, io::Error>(Some((
                    bytes.slice(skip as usize..(skip + used) as usize),
                    (response, 0, left),
                )));
            }
            Ok(None)
        },
    ))
}

pub(in crate::app::file_share) async fn serve(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    reference: &str,
    headers: &HeaderMap,
    head: bool,
) -> Result<Response> {
    let account = open(state, actor, agent, reference).await?;
    let descriptor = match &account.client {
        Transport::Nextcloud(client) => account.descriptor(
            &client
                .browse(account.path, false)
                .await
                .map_err(error)?
                .pop()
                .ok_or_else(missing)?,
        ),
        Transport::Samba(client) => account.descriptor(
            &client
                .browse(account.path, false)
                .await
                .map_err(error)?
                .pop()
                .ok_or_else(missing)?,
        ),
        Transport::Plugin(_) => return Err(missing()),
        Transport::Affine(_) => affine_info(&account).await?,
    };
    let media = descriptor["media_type"]
        .as_str()
        .filter(|v| v.starts_with("video/"))
        .ok_or_else(missing)?;
    let size = descriptor["size"].as_u64().ok_or_else(missing)?;
    let etag = descriptor["etag"].as_str();
    let Some(span) = Span::select(headers, size, etag) else {
        account.finish(state, actor, &descriptor).await?;
        return wire::unsatisfiable(size);
    };
    let body = if head || span.length == 0 {
        Body::empty()
    } else {
        let selected = Some((span.first, span.length));
        if let Transport::Samba(client) = &account.client {
            client
                .playback(account.path, span.first, span.length, size, etag)
                .await
                .map_err(error)?
        } else {
            let upstream = match &account.client {
                Transport::Nextcloud(client) => client.open_range(account.path, selected).await,
                Transport::Affine(client) => client.open_range(account.path, selected).await,
                Transport::Plugin(_) | Transport::Samba(_) => None,
            }
            .ok_or_else(missing)?;
            let skip = provider_skip(upstream.status(), upstream.headers(), span, size, etag)
                .ok_or_else(|| error(StatusCode::BAD_GATEWAY))?;
            provider_body(upstream, skip, span.length)
        }
    };
    account.finish(state, actor, &descriptor).await?;
    span.response(media, etag, body)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_cannot_substitute_an_offset_version_or_compressed_body() {
        let mut request = HeaderMap::new();
        request.insert(header::RANGE, "bytes=3-5".parse().unwrap());
        let span = Span::select(&request, 12, None).unwrap();
        let mut reply = HeaderMap::new();
        let partial = StatusCode::PARTIAL_CONTENT;
        assert_eq!(
            provider_skip(StatusCode::OK, &reply, span, 12, None),
            Some(3)
        );
        assert_eq!(provider_skip(partial, &reply, span, 12, None), None);
        for bad in [
            "bytes 2-5/12",
            "bytes 3-4/12",
            "bytes 3-5/8",
            "bytes 3-99/12",
            "bytes 3-5/12, 8-9/12",
        ] {
            reply.insert(header::CONTENT_RANGE, bad.parse().unwrap());
            assert_eq!(provider_skip(partial, &reply, span, 12, None), None);
        }
        reply.insert(header::CONTENT_RANGE, "bytes 3-5/12".parse().unwrap());
        assert_eq!(provider_skip(partial, &reply, span, 12, None), Some(0));
        assert_eq!(
            provider_skip(partial, &reply, span, 12, Some("version")),
            None
        );
        reply.insert(header::CONTENT_ENCODING, "gzip".parse().unwrap());
        assert_eq!(provider_skip(partial, &reply, span, 12, None), None);
    }
}
