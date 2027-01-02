//! PDF inspection on bytes already authorized by File Share.
use crate::core::events::{Reply, Request};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub(crate) enum Error {
    InvalidPdf,
    Unavailable,
}

type Count = for<'a> fn(&'a [u8]) -> Reply<'a, Result<u32, Error>>;
type Extract = for<'a> fn((Vec<u8>, &'a CancellationToken)) -> Reply<'a, Result<Vec<String>, Error>>;

pub(crate) static COUNT: Request<Count> = Request::new("file_share.pdf_page_count");
pub(crate) static EXTRACT: Request<Extract> = Request::new("file_share.pdf_extract_text");

pub(super) async fn page_count(bytes: &[u8]) -> Result<u32, Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    COUNT.emit(bytes).await.map_err(|_| Error::Unavailable)?
}

pub(super) async fn extract_text(
    bytes: Vec<u8>,
    cancel: &CancellationToken,
) -> Result<Vec<String>, Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    EXTRACT.emit((bytes, cancel)).await.map_err(|_| Error::Unavailable)?
}
