//! File browser bound to one explicitly selected personal connection.
use super::{
    browser::connected_descriptor,
    connected::{Transport, load_bound},
    console_browser::uri,
};
use crate::{
    app::connection::resources::{Reader, require, unavailable},
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
};
use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/connections/{id}/files",
        get(browse).patch(rename).delete(remove),
    )
}

#[derive(Deserialize)]
struct Request {
    #[serde(default)]
    path: String,
    #[serde(default)]
    download: bool,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
}
fn invalid() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid file request")
}
fn external(status: StatusCode) -> ApiError {
    ApiError::new(status, "File unavailable")
}

fn targets(path: &str, folder: bool) -> Vec<(&'static str, String)> {
    let mut keys = vec![("file_folder", "/".to_owned())];
    for (pos, _) in path.match_indices('/') {
        keys.push(("file_folder", path[..pos].to_owned()));
    }
    if !path.is_empty() {
        keys.push((if folder { "file_folder" } else { "file" }, path.to_owned()));
    }
    keys
}
fn canonical(path: &str) -> Result<String, ApiError> {
    let value = uri::relative_path(path).ok_or_else(invalid)?;
    Ok(if value == "." { String::new() } else { value })
}
async fn binding(
    db: &mut PgConnection,
    reader: Reader,
    id: i32,
    path: &str,
    folder: bool,
    write: bool,
) -> Result<(String, Vec<u8>), ApiError> {
    require(db, reader, id, &targets(path, folder), write).await?;
    sqlx::query_as("SELECT s.code,sha256(convert_to(jsonb_build_array(s.file_share_config,s.global_params,s.connection_schema,
        (SELECT jsonb_object_agg(param_name,param_value) FROM connection_params WHERE connection_id=c.id))::text,'UTF8'))
        FROM connections c JOIN services s ON s.id=c.service_id WHERE c.id=$1 AND c.active
        AND s.file_share_config->>'service' IN ('nextcloud','samba') FOR SHARE OF s")
        .bind(id).fetch_optional(db).await?.ok_or_else(unavailable)
}
async fn download(
    client: Transport,
    entry: &crate::bridge::nextcloud::Entry,
    encoded: &str,
) -> Result<Body, ApiError> {
    let body = match client {
        Transport::Nextcloud(dav) => {
            let response = dav.open(encoded).await.ok_or_else(unavailable)?;
            if response.content_length() != Some(entry.size) {
                return Err(external(StatusCode::CONFLICT));
            }
            Body::from_stream(futures_util::stream::try_unfold(
                response,
                |mut response| async move {
                    Ok::<_, reqwest::Error>(response.chunk().await?.map(|chunk| (chunk, response)))
                },
            ))
        }
        Transport::Samba(smb) => {
            if entry.size == 0 {
                Body::empty()
            } else {
                smb.playback(encoded, 0, entry.size, entry.size, entry.etag.as_deref())
                    .await
                    .map_err(external)?
            }
        }
        _ => return Err(unavailable()),
    };
    Ok(body)
}
async fn browse(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(q): Query<Request>,
) -> Result<Response, ApiError> {
    let rights = &["FILE_ACCESS", "FILE_EDIT"];
    authorize::require_any(&state.pool, &actor, &headers, rights).await?;
    let limit = q.limit.unwrap_or(50);
    if !(1..=500).contains(&limit) {
        return Err(invalid());
    }
    let path = canonical(&q.path)?;
    let encoded = uri::encode(&path, b"/");
    let mut tx = state.pool.begin().await?;
    let proof = binding(
        &mut tx,
        Reader::User(actor.user.id),
        id,
        &path,
        !q.download,
        false,
    )
    .await?;
    let client = load_bound(
        &mut tx,
        None,
        id,
        &proof.0,
        state.encryption.as_deref(),
        false,
    )
    .await?
    .ok_or_else(unavailable)?;
    tx.commit().await?;
    let mut rows = client
        .browse(&encoded, !q.download)
        .await
        .map_err(external)?;
    let result = if q.download {
        let entry = rows
            .pop()
            .filter(|e| !e.directory && e.path == path)
            .ok_or_else(unavailable)?;
        if entry.size > 512 * 1024 * 1024 {
            return Err(external(StatusCode::PAYLOAD_TOO_LARGE));
        }
        let body = download(client, &entry, &encoded).await?;
        let name = path.rsplit('/').next().ok_or_else(invalid)?;
        Response::builder()
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(
                header::CONTENT_DISPOSITION,
                format!("attachment; filename*=UTF-8''{}", uri::encode(name, b"")),
            )
            .header(header::CONTENT_LENGTH, entry.size)
            .header(header::CACHE_CONTROL, "private, no-store")
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .body(body)
            .map_err(|_| invalid())?
    } else {
        let total = rows.len();
        let items: Vec<_> = rows
            .iter()
            .skip(q.offset)
            .take(limit)
            .map(|row| {
                let mut item = connected_descriptor(&proof.0, row);
                item["uri"] = json!(resource(&proof.0, id, &row.path, row.directory));
                item["locator"] = json!(row.path);
                item["capabilities"] = if row.directory {
                    json!(["list"])
                } else {
                    json!(["read"])
                };
                item
            })
            .collect();
        Json(json!({"connection_id":id,"items":items,"total":total})).into_response()
    };
    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, &headers, rights).await?;
    if proof
        != binding(
            &mut tx,
            Reader::User(actor.user.id),
            id,
            &path,
            !q.download,
            false,
        )
        .await?
    {
        return Err(unavailable());
    }
    tx.commit().await?;
    Ok(result)
}

