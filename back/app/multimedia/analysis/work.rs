//! Limit replays to the same manager, active accounts, source bytes,
//! selected model, private memory and (for STT) published output.
use super::*;
use crate::{
    app::{agent::execution::media::WorkSource, memory::media_analysis},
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
        let access = self.access(tx, agent).await?;
        let (service, connection, owner) = access.source;
        let rights: &[&str] = if self == Self::Transcribe {
            &["FILE_EDIT"]
        } else {
            &["FILE_ACCESS", "FILE_EDIT"]
        };
        // The live media grant already pins these file rights across all
        // assignments. A Work with a selected role additionally needs that role.
        if storage::configured_file_root().is_none()
            || owner != requester
            || (role.is_some() && !authorize::lock_any(tx, owner, role, rights)
                .await
                .map_err(|_| STORAGE)?)
        {
            return Err(DENIED);
        }
        Ok((
            service,
            connection,
            Sha256::digest(json!([agent, requester, role, access.files]).to_string()).into(),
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
        let mut proof = json!({"key":cache.key(),"digest":hex::encode(Sha256::digest(body.as_bytes())),
            "binding":hex::encode(Sha256::digest(json!(self.model).to_string()))});
        if self.op == Read::Transcribe && self.long.is_some() {
            let text = super::summary::transcript_body(&self.source.name, &self.rendered)?;
            proof["delivery"] = json!([text.len(), hex::encode(Sha256::digest(text))]);
        }
        Ok(proof)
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
        let (_, _, owner) = self.access(tx, agent).await?.source;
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
        for uri in [
            Some(uri),
            args.get("subtitles_uri")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty()),
        ]
        .into_iter()
        .flatten()
        {
            let source = Source::lock(tx, agent, uri, self).await?;
            // The manifest is locked above. Storage enforces the current
            // size limit and verifies the bytes against that exact digest.
            source.bytes(tx).await?;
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
                let row: Vec<Value> = serde_json::from_str(&cached).map_err(|_| DENIED)?;
                let root = storage::configured_file_root().ok_or(DENIED)?;
                if row.len() > 1 {
                    let (size, digest, media) = managed::verified_owned(
                        tx,
                        &root,
                        agent,
                        managed::file_id(uri).ok_or(DENIED)?,
                    )
                    .await
                    .map_err(|_| DENIED)?;
                    return if media == "text/plain" && proof["delivery"] == json!([size, digest]) {
                        Ok(())
                    } else {
                        Err(DENIED)
                    };
                }
                let text = super::summary::transcript_body("", &row)?;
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
