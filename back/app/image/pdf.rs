//! Physical PDF page → immutable PNG, through the authorized File Share facade.
//! The MCP adapter supplies a live Multimedia permit through the Authority port.

use std::{fmt, path::Path};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use tokio::io::AsyncReadExt;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::app::file_share::{
    ManagedDownload, lock_operation_memos,
    managed::{self, ManagedError},
    open_managed_file, read_operation_memo, store_conversion_memo,
};

pub(crate) mod approval;
mod render;
pub(crate) use render::extract_text;

const MAX_PDF: u64 = 64_000_000;
const MAX_PNG: usize = 32_000_000;
const PNG_MIME: &str = "image/png";
static ACTIVE_RENDERERS: Semaphore = Semaphore::const_new(2);
#[cfg(test)]
pub(crate) async fn occupy_renderers() -> tokio::sync::SemaphorePermit<'static> {
    ACTIVE_RENDERERS.acquire_many(2).await.unwrap()
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Error {
    InvalidPage,
    PageOutsideDocument(u32),
    InvalidPdf,
    OutputTooLarge,
    Unavailable,
    Denied,
    ChangedSource,
    UnsupportedResource,
    Cancelled,
    Timeout,
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPage => out.write_str("Use a positive physical page number"),
            Self::PageOutsideDocument(pages) => {
                write!(out, "Select a physical page between 1 and {pages}")
            }
            Self::InvalidPdf => out.write_str("The source could not be rendered as a PDF"),
            Self::OutputTooLarge => out.write_str("Rendered image exceeds the 32 MB limit"),
            Self::Unavailable => out.write_str("The authorized image resource is unavailable"),
            Self::Denied => out.write_str("Multimedia conversion is not authorized"),
            Self::ChangedSource => out.write_str("The PDF changed before publication"),
            Self::UnsupportedResource => {
                out.write_str("Use a readable File Share PDF and the file:// collection")
            }
            Self::Cancelled => out.write_str("PDF conversion was cancelled"),
            Self::Timeout => out.write_str("PDF conversion exceeded its time budget"),
        }
    }
}

impl std::error::Error for Error {}

impl From<ManagedError> for Error {
    fn from(_: ManagedError) -> Self {
        Self::Unavailable
    }
}

impl From<sqlx::Error> for Error {
    fn from(_: sqlx::Error) -> Self {
        Self::Unavailable
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Context<'a> {
    pub agent_id: i32,
    pub runtime: &'a str,
    pub work_id: Option<Uuid>,
}

#[derive(Clone, Copy)]
pub(crate) struct Request<'a> {
    pub source: &'a str,
    pub destination: &'a str,
    pub page: u32,
}

/// The caller owns the tool receipt/approval and Work lease. It must revalidate
/// them in the provided transaction, including locks needed for publication.
pub(crate) trait Authority {
    async fn revalidate(
        &self,
        db: &mut Transaction<'_, Postgres>,
        context: Context<'_>,
        request: Request<'_>,
    ) -> Result<bool, sqlx::Error>;
    /// Persist the authorization receipt atomically with publication or cache reuse.
    async fn record(
        &self,
        _tx: &mut Transaction<'_, Postgres>,
        _receipt: &Receipt,
    ) -> Result<(), Error> {
        Ok(())
    }
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct Receipt {
    pub uri: String,
    pub source_uri: String,
    pub media_type: String,
    pub size: usize,
    pub page: u32,
    pub page_count: u32,
    pub width: u32,
    pub height: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reused: bool,
}

#[derive(Deserialize, Serialize)]
struct Memo {
    receipt: Receipt,
    checksum: String,
}

#[derive(PartialEq, Eq)]
struct Source {
    name: String,
    media_type: String,
    size: u64,
    digest: String,
}

impl From<&ManagedDownload> for Source {
    fn from(file: &ManagedDownload) -> Self {
        Self {
            name: file.name.clone(),
            media_type: file.media_type.clone(),
            size: file.size,
            digest: file.sha256.clone(),
        }
    }
}

/// The existing Python compatibility key for this operation. json.dumps uses
/// UTF-8 strings and adds a space after commas and colons in containers.
fn operation_key(context: Context<'_>, request: Request<'_>, source: &Source) -> String {
    fn string(value: &str) -> String {
        serde_json::Value::String(value.to_owned()).to_string()
    }
    let encoded = format!(
        r#"[{}, {}, "pdf-page/v1", [{}, {}, {}, {}, {}, {{"page": {}}}]]"#,
        string(context.runtime),
        string(
            &context
                .work_id
                .map_or_else(|| "None".to_owned(), |id| id.to_string())
        ),
        string(request.source),
        string(&source.digest),
        string(&source.name),
        string(&source.media_type),
        string(request.destination),
        request.page,
    );
    hex::encode(Sha256::digest(encoded))
}

async fn cached(
    db: &mut Transaction<'_, Postgres>,
    root: &Path,
    context: Context<'_>,
    request: Request<'_>,
    key: &str,
) -> Result<Option<Receipt>, Error> {
    let Some(value) = read_operation_memo(db, context.agent_id, key).await? else {
        return Ok(None);
    };
    let Ok(Memo {
        mut receipt,
        checksum,
    }) = serde_json::from_value(value)
    else {
        return Ok(None);
    };
    let Some(id) = managed::file_id(&receipt.uri) else {
        return Ok(None);
    };
    let mut digest = [0; 32];
    if receipt.source_uri != request.source
        || receipt.page != request.page
        || receipt.page_count < receipt.page
        || receipt.media_type != PNG_MIME
        || receipt.size == 0
        || receipt.size > MAX_PNG
        || !(1..=3000).contains(&receipt.width)
        || !(1..=3000).contains(&receipt.height)
        || hex::decode_to_slice(checksum, &mut digest).is_err()
    {
        return Ok(None);
    }
    if !managed::prove_owned(
        db,
        root,
        context.agent_id,
        id,
        receipt.size,
        digest,
        PNG_MIME,
    )
    .await?
    {
        return Ok(None);
    }
    receipt.reused = true;
    Ok(Some(receipt))
}

async fn source_in<A: Authority>(
    db: &mut Transaction<'_, Postgres>,
    root: &Path,
    auth: &A,
    context: Context<'_>,
    request: Request<'_>,
    id: Uuid,
) -> Result<ManagedDownload, Error> {
    if !auth.revalidate(db, context, request).await? {
        return Err(Error::Denied);
    }
    let file = open_managed_file(db, root, context.agent_id, id).await.map_err(|_| Error::Unavailable)?;
    if file.size == 0 || file.size > MAX_PDF {
        return Err(Error::InvalidPdf);
    }
    Ok(file)
}

/// Native managed-file slice. Other canonical providers need their File Share
/// adapters before this tool can advertise them; raw host paths are never valid.
pub(crate) async fn convert_owned_pdf<A: Authority>(
    pool: &PgPool,
    root: &Path,
    auth: &A,
    context: Context<'_>,
    request: Request<'_>,
    cancel: &CancellationToken,
) -> Result<Receipt, Error> {
    if request.page == 0 || request.page > i32::MAX as u32 {
        return Err(Error::InvalidPage);
    }
    let id = managed::file_id(request.source).ok_or(Error::UnsupportedResource)?;
    if request.destination != "file://" {
        return Err(Error::UnsupportedResource);
    }
    let _slot = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(Error::Cancelled),
        slot = ACTIVE_RENDERERS.acquire() => slot.map_err(|_| Error::Unavailable)?,
    };
    let mut read = pool.begin().await?;
    let file = source_in(&mut read, root, auth, context, request, id).await?;
    let source = Source::from(&file);
    read.commit().await?;

