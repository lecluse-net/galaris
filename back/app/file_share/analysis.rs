//! Same scalar-option fingerprint as Python's resource_analysis. This is
//! a cache identity; callers must retain the live Service permit as well.
use crate::app::{
    inference::contracts::InferenceError,
    file_share::providers::memory::{media_analysis, topic_projection::ProjectionError},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
const DENY: InferenceError = InferenceError::Forbidden;
type Tx<'a> = Transaction<'a, Postgres>;

/// Resolve non-file images through the same provider as file_info and file_read.
pub(crate) async fn inline_image(
    tx: &mut Tx<'_>, agent: i32, uri: &str,
) -> Result<Option<(String, &'static str, Vec<u8>)>, InferenceError> {
    super::agent_directory::avatar_bytes(tx, agent, uri).await
}

pub(crate) struct Analysis {
    agent: i32,
    uri: String,
    key: String,
    operation: String,
    name: String,
    media: String,
    digest: String,
    sources: Value,
    dependency: Option<(String, String, String)>,
}
impl Analysis {
    pub(crate) fn new(
        agent: i32,
        operation: &str,
        uri: &str,
        name: &str,
        media: &str,
        sha256: &str,
        options: &[Value],
    ) -> Result<Self, InferenceError> {
        Self::with_dependency(agent, operation, uri, name, media, sha256, options, None)
    }

    pub(crate) fn with_dependency(
        agent: i32,
        operation: &str,
        uri: &str,
        name: &str,
        media: &str,
        sha256: &str,
        options: &[Value],
        dependency: Option<(&str, &str, &str)>,
    ) -> Result<Self, InferenceError> {
        let primary = uri;
        if !matches!(
            operation,
            "image_read" | "audio_listen" | "audio_transcribe" | "audio_summary" | "video_read" | "video_transcript"
        ) || !sha256
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
            || sha256.len() != 64
            || options
                .iter()
                .any(|o| !matches!(o, Value::Null | Value::Number(_) | Value::String(_)))
        {
            return Err(DENY);
        }
        let options = options
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let mut sources = json!({(uri):sha256});
        let mut extra = String::new();
        // The same immutable file may fill two roles. Verify it once while
        // retaining both roles in the operation key.
        let dependency = if let Some((uri, other_media, digest)) = dependency {
            if digest.len() != 64 || !digest.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(DENY);
            }
            extra = format!(
                ", [{}, {}, {}]",
                json!(uri),
                json!(other_media),
                json!(digest)
            );
            sources[uri] = json!(digest);
            if uri == primary {
                if other_media != media || digest != sha256 {
                    return Err(DENY);
                }
                None
            } else {
                Some((uri.into(), other_media.into(), digest.into()))
            }
        } else {
            None
        };
        let raw = format!(
            "[1, {agent}, {}, [[{}, {}, {}]{extra}], [{options}]]",
            json!(operation),
            json!(uri),
            json!(media),
            json!(sha256)
        );
        Ok(Self {
            agent,
            uri: uri.into(),
            key: hex::encode(Sha256::digest(raw)),
            operation: operation.into(),
            name: name.into(),
            media: media.into(),
            digest: sha256.into(),
            sources,
            dependency,
        })
    }
    pub(crate) fn key(&self) -> &str {
        &self.key
    }
    pub(crate) async fn read(&self, tx: &mut Tx<'_>) -> Result<Option<String>, InferenceError> {
        let root = crate::core::storage::configured_file_root().ok_or(DENY)?;
        let mut inputs = vec![(&self.uri, &self.media, &self.digest)];
        if let Some((uri, media, digest)) = &self.dependency {
            inputs.push((uri, media, digest));
        }
        let ids: Vec<_> = inputs.iter().filter_map(|(uri, ..)| super::managed::file_id(uri)).collect();
        let files = super::verified_manifests(tx, &root, self.agent, &ids).await.map_err(|_| DENY)?;
        for (uri, media, digest) in inputs {
            if let Some(id) = super::managed::file_id(uri) {
                let (_, stored_media, _, hash) = files.get(&id).ok_or(DENY)?;
                if hash != digest || stored_media != media {
                    return Err(DENY);
                }
            } else if self.operation == "image_read"
                && let Some((_, mime, bytes)) = inline_image(tx, self.agent, uri).await?
            {
                if mime != media.as_str() || hex::encode(Sha256::digest(bytes)) != *digest {
                    return Err(DENY);
                }
            } else {
                let (_, file) = super::managed::conversion_source(tx, &root, self.agent, uri)
                    .await
                    .map_err(|_| DENY)?;
                if file.sha256 != *digest || file.media_type != *media {
                    return Err(DENY);
                }
            }
        }
        media_analysis::read(tx, self.agent, &self.key, &self.operation, &self.sources)
            .await
            .map_err(|_| InferenceError::Storage)
    }
    pub(crate) async fn save(
        &self,
        tx: &mut Tx<'_>,
        result: &str,
        text: Option<&str>,
    ) -> Result<(), InferenceError> {
        let lock = u64::from_str_radix(&self.key[..16], 16).map_err(|_| DENY)? as i64;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(lock)
            .execute(&mut **tx)
            .await
            .map_err(|_| InferenceError::Storage)?;
        // A concurrent analysis may already have published a usable answer.
        // Keep the first stored result and let this call deliver its own.
        if self.read(tx).await?.is_some() {
            return Ok(());
        }
        let metadata = json!({"runtime":"internal","sources":self.sources,"operation":self.operation,"result":result});
        let title = format!("{} · {}", self.name, self.operation);
        media_analysis::publish(
            tx,
            self.agent,
            &self.key,
            &title,
            text.unwrap_or(result),
            metadata,
        )
        .await
        .map_err(|e| match e {
            ProjectionError::Conflict => DENY,
            ProjectionError::Storage(_) => InferenceError::Storage,
        })
    }
}
