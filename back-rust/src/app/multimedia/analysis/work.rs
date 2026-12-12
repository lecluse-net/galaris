//! Limit replays to the same manager, active accounts, source bytes,
//! selected model, private memory and (for STT) published output.
use super::*;
use crate::{
    app::{llm::store::specialist::avatar::WorkSource, memory::media_analysis},
    core::authorize,
};

impl Read {
    pub(crate) async fn work_access(
        self,
        tx: &mut Tx<'_>,
        agent: i32,
        requester: i32,
        role: Option<i32>,
    ) -> Result<(i32, i32, [u8; 32])> {
        let (service, connection, owner) = self.access(tx, agent).await?;
        let rights: &[&str] = if self == Self::Transcribe {
            &["FILE_EDIT"]
        } else {
            &["FILE_ACCESS", "FILE_EDIT"]
        };
        if storage::configured_file_root().is_none()
            || owner != requester
            || !authorize::lock_any(tx, owner, role, rights)
                .await
                .map_err(|_| STORAGE)?
        {
            return Err(DENIED);
        }
        let file = caps::file_delivery_access(tx, agent).await?;
        Ok((
            service,
            connection,
            Sha256::digest(json!([agent, requester, role, file]).to_string()).into(),
        ))
    }
}

impl Plan {
    pub(crate) fn for_work(mut self, source: WorkSource) -> Self {
        self.source_work = Some(source);
        self
    }
    pub(crate) async fn proof(&self, tx: &mut Tx<'_>) -> Result<Value> {
        let cache = self.analysis()?;
        let body = cache.read(tx).await?.ok_or(DENIED)?;
        Ok(
            json!({"key":cache.key(),"digest":hex::encode(Sha256::digest(body.as_bytes())),"binding":hex::encode(Sha256::digest(json!(self.model).to_string()))}),
        )
    }
}

impl Read {
    pub(crate) async fn verify(
        self,
        tx: &mut Tx<'_>,
        agent: i32,
        args: &serde_json::Map<String, Value>,
        receipt: &Value,
        proof: &Value,
        key: Option<&Encryption>,
    ) -> Result<()> {
        let (_, _, owner) = self.access(tx, agent).await?;
        let current = specialist::select_in(tx, key, agent, Some(owner), self.specialty(), None)
            .await
            .map_err(|_| DENIED)?;
        if hex::encode(Sha256::digest(json!(current.binding).to_string())) != proof["binding"] {
            return Err(DENIED);
        }
        let uri = args
            .get(if matches!(self, Self::Image | Self::Transcribe) {
                "file"
            } else {
                "uri"
            })
            .and_then(Value::as_str)
            .ok_or(DENIED)?;
        let mut sources = json!({});
        for (uri, limit) in [
            (Some(uri), 32_000_000),
            (
                args.get("subtitles_uri")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty()),
                1_000_000,
            ),
        ] {
            let Some(uri) = uri else { continue };
            let source = Source::lock(tx, agent, uri, limit).await?;
            let bytes = source.bytes(tx).await?;
            if hex::encode(Sha256::digest(bytes)) != source.sha {
                return Err(DENIED);
            }
            sources[uri] = json!(source.sha);
        }
        let cached = media_analysis::read(
            tx,
            agent,
            proof["key"].as_str().ok_or(DENIED)?,
            self.tool().name,
            &sources,
        )
        .await
        .map_err(|_| STORAGE)?
        .ok_or(DENIED)?;
        if proof["digest"] != hex::encode(Sha256::digest(&cached)) {
            return Err(DENIED);
        }
        match self {
            Self::Image if *receipt == cached => Ok(()),
            Self::Audio | Self::Video if receipt["analysis"] == cached => Ok(()),
            Self::Transcribe => {
                let uri = receipt
                    .as_str()
                    .and_then(|v| v.split_whitespace().last())
                    .ok_or(DENIED)?;
                let row: Value = serde_json::from_str(&cached).map_err(|_| DENIED)?;
                let text = row[0]["transcript"].as_str().ok_or(DENIED)?.trim();
                let root = storage::configured_file_root().ok_or(DENIED)?;
                if managed::prove_owned(
                    tx,
                    &root,
                    agent,
                    managed::file_id(uri).ok_or(DENIED)?,
                    text.len(),
                    Sha256::digest(text).into(),
                    "text/plain",
                )
                .await
                .map_err(|_| DENIED)?
                {
                    Ok(())
                } else {
                    Err(DENIED)
                }
            }
            _ => Err(DENIED),
        }
    }
}
