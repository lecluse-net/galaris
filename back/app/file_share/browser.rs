//! Connected browser reads. Recover the exact active account and its privileges
//! again after provider I/O before exposing a descriptor or a download.
#[cfg(target_os = "linux")]
pub(super) mod playback;
use super::{
    access,
    connected::{self as accounts, Transport},
    console_browser::{MetadataAccess, content as wire, uri},
    media_console::MediaBinding,
};
use crate::{
    bridge::file_locator::Entry,
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};
use axum::{
    Json,
    body::Body,
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use base64::{Engine, engine::general_purpose::URL_SAFE};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};

type Result<T> = std::result::Result<T, ApiError>;
fn error(status: StatusCode) -> ApiError {
    ApiError::new(
        status,
        match status {
            StatusCode::NOT_FOUND => "Resource unavailable",
            StatusCode::CONFLICT => "Resource changed or destination already exists",
            StatusCode::UNPROCESSABLE_ENTITY => {
                "Unsupported resource operation or invalid reference"
            }
            StatusCode::GATEWAY_TIMEOUT => "Resource provider timed out",
            _ => "Resource provider unavailable",
        },
    )
}
fn invalid() -> ApiError {
    error(StatusCode::UNPROCESSABLE_ENTITY)
}
fn missing() -> ApiError {
    error(StatusCode::NOT_FOUND)
}

pub(super) fn connected(uri: &str) -> bool {
    uri.split_once("://").is_some_and(|(scheme, _)| {
        !matches!(
            scheme,
            "file"
                | "console"
                | "mail"
                | "memory"
                | "galaris"
                | "document"
                | "data"
                | "chat"
                | "http"
                | "https"
        )
    })
}

pub(crate) async fn test_saved_connection(state: &AppState, id: i32) -> Option<bool> {
    let mut db = state.pool.acquire().await.ok()?;
    let (agent, code, values) = crate::app::connection::runtime::file_diagnostic(&mut db, id)
        .await.ok()??;
    let client = accounts::active_transport(
        &mut db, values?, agent, id, &code, state.encryption.as_deref(),
    ).await.ok()?;
    drop(db);
    Some(match client {
        Some(dav) => dav.browse("", true).await.is_ok(),
        _ => false,
    })
}

struct Account<'a> {
    rights: MetadataAccess,
    agent: i32,
    reference: &'a str,
    scheme: &'a str,
    path: &'a str,
    binding: MediaBinding,
    started: chrono::DateTime<chrono::Utc>,
    client: Transport,
}

fn locator(reference: &str) -> Result<(&str, &str)> {
    let (scheme, path) = reference.split_once("://").ok_or_else(invalid)?;
    if reference.len() > 4096 || path.contains('\\') || uri::relative_path(path).is_none() {
        return Err(invalid());
    }
    Ok((scheme, path))
}

async fn open<'a>(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    reference: &'a str,
) -> Result<Account<'a>> {
    open_with_access(state, actor, agent, reference, MetadataAccess::Browser).await
}
async fn open_with_access<'a>(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    reference: &'a str,
    rights: MetadataAccess,
) -> Result<Account<'a>> {
    let target = locator(reference)?;
    let db = access::for_agent(state, actor, &HeaderMap::new(), agent, rights.grants()).await?;
    open_authorized(state, db, agent, reference, rights, target).await
}