    let mut bytes = Vec::new();
    let mut limited = file.file.take(source.size + 1);
    tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(Error::Cancelled),
        result = limited.read_to_end(&mut bytes) => {
            result.map_err(|_| Error::Unavailable)?;
        }
    }
    if bytes.len() as u64 != source.size || hex::encode(Sha256::digest(&bytes)) != source.digest {
        return Err(Error::ChangedSource);
    }
    let key = operation_key(context, request, &source);
    let mut lookup = pool.begin().await?;
    let current = source_in(&mut lookup, root, auth, context, request, id).await?;
    if Source::from(&current) != source {
        return Err(Error::ChangedSource);
    }
    let cached_result = cached(&mut lookup, root, context, request, &key).await?;
    if let Some(receipt) = &cached_result {
        auth.record(&mut lookup, receipt).await?;
    }
    lookup.commit().await?;
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    if let Some(receipt) = cached_result {
        return Ok(receipt);
    }

    let rendered = render::page(bytes, request.page, cancel).await?;
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let checksum = hex::encode(Sha256::digest(&rendered.png));
    let size = rendered.png.len();
    let mut write = pool.begin().await?;
    lock_operation_memos(&mut write, context.agent_id).await?;
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    // The operation lock may have waited while another publisher was active.
    // Prove the current authority and source again after that wait.
    let current = source_in(&mut write, root, auth, context, request, id).await?;
    if Source::from(&current) != source {
        return Err(Error::ChangedSource);
    }
    // Both concurrent callers may have rendered, but the second may only
    // reuse the verified receipt published by the first.
    if let Some(receipt) = cached(&mut write, root, context, request, &key).await? {
        auth.record(&mut write, &receipt).await?;
        write.commit().await?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        return Ok(receipt);
    }
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let uri = managed::create(
        &mut write,
        root,
        managed::Create {
            id: Uuid::new_v4(),
            agent_id: context.agent_id,
            name: &format!("pdf-page-{}.png", request.page),
            media_type: PNG_MIME,
            content: rendered.png,
        },
    )
    .await?;
    let memo = Memo {
        receipt: Receipt {
            uri,
            source_uri: request.source.to_owned(),
            media_type: PNG_MIME.to_owned(),
            size,
            page: request.page,
            page_count: rendered.pages,
            width: rendered.width,
            height: rendered.height,
            reused: false,
        },
        checksum,
    };
    store_conversion_memo(
        &mut write,
        context.agent_id,
        &key,
        serde_json::to_value(&memo).map_err(|_| Error::Unavailable)?,
    )
    .await?;
    auth.record(&mut write, &memo.receipt).await?;
    write.commit().await?;
    Ok(memo.receipt)
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::physical_pages;
