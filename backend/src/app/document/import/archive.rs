use super::*;
use axum::body::Body;
use serde_json::json;
use std::{
    collections::HashSet,
    io::{Cursor, Read},
};
use zip::{CompressionMethod, ZipArchive, read::ZipReadOptions};

pub(super) async fn read(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    source: Reference,
    limit: usize,
) -> Result<Vec<u8>, ApiError> {
    if source.agent_id < 1 || source.uri.is_empty() || source.uri.chars().count() > 4096 {
        return Err(invalid("Invalid source resource."));
    }
    let missing = || ApiError::new(StatusCode::NOT_FOUND, "Source resource unavailable");
    #[cfg(target_os = "linux")]
    {
        use crate::{app::file_share, core::storage::configured_file_root};
        use sha2::{Digest, Sha256};
        use tokio::io::AsyncReadExt;
        let (file, size, sha256) = if let Some(path) = source.uri.strip_prefix("document://") {
            let (document, attachment) = path.split_once("/attachments/").ok_or_else(missing)?;
            let document = Uuid::parse_str(document).map_err(|_| missing())?;
            let attachment = Uuid::parse_str(attachment).map_err(|_| missing())?;
            let (mut tx, _, file, size, digest) = super::super::attachment_metadata::locked_open(
                state,
                actor,
                headers,
                document,
                attachment,
                Some(source.agent_id),
            )
            .await?;
            actor.lock_grant(&mut tx, headers, EDIT).await?;
            create::lock_managed_agent(&mut tx, actor, source.agent_id).await?;
            tx.commit().await?;
            (tokio::fs::File::from_std(file), size, digest)
        } else {
            let mut tx = state.pool.begin().await?;
            actor.lock_grant(&mut tx, headers, EDIT).await?;
            if !authorize::lock_any(
                &mut tx,
                actor.user.id,
                actor.role_id,
                &["FILE_ACCESS", "FILE_EDIT"],
            )
            .await?
            {
                return Err(missing());
            }
            create::lock_managed_agent(&mut tx, actor, source.agent_id).await?;
            let file = file_share::managed::file_id(&source.uri).ok_or_else(missing)?;
            let root = configured_file_root().ok_or_else(missing)?;
            // A file alias alone must not bypass the privileges of its source domain.
            let managed =
                file_share::open_owned_managed_file(&mut tx, &root, source.agent_id, file)
                    .await
                    .map_err(|err| match err {
                        file_share::managed::ManagedError::Database(cause) => ApiError::from(cause),
                        _ => missing(),
                    })?;
            tx.commit().await?;
            (managed.file, managed.size, managed.sha256)
        };
        if size > limit as u64 {
            return Err(too_large(limit));
        }
        let mut bytes = Vec::new();
        file.take(size.saturating_add(1))
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| missing())?;
        if bytes.len() as u64 != size || hex::encode(Sha256::digest(&bytes)) != sha256 {
            return Err(missing());
        }
        Ok(bytes)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (state, actor, headers, limit);
        Err(missing())
    }
}

pub(super) fn expand(bytes: Vec<u8>, limit: usize) -> Result<Response, ApiError> {
    let bad = || invalid("Invalid or unsupported ZIP archive");
    let unsafe_path = || invalid("ZIP archive contains an unsafe path or special file");
    let many = || invalid("Expanded ZIP exceeds the 2000-entry limit");
    if bytes.len() > limit {
        return Err(too_large(limit));
    }
    let mut zip = ZipArchive::new(Cursor::new(bytes)).map_err(|_| bad())?;
    if zip.len() > 2000 {
        return Err(many());
    }
    if zip.has_duplicate_names() || zip.has_overlapping_entries().map_err(|_| bad())? {
        return Err(bad());
    }
    let boundary = Uuid::new_v4().simple().to_string();
    let mut directories = HashSet::new();
    let mut paths = HashSet::new();
    let mut files = Vec::new();
    let mut chunks = Vec::new();
    let mut remaining = limit as u64;
    for index in 0..zip.len() {
        let file = zip
            .by_index_with_options(
                index,
                ZipReadOptions::new().enforce_header_consistency(true),
            )
            .map_err(|_| bad())?;
        let name = file.name().map_err(|_| bad())?.replace('\\', "/");
        let path = name.strip_suffix('/').unwrap_or(&name);
        let mode = (file.external_attributes() >> 16) & 0o170000;
        let parts: Vec<_> = path.split('/').take(33).collect();
        if parts.len() > 32
            || parts.iter().any(|s| matches!(*s, "" | "." | ".."))
            || parts[0].contains(':')
            || name.chars().any(|c| c.is_ascii_control())
            || !matches!(mode, 0 | 0o100000 | 0o040000)
            || mode == 0o040000 && !name.ends_with('/')
            || file.is_symlink()
            || file.encrypted()
            || !matches!(
                file.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            )
        {
            return Err(unsafe_path());
        }
        if !paths.insert(path.to_owned()) {
            return Err(invalid("ZIP archive contains duplicate paths"));
        }
        let folders = parts.len() - usize::from(!name.ends_with('/'));
        for i in 0..folders {
            if parts[i].trim() != parts[i] || parts[i].chars().count() > 100 {
                return Err(unsafe_path());
            }
            directories.insert(parts[..=i].join("/"));
            if directories.len() + files.len() > 2000 {
                return Err(many());
            }
        }
        if name.ends_with('/') {
            if file.size() != 0 {
                return Err(unsafe_path());
            }
            continue;
        }
        if directories.len() + files.len() >= 2000 {
            return Err(many());
        }
        let size = file.size();
        remaining = remaining
            .checked_sub(size)
            .ok_or_else(|| invalid("Expanded ZIP exceeds the configured resource quota"))?;
        let mut data = Vec::new();
        file.take(size.saturating_add(1))
            .read_to_end(&mut data)
            .map_err(|_| bad())?;
        if data.len() as u64 != size {
            return Err(bad());
        }
        let key = format!("entry{}", files.len());
        let mime = mime_guess::from_path(path)
            .first_raw()
            .unwrap_or("application/octet-stream");
        files.push(json!({"key":key,"path":path,"media_type":mime}));
        chunks.push(format!("\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"{key}\"; filename=\"{key}\"\r\nContent-Type: {mime}\r\n\r\n").into_bytes());
        chunks.push(data);
    }
    if files
        .iter()
        .any(|f| directories.contains(f["path"].as_str().unwrap_or_default()))
    {
        return Err(invalid(
            "ZIP archive has conflicting file and directory paths",
        ));
    }
    let mut directories: Vec<_> = directories.into_iter().collect();
    directories.sort_by(|a, b| {
        a.matches('/')
            .count()
            .cmp(&b.matches('/').count())
            .then_with(|| a.cmp(b))
    });
    let manifest = json!({"directories":directories,"files":files});
    chunks.insert(0,format!("--{boundary}\r\nContent-Disposition: form-data; name=\"manifest\"\r\nContent-Type: application/json\r\n\r\n{manifest}").into_bytes());
    chunks.push(format!("\r\n--{boundary}--\r\n").into_bytes());
    let stream =
        futures_util::stream::iter(chunks.into_iter().map(Ok::<_, std::convert::Infallible>));
    Response::builder()
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from_stream(stream))
        .map_err(|_| ApiError::internal())
}