async fn open_authorized<'a>(
    state: &AppState,
    mut db: Transaction<'static, Postgres>,
    agent: i32,
    reference: &'a str,
    rights: MetadataAccess,
    (scheme, path): (&'a str, &'a str),
) -> Result<Account<'a>> {
    let (binding, client) = accounts::bound_account(
        &mut db, agent, reference, None, state.encryption.as_deref(),
    )
    .await?
    .ok_or_else(missing)?;
    db.commit().await?;
    Ok(Account {
        rights,
        agent,
        reference,
        scheme,
        path,
        binding,
        started: chrono::Utc::now(),
        client,
    })
}
impl Account<'_> {
    async fn finish(&self, state: &AppState, actor: &Actor, result: &Value) -> Result<()> {
        let mut db = access::for_agent(
            state, actor, &HeaderMap::new(), self.agent, self.rights.grants(),
        ).await?;
        let current = accounts::binding(&mut db, self.agent, self.reference).await?.ok_or_else(missing)?;
        if current != self.binding {
            return Err(missing());
        }
        use super::observations::{Browser, Observation};
        Observation {
            agent: self.agent,
            connection: current.connection_id,
            stamp: &current.stamp,
            started: self.started,
        }
        .record(&mut db, Browser::Connected(self.reference), result)
        .await?;
        db.commit().await?;
        Ok(())
    }
    fn descriptor(&self, entry: &Entry) -> Value {
        connected_descriptor(self.scheme, entry)
    }
}

pub(super) fn connected_descriptor(scheme: &str, entry: &Entry) -> Value {
    let name = entry
        .path
        .rsplit('/')
        .next()
        .filter(|v| !v.is_empty())
        .unwrap_or(scheme);
    let suffix = if entry.directory && !entry.path.is_empty() {
        "/"
    } else {
        ""
    };
    let capabilities: &[&str] = if !entry.directory {
        &[
            "append", "copy", "delete", "edit", "info", "move", "rename", "read", "write",
        ]
    } else if entry.path.is_empty() {
        &["create", "info", "list", "search"]
    } else {
        &[
            "create", "info", "list", "search", "move", "rename", "delete",
        ]
    };
    let capabilities: Vec<_> = capabilities.iter().copied()
        .filter(|op| entry.capabilities.contains(op)).collect();
    json!({"uri":format!("{}://{}{suffix}",scheme,uri::encode(&entry.path,b"/!$&'()*+,;=@:")),
        "name":name,"entry_name":name,"capabilities":capabilities,"size":entry.size,
        "is_collection":entry.directory,"media_type":if entry.directory {"inode/directory"}else{&entry.mime},
        "modified_at":entry.modified,"etag":entry.etag,"checksum":null,"revision":null,
        "lock_version":null,"metadata":{},"indexing_status":"excluded"})
}

pub(super) async fn info(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    rights: MetadataAccess,
) -> Result<Json<Value>> {
    let account = open_with_access(state, actor, agent, uri, rights).await?;
    let result = account.client.info(account.scheme, account.path).await.map_err(error)?;
    account.finish(state, actor, &result).await?;
    Ok(Json(result))
}

#[derive(Serialize, Deserialize, Default)]
struct Frame {
    path: String,
    offset: usize,
    fingerprint: String,
}

pub(super) async fn entries(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    limit: usize,
    cursor: Option<&str>,
) -> Result<Json<Value>> {
    page(state, actor, agent, uri, limit, cursor, None).await
}
pub(super) async fn search(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    query: &str,
    cursor: Option<&str>,
) -> Result<Json<Value>> {
    if query.trim().is_empty() || query.chars().count() > 500 {
        return Err(invalid());
    }
    page(state, actor, agent, uri, 50, cursor, Some(query.trim())).await
}
async fn page(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    reference: &str,
    limit: usize,
    cursor: Option<&str>,
    query: Option<&str>,
) -> Result<Json<Value>> {
    if !(1..=500).contains(&limit) || cursor.is_some_and(|c| c.len() > 8192) {
        return Err(invalid());
    }
    let account = open(state, actor, agent, reference).await?;
    let result = connected_page(&account.client, agent, account.binding.connection_id, reference,
        limit, cursor, query, query.is_some(), None, std::convert::identity).await?;
    account.finish(state, actor, &result).await?;
    Ok(Json(result))
}

