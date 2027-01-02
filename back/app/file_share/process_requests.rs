//! Resolve Process inputs with the same authority as an interactive read.
use crate::app::process::capabilities::{CapabilityError, files::*};
use crate::core::http::ApiError;
use serde_json::{Value, json};

pub(crate) fn subscribe() {
    super::process_attachments::subscribe();
    DELIVERY.subscribe(|(tx, agent)| Box::pin(async move {
        crate::app::file_share::providers::services::native_capabilities::file_delivery_access(tx, agent).await?;
        Ok(())
    })).expect("unique file delivery responder");
    ATTACHMENTS.subscribe(|(tx, room, agent, user, refs)| Box::pin(async move {
        Ok(super::chat_attachments(tx, room, agent, user, refs).await?)
    })).expect("unique attachment responder");
    INPUTS.subscribe(|(tx, room, agent, user, refs)| Box::pin(async move {
        Ok(super::input_sources(tx, room, agent, user, refs).await?)
    })).expect("unique input responder");
    INSPECT.subscribe(|(state, actor, agent, uri)| Box::pin(super::can_inspect_source(state, actor, agent, uri)))
        .expect("unique source visibility responder");
    CHECK.subscribe(|(tx, agent, uri, expected, observation)| Box::pin(async move {
        crate::app::file_share::providers::services::native_capabilities::file_delivery_access(tx, agent).await?;
        if observation && super::resource_directory::handles(uri) {
            super::resource_directory::authorize_observation(tx, agent, &[uri], false).await?;
            return Ok(true);
        }
        #[cfg(target_os = "linux")]
        if let Some(id) = super::managed::file_id(uri) {
            let digest = super::managed::owned_digest(tx, agent, id).await.map_err(|_| CapabilityError::Storage)?;
            return Ok(digest.is_some_and(|actual| expected.is_none_or(|hash| hash.as_str() == Some(actual.as_str()))));
        }
        if !super::resource_directory::handles(uri) { return Ok(false); }
        let args = serde_json::Map::from_iter([("uri".into(), json!(uri))]);
        let info = Box::pin(super::resource_directory::read(tx, agent, "file_info", args)).await?;
        Ok(info["uri"] == uri && info["capabilities"].as_array().is_some_and(|caps| caps.iter().any(|c| c == "read"))
            && expected.is_none_or(|hash| hash == &info["checksum"]))
    })).expect("unique file source responder");
    #[cfg(target_os = "linux")]
    subscribe_downloads();
}

#[cfg(target_os = "linux")]
fn subscribe_downloads() {
    use super::managed;
    METADATA.subscribe(|(db, agent, refs, admission)| Box::pin(async move {
        let mut files = Vec::new();
        for uri in refs {
            let id = if admission { managed::file_id(&uri.to_ascii_lowercase()) } else { managed::file_id(uri) };
            if let Some(id) = id {
                files.push((uri, id));
            } else if admission && (!uri.contains("://") || uri.contains('\0') || uri.to_ascii_lowercase().starts_with("file://")) {
                return Err(ApiError::new(axum::http::StatusCode::UNPROCESSABLE_ENTITY, "Invalid file resource URI"));
            }
        }
        let ids = files.iter().map(|(_, id)| *id).collect::<Vec<_>>();
        let rows = super::managed_metadata(db, agent, &ids).await?;
        let mut result = std::collections::BTreeMap::new();
        for (uri, id) in files {
            if let Some((name, media, size)) = rows.get(&id) {
                result.insert(uri.to_owned(), Metadata { uri: format!("file://{id}"), name: name.clone(), media: media.clone(), size: *size });
            } else if admission {
                return Err(ApiError::new(axum::http::StatusCode::FORBIDDEN, "Managed file unavailable"));
            }
        }
        Ok(result)
    })).expect("unique metadata responder");
    VERIFY.subscribe(|(tx, agent, refs)| Box::pin(async move {
        let mut ids = Vec::new();
        for (uri, external) in refs {
            match (managed::file_id(uri), external) {
                (Some(id), false) => ids.push(id),
                (None, true) if !uri.is_empty() => (),
                _ => return Ok(false),
            }
        }
        if ids.is_empty() { return Ok(true); }
        let Some(root) = crate::core::storage::configured_file_root() else { return Ok(false); };
        match super::verified_manifests(tx, &root, agent, &ids).await {
            Ok(rows) => Ok(ids.iter().all(|id| rows.contains_key(id))),
            Err(error) if error.status().is_client_error() => Ok(false),
            Err(error) => Err(error),
        }
    })).expect("unique verification responder");
    OPEN.subscribe(|(tx, root, agent, uri)| Box::pin(async move {
        let Some(id) = managed::file_id(uri) else { return Ok(None); };
        let row = super::open_managed_file(tx, root, agent, id).await?;
        Ok(Some(Download { file: row.file, size: row.size, sha256: row.sha256 }))
    })).expect("unique file open responder");
    DESCRIBE.subscribe(|(state, actor, agent, uri)| Box::pin(async move {
        super::process_descriptor(state, actor, agent, uri).await.map(normalize)
    })).expect("unique descriptor responder");
    FETCH.subscribe(|(state, actor, agent, uri)| Box::pin(async move {
        let (info, response) = super::process_source(state, actor, agent, uri).await?;
        Ok((normalize(info), response))
    })).expect("unique source responder");
    RESOURCE.subscribe(|(tx, agent, uri, preview, headers)| Box::pin(super::agent_resource(tx, agent, uri, preview, headers)))
        .expect("unique variable resource responder");
    THUMBNAIL.subscribe(|(snapshot, load)| Box::pin(super::resource_thumbnail(snapshot, load)))
        .expect("unique thumbnail responder");
}

#[cfg(target_os = "linux")]
fn normalize(mut info: Value) -> Value {
    if let Some(media) = info.get_mut("media_type") {
        *media = json!(media.as_str().and_then(super::managed::usable_media_type));
    }
    info
}
