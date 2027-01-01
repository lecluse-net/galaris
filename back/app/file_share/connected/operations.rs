//! Translate the shared file operations at the transport boundary.
use super::Transport;
use crate::{
    app::file_share::browser,
    app::file_share::locator::Entry,
};
use axum::http::StatusCode;
use serde_json::Value;

type Result<T> = std::result::Result<T, StatusCode>;
const MISSING: StatusCode = StatusCode::NOT_FOUND;
const TOO_LARGE: StatusCode = StatusCode::PAYLOAD_TOO_LARGE;

impl Transport {
    /// Some providers expose a named upload collection without a listing.
    /// Its capabilities describe addressing, not a remote existence check.
    pub(in crate::app::file_share) fn named_collection(&self, path: &str) -> Option<String> {
        match self {
            Self::Affine(_) => crate::bridge::affine::Blobs::collection(path),
            _ => None,
        }
    }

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
        if let Some(name) = self.named_collection(path) {
            return Ok(serde_json::json!({
                "uri":format!("{scheme}://{}/", path.trim_end_matches('/')),
                "name":name,"entry_name":name,"is_collection":true,"capabilities":["create"],
                "media_type":"inode/directory","size":0,"metadata":{},"indexing_status":"excluded",
                "etag":null,"modified_at":null,"revision":null,"checksum":null,"lock_version":null
            }));
        }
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
            #[cfg(webdav)]
            Self::WebDav(client) => client.open(path).await,
            Self::Plugin(client) => client.open(path).await,
            Self::Affine(client) => client.open(path).await,
            Self::Samba(client) => {
                let item = client.browse(path, false).await?.pop().ok_or(MISSING)?;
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
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| MISSING)? {
            if bytes.try_reserve(chunk.len()).is_err() {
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
            #[cfg(webdav)]
            Self::WebDav(client) => client.mutate(&entry.path, entry.directory, entry.etag.as_deref(), name).await,
            Self::Samba(client) => client.mutate(&entry.path, entry.directory, entry.etag.as_deref(), name).await,
            _ => Err(StatusCode::METHOD_NOT_ALLOWED),
        }
    }

    pub(in crate::app::file_share) async fn put(
        &self,
        encoded: &str,
        path: &str,
        content: Vec<u8>,
        expected: Option<&str>,
    ) -> Result<(Option<String>, Option<String>)> {
        match self {
            #[cfg(webdav)]
            Self::WebDav(client) => client
                .put(path, content, expected)
                .await
                .map(|tag| (tag, None)),
            Self::Samba(client) => client
                .put(path, content, expected)
                .await
                .map(|tag| (tag, None)),
            Self::Affine(client) if expected.is_none() => client
                .upload(encoded, content)
                .await
                .map(|created| (None, Some(created))),
            _ => Err(StatusCode::METHOD_NOT_ALLOWED),
        }
    }
}