pub(super) async fn connected_page(
    client: &Transport, agent: i32, connection: i32, reference: &str,
    limit: usize, cursor: Option<&str>, query: Option<&str>, recursive: bool,
    byte_limit: Option<usize>, project: impl Fn(Value) -> Value,
) -> Result<Value> {
    let (scheme, path) = locator(reference)?;

    let scope = hex::encode(Sha256::digest(
        json!([agent, connection, reference, query]).to_string(),
    ));
    let mut frames = if let Some(cursor) = cursor {
        let (prior, stack): (String, Vec<Frame>) =
            serde_json::from_slice(&URL_SAFE.decode(cursor).map_err(|_| invalid())?)
                .map_err(|_| invalid())?;
        if prior != scope
            || stack.is_empty()
            || stack.len() > 64
            || stack[0].path != path
            || (!recursive && stack.len() > 1)
            || stack.windows(2).any(|p| {
                p[1].path.rsplit_once('/').map_or("", |v| v.0) != p[0].path.trim_end_matches('/')
            })
        {
            return Err(invalid());
        }
        stack
    } else {
        vec![Frame {
            path: path.into(),
            ..Default::default()
        }]
    };
    let needle = query.map(str::to_lowercase);
    let mut rows = Vec::new();
    let mut bytes = 0usize;
    let traversal = async {
        for _ in 0..64 {
            let Some(frame) = frames.last_mut() else {
                break;
            };
            let children = client.browse(&frame.path, true).await.map_err(error)?;
            let mut hash = Sha256::new();
            for entry in &children {
                hash.update(json!([entry.path, entry.directory, entry.etag]).to_string());
            }
            let fingerprint = hex::encode(hash.finalize());
            if (!frame.fingerprint.is_empty() && frame.fingerprint != fingerprint)
                || frame.offset > children.len()
            {
                return Err(error(StatusCode::CONFLICT));
            }
            frame.fingerprint = fingerprint;
            let mut descend = None;
            while let Some(entry) = children.get(frame.offset) {
                frame.offset += 1;
                let descriptor = project(connected_descriptor(scheme, entry));
                let matched = needle.as_ref().is_none_or(|needle|
                    descriptor["name"].as_str().unwrap_or_default().to_lowercase().contains(needle)
                );
                if matched && let Some(max) = byte_limit {
                    let cost = descriptor.to_string().len() + 128;
                    if bytes + cost > max {
                        if rows.is_empty() {return Err(invalid())}
                        frame.offset -= 1;
                        return Ok(());
                    }
                    bytes += cost;
                }
                if needle.is_some() {
                    if matched {
                        rows.push(json!({"resource":descriptor,"score":null,"excerpt":"","retrieval_sources":[],"source_refs":[],"passages":[],"conflicts":[]}));
                    }
                    if recursive && entry.directory {
                        descend = Some(uri::encode(&entry.path, b"/!$&'()*+,;=@:"));
                        break;
                    }
                } else {
                    rows.push(descriptor);
                }
                if rows.len() == limit {
                    break;
                }
            }
            if let Some(path) = descend {
                if frames.len() >= 64 {
                    return Err(invalid());
                }
                frames.push(Frame {
                    path,
                    ..Default::default()
                });
            } else if frame.offset == children.len() {
                frames.pop();
            }
            if rows.len() == limit {
                break;
            }
        }
        Ok(())
    };
    tokio::time::timeout(std::time::Duration::from_secs(120), traversal)
        .await
        .map_err(|_| error(StatusCode::GATEWAY_TIMEOUT))??;
    let next = if frames.is_empty() {
        None
    } else {
        let encoded = URL_SAFE.encode(serde_json::to_vec(&(scope, frames)).map_err(|_| invalid())?);
        if encoded.len() > 8192 {
            return Err(invalid());
        }
        Some(encoded)
    };
    let result = if let Some(query) = query {
        json!({"uri":reference,"hits":rows,"query":query,"mode":"name","degraded":false,"candidate_window_exhausted":false,"truncated":next.is_some(),"next_cursor":next,"indexing_status":"excluded"})
    } else {
        json!({"uri":reference,"entries":rows,"ancestors":[],"truncated":next.is_some(),"next_cursor":next,"indexing_status":"excluded"})
    };
    Ok(result)
}

