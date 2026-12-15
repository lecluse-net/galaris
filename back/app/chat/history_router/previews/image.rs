//! A cache key is never a grant. Resolve the exact visible reference and its
//! current ACL both before I/O and before disclosing the resulting bytes.
use super::*;
use crate::{core::outbound_https, core::user::LocalizedAccount};
use file_share::thumbnail_cache;
use url::{Host, Url};

#[derive(PartialEq)]
enum Source {
    Cache,
    Video(String),
}

fn web(uri: &str) -> Option<Url> {
    let url = Url::parse(uri).ok()?;
    outbound_https::validate_url(&url).ok()?;
    if url.as_str() != uri {
        return None;
    }
    let public = match url.host()? {
        Host::Domain(name) => {
            let name = name.trim_end_matches('.');
            name.contains('.') && !name.ends_with(".localhost") && !name.ends_with(".local")
        }
        Host::Ipv4(ip) => outbound_https::public_ip(ip.into()),
        Host::Ipv6(ip) => outbound_https::public_ip(ip.into()),
    };
    public.then_some(url)
}

fn youtube(url: &Url) -> Option<String> {
    let host = url.domain()?;
    let host = host.strip_prefix("www.").unwrap_or(host);
    let path: Vec<_> = url.path().split('/').filter(|s| !s.is_empty()).collect();
    let id = match (host, path.as_slice()) {
        ("youtu.be", [video]) => video.to_string(),
        ("youtube.com" | "music.youtube.com" | "m.youtube.com", _) => match path.as_slice() {
            ["watch"] if url.path() == "/watch" => {
                url.query_pairs().find(|(k, _)| k == "v")?.1.into_owned()
            }
            ["shorts" | "embed" | "live", video] => video.to_string(),
            _ => return None,
        },
        _ => return None,
    };
    (id.len() == 11
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')))
    .then_some(id)
}

pub(super) async fn web_preview(uri: &str) -> Option<Value> {
    let url = web(uri)?;
    let video = youtube(&url);
    let title = if video.is_some() {
        "YouTube"
    } else {
        url.host_str()?
    };
    let available =
        video.is_some() || thumbnail_cache::available(&thumbnail_cache::root(), uri).await;
    Some(json!({
        "uri":uri,"deleted":false,"kind":if video.is_some() {"youtube"} else {"web"},
        "title":title,"subtitle":title,"description":"","media_type":"text/html",
        "content":null,"content_format":"none","truncated":false,
        "image_available":available,"download_available":false,
        "open_mode":if video.is_some() {"inline"} else {"external"},"external_url":uri,
        "embed_url":video.map(|id|format!("https://www.youtube-nocookie.com/embed/{id}")),
        "metadata":{},
    }))
}

async fn authorize_image(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    (room, message): (Uuid, Uuid),
    query: &ContentQuery,
) -> Result<(i32, Source), ApiError> {
    read_room_snapshot(
        state,
        actor,
        headers,
        room,
        query.agent_id,
        |db, membership, actor, _| {
            let uri = query.uri.clone();
            Box::pin(async move {
                let unavailable = || RoomReadError::Api(missing());
                let (references, _) =
                    native_history::repository::message_references(db, room, message)
                        .await?
                        .ok_or_else(unavailable)?;
                if !references.contains(&uri) {
                    return Err(unavailable());
                }
                let agent = membership.agent_id;
                let source = if let Some(url) = web(&uri) {
                    youtube(&url).map_or(Source::Cache, Source::Video)
                } else if let Some((parent, file)) = file_share::attachment_ids(&uri)
                    && document::message_html_attachment(db, actor, agent, parent, file).await?
                {
                    Source::Cache
                } else if let Some(file) = file_share::managed::file_id(&uri)
                    && file_share::readable_html_file(db, actor, agent, file).await.map_err(RoomReadError::Api)?
                {
                    Source::Cache
                } else {
                    return Err(unavailable());
                };
                Ok((agent, source))
            })
        },
    )
    .await
}

pub(super) async fn read(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    path: Result<Path<(Uuid, Uuid)>, axum::extract::rejection::PathRejection>,
    query: Result<Query<ContentQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, ApiError> {
    let Path(ids) = path.map_err(|_| invalid_filters(&headers))?;
    let Query(query) = query.map_err(|_| invalid_filters(&headers))?;
    if query.uri.is_empty() || query.uri.chars().count() > 2048 {
        return Err(invalid_filters(&headers));
    }
    let authorized = authorize_image(&state, &actor, &headers, ids, &query).await?;
    let (media, bytes) = match &authorized.1 {
        Source::Cache => thumbnail_cache::read(&thumbnail_cache::root(), &query.uri)
            .await
            .map(|bytes| ("image/webp".to_owned(), bytes)),
        Source::Video(id) => file_share::youtube_thumbnail(id).await,
    }
    .ok_or_else(missing)?;
    if authorize_image(&state, &actor, &headers, ids, &query).await? != authorized {
        return Err(missing());
    }
    Ok((
        [
            ("Content-Type", media.as_str()),
            ("Cache-Control", "private, max-age=3600"),
            ("X-Content-Type-Options", "nosniff"),
        ],
        bytes,
    )
        .into_response())
}

#[test]
fn web_preview_uses_canonical_public_references_and_only_exact_video_hosts() {
    for uri in [
        "http://example.org/",
        "https://127.0.0.1/",
        "https://[::1]/",
        "https://a:b@example.org/",
        "https://example.org/#ignored",
    ] {
        assert!(web(uri).is_none());
    }
    for uri in [
        "https://youtu.be/abcd1234_-A",
        "https://www.youtube.com/watch?v=abcd1234_-A",
        "https://music.youtube.com/shorts/abcd1234_-A",
    ] {
        assert_eq!(youtube(&web(uri).unwrap()).as_deref(), Some("abcd1234_-A"));
    }
    for uri in [
        "https://youtu.be/short",
        "https://not-youtube.com/watch?v=abcd1234_-A",
        "https://example.org/",
    ] {
        assert_eq!(youtube(&web(uri).unwrap()), None);
    }
}
