//! Same scalar-option fingerprint as Python's resource_analysis. This is
//! a cache identity; callers must retain the live Service permit as well.
use crate::app::{
    harness::contracts::InferenceError,
    memory::{media_analysis, topic_projection::ProjectionError},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
const DENY: InferenceError = InferenceError::Forbidden;
type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) struct Analysis {
    agent: i32,
    id: Uuid,
    key: String,
    operation: String,
    name: String,
    media: String,
    digest: String,
    sources: Value,
    dependency: Option<(Uuid, String, String)>,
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
        let id = super::managed::file_id(uri).ok_or(DENY)?;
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
        let dependency = if let Some((uri, media, digest)) = dependency {
            let other = super::managed::file_id(uri)
                .filter(|other| *other != id)
                .ok_or(DENY)?;
            if digest.len() != 64 || !digest.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(DENY);
            }
            extra = format!(", [{}, {}, {}]", json!(uri), json!(media), json!(digest));
            sources[uri] = json!(digest);
            Some((other, media.into(), digest.into()))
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
            id,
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
        let mut ids = vec![self.id];
        if let Some((id, _, _)) = &self.dependency {
            ids.push(*id);
        }
        let files = super::verified_manifests(tx, &root, self.agent, &ids).await.map_err(|_| DENY)?;
        let (name, media, _, digest) = files.get(&self.id).ok_or(DENY)?;
        if digest != &self.digest || media != &self.media || name != &self.name {
            return Err(DENY);
        }
        if let Some((id, expected_media, expected_hash)) = &self.dependency {
            let (_, media, _, digest) = files.get(id).ok_or(DENY)?;
            if digest != expected_hash || media != expected_media {
                return Err(DENY);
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
        if let Some(first) = self.read(tx).await? {
            return if first == result { Ok(()) } else { Err(DENY) };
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