pub(super) async fn content(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    reference: &str,
    preview: bool,
    headers: &HeaderMap,
) -> Result<Response> {
    const MAX: u64 = 512 * 1024 * 1024;
    let account = open(state, actor, agent, reference).await?;
    if account.path.is_empty() || account.path.ends_with('/') {
        return Err(invalid());
    }
    let response = match &account.client {
        Transport::Samba(client) => {
            return samba_content(state, actor, &account, client, preview, headers).await;
        }
        Transport::Plugin(files) => files.open(account.path).await,
        Transport::Nextcloud(dav) => dav.open(account.path).await,
        Transport::Affine(blobs) => blobs.open(account.path).await,
    }
    .ok_or_else(missing)?;
    let path = uri::relative_path(account.path).ok_or_else(invalid)?;
    let name = path.rsplit('/').next().ok_or_else(invalid)?;
    let size = response.content_length();
    if size.is_some_and(|n| n > MAX) {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Resource exceeds the size limit",
        ));
    }
    let raw = mime_guess::from_path(name)
        .first_raw()
        .unwrap_or("application/octet-stream");
    let (media, disposition) = wire::presentation(raw, preview);
    let mut reply = Response::builder()
        .header(header::CONTENT_TYPE, media)
        .header(
            header::CONTENT_DISPOSITION,
            format!("{disposition}; filename*=UTF-8''{}", uri::encode(name, b"")),
        )
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'",
        )
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    let (start, length) = if let Some(size) = size {
        reply = reply.header(header::ACCEPT_RANGES, "bytes");
        if let Some(range) = headers.get(header::RANGE) {
            let Some((first, len)) = range.to_str().ok().and_then(|r| wire::parse_range(r, size))
            else {
                return wire::unsatisfiable(size);
            };
            reply = reply.status(StatusCode::PARTIAL_CONTENT).header(
                header::CONTENT_RANGE,
                format!("bytes {first}-{}/{}", first + len - 1, size),
            );
            (first, len)
        } else {
            (0, size)
        }
    } else {
        (0, MAX)
    };
    if size.is_some() {
        reply = reply.header(header::CONTENT_LENGTH, length);
    }
    account
        .finish(
            state,
            actor,
            &json!({"uri":reference,"name":name,"media_type":raw,"size":size,"metadata":{}}),
        )
        .await?;
    let stream = futures_util::stream::try_unfold(
        (response, start, length),
        move |(mut response, mut skip, mut left)| async move {
            while left > 0 || size.is_none() {
                let Some(chunk) = response.chunk().await.map_err(std::io::Error::other)? else {
                    if size.is_some() && left > 0 {
                        return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
                    }
                    break;
                };
                let n = chunk.len() as u64;
                if skip >= n {
                    skip -= n;
                    continue;
                }
                if size.is_none() && n > left {
                    return Err(std::io::Error::other("Resource exceeds the size limit"));
                }
                let used = left.min(n - skip);
                left -= used;
                return Ok(Some((
                    chunk.slice(skip as usize..(skip + used) as usize),
                    (response, 0, left),
                )));
            }
            Ok(None)
        },
    );
    reply
        .body(Body::from_stream(stream))
        .map_err(|_| ApiError::internal())
}