#[derive(Deserialize)]
struct Delete {
    path: String,
}
async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(input): Query<Delete>,
) -> Result<StatusCode, ApiError> {
    let path = canonical(&input.path)?;
    if path.is_empty() {
        return Err(invalid());
    }
    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, &headers, &["FILE_EDIT"]).await?;
    let (code, _) = binding(&mut tx, Reader::User(actor.user.id), id, &path, false, true).await?;
    let client = load_bound(&mut tx, None, id, &code, state.encryption.as_deref(), false)
        .await?
        .ok_or_else(unavailable)?;
    let entry = client
        .browse(&uri::encode(&path, b"/"), false)
        .await
        .map_err(external)?
        .pop()
        .filter(|e| e.path == path && !e.directory)
        .ok_or_else(unavailable)?;
    match client {
        Transport::Nextcloud(dav) => dav.mutate(&entry, None).await,
        Transport::Samba(smb) => smb.mutate(&entry, None).await,
        _ => return Err(unavailable()),
    }
    .map_err(external)?;
    crate::app::connection::resources::forget(&mut tx, id, "file", &path).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Rename {
    path: String,
    name: String,
}
async fn rename(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(input): Json<Rename>,
) -> Result<StatusCode, ApiError> {
    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, &headers, &["FILE_EDIT"]).await?;
    let name = crate::core::storage::display_name(&input.name).ok_or_else(invalid)?;
    let path = canonical(&input.path)?;
    if path.is_empty() || name.contains(['/', '\\']) || matches!(name.as_str(), "." | "..") {
        return Err(invalid());
    }
    let parent = path.rsplit_once('/').map_or("", |p| p.0);
    let (code, _) = binding(&mut tx, Reader::User(actor.user.id), id, parent, true, true).await?;
    let client = load_bound(&mut tx, None, id, &code, state.encryption.as_deref(), false)
        .await?
        .ok_or_else(unavailable)?;
    let entry = client
        .browse(&uri::encode(&path, b"/"), false)
        .await
        .map_err(external)?
        .pop()
        .filter(|e| e.path == path)
        .ok_or_else(unavailable)?;
    match client {
        Transport::Nextcloud(dav) => dav.mutate(&entry, Some(&name)).await,
        Transport::Samba(smb) => smb.mutate(&entry, Some(&name)).await,
        _ => return Err(unavailable()),
    }
    .map_err(external)?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[test]
