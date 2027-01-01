//! File references remain opaque to the engine. Stream bodies stay on the
//! original request, including cancellation and conditional HTTP reads.
use super::{ApiError, CapabilityError, PgConnection, Reply, Request, Tx, Uuid, Value};
use crate::core::{http::AppState, user::Actor};
use axum::{http::HeaderMap, response::Response};
use std::collections::{BTreeMap, BTreeSet};

type InputReply<'a, T> = Reply<'a, Result<T, CapabilityError>>;
type FileReply<'a, T> = Reply<'a, Result<T, ApiError>>;
type References = BTreeMap<String, Value>;

pub static ATTACHMENTS: Request<
    for<'a,'t> fn((&'a mut Tx<'t>, Uuid, i32, i32, &'a [String])) -> InputReply<'a, Option<References>>,
> = Request::new("process.conversation_attachments_requested");
pub static INPUTS: Request<
    for<'a,'t> fn((&'a mut Tx<'t>, Uuid, i32, i32, BTreeSet<String>)) -> InputReply<'a, References>,
> = Request::new("process.input_sources_requested");
pub static INSPECT: Request<
    for<'a> fn((&'a AppState, &'a Actor, i32, &'a str)) -> Reply<'a, bool>,
> = Request::new("process.source_visibility_requested");
pub static CHECK: Request<
    for<'a,'t> fn((&'a mut Tx<'t>, i32, &'a str, Option<&'a Value>, bool)) -> InputReply<'a, bool>,
> = Request::new("process.file_source_check_requested");

pub struct Metadata {
    pub uri: String,
    pub name: String,
    pub media: String,
    pub size: u64,
}
pub static METADATA: Request<
    for<'a> fn((&'a mut PgConnection, i32, Vec<&'a str>, bool)) -> FileReply<'a, BTreeMap<String, Metadata>>,
> = Request::new("process.file_metadata_requested");
pub static VERIFY: Request<
    for<'a,'t> fn((&'a mut Tx<'t>, i32, Vec<(&'a str, bool)>)) -> FileReply<'a, bool>,
> = Request::new("process.file_verification_requested");
pub struct Download {
    pub file: tokio::fs::File,
    pub size: u64,
    pub sha256: String,
}
pub static OPEN: Request<
    for<'a,'t> fn((&'a mut Tx<'t>, &'a std::path::Path, i32, &'a str)) -> FileReply<'a, Option<Download>>,
> = Request::new("process.file_open_requested");

type Source<'a> = (&'a AppState, Option<&'a Actor>, i32, &'a str);
pub static DESCRIBE: Request<for<'a> fn(Source<'a>) -> FileReply<'a, Value>> =
    Request::new("process.file_description_requested");
pub static FETCH: Request<for<'a> fn(Source<'a>) -> FileReply<'a, (Value, Response)>> =
    Request::new("process.file_contents_requested");
pub static RESOURCE: Request<
    for<'a> fn((Tx<'static>, i32, &'a str, Option<bool>, &'a HeaderMap)) -> FileReply<'a, Response>,
> = Request::new("process.variable_resource_requested");
pub type Describe<'a> = Box<dyn Fn() -> FileReply<'a, Value> + Send + Sync + 'a>;
pub static THUMBNAIL: Request<
    for<'a> fn((Describe<'a>, FileReply<'a, Response>)) -> FileReply<'a, Response>,
> = Request::new("process.variable_thumbnail_requested");

pub static DELIVERY: Request<
    for<'a,'t> fn((&'a mut Tx<'t>, i32)) -> InputReply<'a, ()>,
> = Request::new("process.file_access_requested");

pub async fn delivery(tx: &mut Tx<'_>, agent: i32) -> Result<(), CapabilityError> {
    DELIVERY.emit((tx, agent)).await.map_err(|_| CapabilityError::Storage)?
}

pub struct Viewer {
    pub user: i32,
    pub global: bool,
    pub agent: Option<i32>,
    pub admin: bool,
    pub launchers: Option<Vec<i32>>,
}

#[derive(sqlx::FromRow)]
pub struct Stored {
    pub id: Uuid,
    pub name: String,
    pub media_type: String,
    pub size_bytes: i64,
    pub sha256: String,
}

#[derive(sqlx::FromRow)]
pub struct Attachment {
    pub id: Uuid,
    pub uri: String,
    pub name: String,
    pub media_type: String,
    pub size: i64,
    pub checksum: String,
    pub storage_key: String,
}

pub static STORED: Request<
    for<'a> fn((&'a mut PgConnection, Uuid, Viewer, Uuid, bool)) -> super::DbReply<'a, Option<Stored>>,
> = Request::new("process.stored_attachment_requested");
pub static MANIFEST: Request<
    for<'a> fn((&'a mut PgConnection, Uuid, Viewer)) -> super::DbReply<'a, Value>,
> = Request::new("process.attachment_manifest_requested");
pub static SELECT: Request<
    for<'a,'t> fn((&'a mut Tx<'t>, i32, Uuid, Option<&'a [Uuid]>, i64, i64, Option<Vec<i32>>))
        -> InputReply<'a, Vec<Attachment>>,
> = Request::new("process.attachment_page_requested");
pub static DIGESTS: Request<
    for<'a> fn((&'a mut PgConnection, Uuid, &'a BTreeSet<String>)) -> super::DbReply<'a, References>,
> = Request::new("process.attachment_digests_requested");