async fn samba_content(
    state: &AppState,
    actor: &Actor,
    account: &Account<'_>,
    client: &crate::bridge::samba::Client,
    preview: bool,
    headers: &HeaderMap,
) -> Result<Response> {
    let entry = client
        .browse(account.path, false)
        .await
        .map_err(error)?
        .pop()
        .ok_or_else(missing)?;
    if entry.directory {
        return Err(invalid());
    }
    let (offset, length, partial) = match headers.get(header::RANGE) {
        None => (0, entry.size, false),
        Some(range) => match range
            .to_str()
            .ok()
            .and_then(|v| wire::parse_range(v, entry.size))
        {
            Some((start, len)) => (start, len, true),
            None => return wire::unsatisfiable(entry.size),
        },
    };
    if length > 512 * 1024 * 1024 {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Resource exceeds the size limit",
        ));
    }
    let data = if length == 0 {
        Body::empty()
    } else {
        client
            .playback(
                account.path,
                offset,
                length,
                entry.size,
                entry.etag.as_deref(),
            )
            .await
            .map_err(error)?
    };
    account
        .finish(state, actor, &account.descriptor(&entry))
        .await?;
    let name = entry.path.rsplit('/').next().ok_or_else(invalid)?;
    let (media, disposition) = wire::presentation(&entry.mime, preview);
    let mut result = Response::builder()
        .header(header::CONTENT_TYPE, media)
        .header(
            header::CONTENT_DISPOSITION,
            format!("{disposition}; filename*=UTF-8''{}", uri::encode(name, b"")),
        )
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, length)
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'",
        )
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if partial {
        result = result.status(StatusCode::PARTIAL_CONTENT).header(
            header::CONTENT_RANGE,
            format!("bytes {offset}-{}/{}", offset + length - 1, entry.size),
        );
    }
    result.body(data).map_err(|_| ApiError::internal())
}

// Rebind the account and lock the editor's authority immediately before a
// provider-side operation. The destination can only be one sibling name.
pub(super) async fn mutate(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    reference: &str,
    name: Option<&str>,
    recursive: bool,
) -> Result<Json<Value>> {
    let edit = access::for_agent(state, actor, &HeaderMap::new(), agent, &["FILE_EDIT"]).await?;
    let name = name
        .map(|v| crate::core::storage::display_name(v).ok_or_else(invalid))
        .transpose()?;
    let account = open_authorized(
        state, edit, agent, reference, MetadataAccess::Browser, locator(reference)?,
    ).await?;
    if account.path.trim_matches('/').is_empty() {
        return Err(missing());
    }
    let entry = account
        .client
        .browse(account.path, false)
        .await
        .map_err(error)?
        .pop()
        .ok_or_else(missing)?;
    if entry.path.is_empty()
        || entry.path != uri::relative_path(account.path).ok_or_else(invalid)?
    {
        return Err(missing());
    }
    if name.is_none() && recursive != entry.directory {
        return Err(invalid());
    }
    let source = account.descriptor(&entry)["uri"].clone();
    let target = name.as_ref().map(|n| {
        let path = entry
            .path
            .rsplit_once('/')
            .map_or_else(|| n.clone(), |(parent, _)| format!("{parent}/{n}"));
        let suffix = if entry.directory { "/" } else { "" };
        format!(
            "{}://{}{suffix}",
            account.scheme,
            uri::encode(&path, b"/!$&'()*+,;=@:")
        )
    });
    // The source and destination both have to resolve to the original
    // account after locking it. Only then may the provider apply the change.
    let (mut db, grants) = access::for_agent_with_grants(
        state, actor, &HeaderMap::new(), agent, MetadataAccess::Browser.grants(), &[],
    ).await?;
    let current = &account.binding;
    if !grants.contains("FILE_EDIT")
        || !accounts::writable(&mut db, agent, current, reference, target.as_deref()).await?
    {
        return Err(missing());
    }
    account.client.mutate(&entry, name.as_deref()).await.map_err(error)?;

    let result = match target {
        Some(uri) => {
            json!({"indexing_status":"excluded","source_uri":source,"uri":uri,"size":entry.size,"moved":true})
        }
        None => {
            json!({"indexing_status":"excluded","uri":source,"operation":"delete","state":"deleted","size":entry.size})
        }
    };
    Ok(Json(
        super::observations::finish_mutation(
            db,
            agent,
            current.connection_id,
            Some(&current.stamp),
            account.started,
            recursive,
            result,
        )
        .await,
    ))
}