fn personal_workspace_folder_shares_use_complete_path_components() {
    let keys = targets("Sales/Orders/A.pdf", false);
    assert!(keys.contains(&("file_folder", "Sales".into())));
    assert!(!keys.contains(&("file_folder", "Sale".into())));
    assert!(!keys.contains(&("file", "Sales".into())));
    assert!(canonical("Sales/%2E%2E/Private").is_err());
}

pub(crate) fn resource(code: &str, id: i32, path: &str, folder: bool) -> String {
    let suffix = if folder && !path.is_empty() { "/" } else { "" };
    format!(
        "{code}://account/{id}/files/{}{suffix}",
        uri::encode(path, b"/")
    )
}

#[derive(serde::Serialize)]
pub(super) struct Selection {
    id: i32,
    code: String,
    stamp: Vec<u8>,
    path: String,
    folder: bool,
}

impl Selection {
    pub(super) async fn admit(
        db: &mut PgConnection,
        agent: i32,
        url: &str,
    ) -> Result<Self, ApiError> {
        let (code, tail) = url.split_once("://account/").ok_or_else(invalid)?;
        let (number, raw) = tail.split_once("/files/").ok_or_else(invalid)?;
        let id = number.parse::<i32>().map_err(|_| invalid())?;
        let path = canonical(raw)?;
        let folder = url.ends_with('/');
        if resource(code, id, &path, folder) != url {
            return Err(invalid());
        }
        let (service, stamp) = binding(db, Reader::Agent(agent), id, &path, folder, false).await?;
        if code != service {
            return Err(unavailable());
        }
        Ok(Self {
            id,
            code: service,
            stamp,
            path,
            folder,
        })
    }
    pub(super) async fn read(
        &self,
        state: &AppState,
        agent: i32,
        info: bool,
        offset: usize,
        count: usize,
    ) -> Result<Value, ApiError> {
        let mut tx = state.pool.begin().await?;
        let proof = binding(
            &mut tx,
            Reader::Agent(agent),
            self.id,
            &self.path,
            self.folder,
            false,
        )
        .await?;
        if self.code != proof.0 || self.stamp != proof.1 {
            return Err(unavailable());
        }
        let client = load_bound(
            &mut tx,
            None,
            self.id,
            &self.code,
            state.encryption.as_deref(),
            false,
        )
        .await?
        .ok_or_else(unavailable)?;
        tx.commit().await?;
        let encoded = uri::encode(&self.path, b"/");
        let mut items = client
            .browse(&encoded, self.folder)
            .await
            .map_err(external)?;
        let url = resource(&self.code, self.id, &self.path, self.folder);
        if self.folder {
            if !info {
                return Err(invalid());
            }
            let children = items
                .iter()
                .take(500)
                .map(|row| resource(&self.code, self.id, &row.path, row.directory))
                .collect::<Vec<_>>();
            return Ok(
                json!({"uri":url,"is_collection":true,"children":children,"total":items.len()}),
            );
        }
        let entry = items
            .pop()
            .filter(|row| row.path == self.path && !row.directory)
            .ok_or_else(unavailable)?;
        if info {
            return Ok(
                json!({"uri":url,"is_collection":false,"media_type":entry.mime,"size":entry.size,"etag":entry.etag}),
            );
        }
        let text = entry.mime.starts_with("text/")
            || matches!(entry.mime.as_str(), "application/json" | "application/xml");
        let limit = if text { 16 << 20 } else { 1 << 20 };
        if entry.size > limit {
            return Err(invalid());
        }
        let bytes = axum::body::to_bytes(download(client, &entry, &encoded).await?, limit as usize)
            .await
            .map_err(|_| unavailable())?;
        if bytes.len() as u64 != entry.size {
            return Err(unavailable());
        }
        super::archive_read::page(&url, &entry.mime, &bytes, text, offset, count)
            .map_err(|_| invalid())
    }
}
