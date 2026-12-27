//! Translate the shared file operations at the transport boundary.
use super::Transport;
use crate::{
    app::file_share::{archive_read, browser},
    bridge::file_locator::Entry,
};
use axum::http::StatusCode;
use serde_json::Value;

type Result<T> = std::result::Result<T, StatusCode>;
const MISSING: StatusCode = StatusCode::NOT_FOUND;
const TOO_LARGE: StatusCode = StatusCode::PAYLOAD_TOO_LARGE;

impl Transport {
    /// A content-addressed upload leaves the source blob intact. All
    /// in-place replacements still require an exact live version.
    pub(in crate::app::file_share) fn write_version(
        &self,
        etag: Option<&str>,
    ) -> Result<Option<String>> {
        match self {
            Self::Affine(_) => Ok(None),
            _ => etag
                .map(|version| Some(version.to_owned()))
                .ok_or(StatusCode::CONFLICT),
        }
    }

    pub(in crate::app::file_share) async fn info(&self, scheme: &str, path: &str) -> Result<Value> {
        #[cfg(target_os = "linux")]
        if let Self::Affine(blobs) = self {
            return browser::playback::affine_descriptor(
                blobs,
                path,
                &format!("{scheme}://{path}"),
            )
            .await
            .map_err(|_| MISSING);
        }
        let entry = self.browse(path, false).await?.pop().ok_or(MISSING)?;
        Ok(browser::connected_descriptor(scheme, &entry))
    }

    pub(in crate::app::file_share) async fn read_bytes(
        &self,
        path: &str,
    ) -> Result<(String, Option<String>, Vec<u8>)> {
        let mut response = match self {
            Self::Nextcloud(client) => client.open(path).await,
            Self::Plugin(client) => client.open(path).await,
            Self::Affine(client) => client.open(path).await,
            Self::Samba(client) => {
                let item = client.browse(path, false).await?.pop().ok_or(MISSING)?;
                if item.size > archive_read::page_limits(&item.mime).1 {
                    return Err(TOO_LARGE);
                }
                let bytes = client.read(path, 0, item.size).await?;
                let after = client.browse(path, false).await?.pop().ok_or(MISSING)?;
                if after.etag != item.etag {
                    return Err(StatusCode::CONFLICT);
                }
                return Ok((item.mime, item.etag, bytes));
            }
        }
        .ok_or(MISSING)?;
        let header = |name| {
            response
                .headers()
                .get::<&str>(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        let mime = header("content-type").unwrap_or_else(|| "application/octet-stream".into());
        let etag = header("etag");
        let (_, limit) = archive_read::page_limits(&mime);
        if response.content_length().is_some_and(|n| n > limit) {
            return Err(TOO_LARGE);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| MISSING)? {
            if bytes.len() + chunk.len() > limit as usize {
                return Err(TOO_LARGE);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok((mime, etag, bytes))
    }

    pub(in crate::app::file_share) async fn mutate(
        &self,
        entry: &Entry,
        name: Option<&str>,
    ) -> Result<()> {
        match self {
            Self::Nextcloud(client) => client.mutate(entry, name).await,
            Self::Samba(client) => client.mutate(entry, name).await,
            _ => Err(StatusCode::METHOD_NOT_ALLOWED),
        }
    }

    pub(in crate::app::file_share) async fn put(
        &self,
        path: &str,
        content: Vec<u8>,
        expected: Option<&str>,
    ) -> Result<Option<String>> {
        match self {
            Self::Nextcloud(client) => client.put(path, content, expected).await,
            Self::Samba(client) => client.put(path, content, expected).await,
            _ => Err(StatusCode::METHOD_NOT_ALLOWED),
        }
    }
}
