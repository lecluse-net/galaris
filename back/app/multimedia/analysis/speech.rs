//! Bounded speech segments. Longer sources require an explicit prefix.
use super::*;
use crate::app::file_share::{lock_operation_memos, read_operation_memo, store_conversion_memo};
pub(super) const LIMIT: f64 = crate::app::audio::normalization::TRANSCRIPTION_CHUNK_SECONDS as f64;
const RATE: f64 = 32_000.;
pub(super) fn schema() -> Value {
    json!({"additionalProperties":false,"properties":{"file":{"type":"string"},"destination":{"default":"","type":"string"},"language":{"default":"","type":"string"},"minutes":{"anyOf":[{"exclusiveMinimum":0,"type":"number"},{"type":"null"}],"default":null,"description":"Transcribe only the first N minutes; decimals allowed. Omit for the entire source."}},"required":["file"],"type":"object"})
}

pub(super) struct Speech {
    limit: Option<f64>,
    pub(super) french: bool,
    duration: f64,
}
impl Speech {
    pub(super) fn new(args: &Value, french: bool) -> Result<Self> {
        let limit = match &args["minutes"] {
            Value::Null => None,
            n => Some(
                n.as_f64()
                    .map(|m| m * 60.)
                    .filter(|n| *n > 0. && *n <= 2. * LIMIT)
                    .ok_or(INVALID)?,
            ),
        };
        let lang = args["language"].as_str().unwrap_or_default();
        if args["destination"] != "file://"
            || lang.len() > 32
            || !lang
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return Err(INVALID);
        }
        Ok(Self {
            limit,
            french,
            duration: 0.,
        })
    }

    pub(super) fn options(&self, language: &str) -> Vec<Value> {
        vec![json!(language), json!(self.limit)]
    }

    pub(super) async fn decode(
        &mut self,
        bytes: Vec<u8>,
    ) -> Result<std::collections::VecDeque<Segment>> {
        let prefix = self.limit.unwrap_or(2. * LIMIT + 1.);
        let pcm = pcm(bytes, prefix, 2. * LIMIT).await?;
        self.duration = pcm.len() as f64 / 2. / RATE;
        encode_parts(pcm).await
    }
}

async fn pcm(bytes: Vec<u8>, prefix: f64, limit: f64) -> Result<Vec<u8>> {
    let seconds = prefix.to_string();
    let pcm = codec::decode(
        bytes,
        false,
        &[
            "-nostdin",
            "-xerror",
            "-threads",
            "1",
            "-i",
            "fd:",
            "-map",
            "0:a:0",
            "-vn",
            "-sn",
            "-dn",
            "-map_metadata",
            "-1",
            "-t",
            &seconds,
            "-ac",
            "1",
            "-ar",
            "32000",
            "-f",
            "s16le",
            "pipe:1",
        ],
        (limit * RATE * 2.) as usize,
    )
    .await?;
    if pcm.len() % 2 != 0 {
        return Err(INVALID);
    }
    Ok(pcm)
}

async fn encode(pcm: Vec<u8>) -> Result<Vec<u8>> {
    codec::decode(
        pcm,
        false,
        &[
            "-nostdin",
            "-xerror",
            "-threads",
            "1",
            "-f",
            "s16le",
            "-ar",
            "32000",
            "-ac",
            "1",
            "-i",
            "fd:",
            "-map_metadata",
            "-1",
            "-c:a",
            "libmp3lame",
            "-b:a",
            "96k",
            "-f",
            "mp3",
            "pipe:1",
        ],
        8_000_000,
    )
    .await
}

pub(super) struct Segment {
    pub start: f64,
    pub end: f64,
    pub bytes: Vec<u8>,
}

pub(super) async fn segments(input: Vec<u8>) -> Result<std::collections::VecDeque<Segment>> {
    let pcm = pcm(input, 1201., 1200.).await?;
    encode_parts(pcm).await
}

async fn encode_parts(pcm: Vec<u8>) -> Result<std::collections::VecDeque<Segment>> {
    let mut segments = std::collections::VecDeque::new();
    for (n, part) in pcm.chunks((LIMIT * RATE * 2.) as usize).enumerate() {
        let start = n as f64 * LIMIT;
        let end = start + part.len() as f64 / 2. / RATE;
        let bytes = encode(part.to_owned()).await?;
        segments.push_back(Segment { start, end, bytes });
    }
    Ok(segments)
}

impl Plan {
    pub(super) async fn transcribe(
        &mut self,
        tx: Tx<'static>,
        pool: PgPool,
        model: specialist::Model,
        cache: &Analysis,
        shutdown: CancellationToken,
    ) -> Result<analysis_transport::Analysis> {
        let duration = self.speech.as_ref().ok_or(DENIED)?.duration;
        if duration <= 0. || duration > LIMIT {
            return Err(INVALID);
        }
        let bytes = std::mem::take(&mut self.bytes);
        let (transcript, cost) = self
            .speech_call(tx, pool, model, cache.key(), shutdown, bytes)
            .await?;
        let text =
            json!([{"index":1,"start_seconds":0.0,"end_seconds":duration,"transcript":transcript}])
                .to_string();
        Ok(analysis_transport::Analysis { text, cost })
    }

    pub(super) async fn speech_call(
        &self,
        mut tx: Tx<'static>,
        pool: PgPool,
        model: specialist::Model,
        proof: &str,
        shutdown: CancellationToken,
        bytes: Vec<u8>,
    ) -> Result<(String, Option<f64>)> {
        let agent = self.agent;
        let specialty = Specialty::Transcription;
        let source_work = self.source_work;
        let call = journal::reserve_analysis(
            &mut tx,
            self.grant.2,
            agent,
            specialty,
            &model,
            proof,
            source_work,
        )
        .await
        .map_err(|_| DENIED)?;
        let lang = self.language.clone();
        tokio::spawn(async move {
            tx.commit().await.map_err(|_| STORAGE)?;
            let result = tokio::select! {
                _=shutdown.cancelled()=>Err(InferenceError::Cancelled),
                answer=model.transcribe(bytes,lang)=>answer,
            };
            let outcome = match &result {
                Ok((_, cost)) => journal::MediaOutcome::Completed(*cost),
                Err(InferenceError::Cancelled) => journal::MediaOutcome::Cancelled(None),
                _ => journal::MediaOutcome::Unknown,
            };
            let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
            journal::settle_analysis(&mut tx, call, agent, specialty, outcome, source_work)
                .await
                .map_err(|_| STORAGE)?;
            tx.commit().await.map_err(|_| STORAGE)?;
            result
        })
        .await
        .map_err(|_| STORAGE)?
    }

    pub(super) async fn publish_transcript(&self, tx: &mut Tx<'_>, reply: &str) -> Result<Value> {
        let state = self.speech.as_ref().ok_or(DENIED)?;
        let data: Vec<Value> = serde_json::from_str(reply).map_err(|_| INVALID)?;
        if self.long.is_some() {
            return self.publish_long(tx, &data).await;
        }
        let [segment] = data.as_slice() else {
            return Err(INVALID);
        };
        let body = segment["transcript"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(INVALID)?;
        let cache = self.analysis()?;
        cache.save(tx, reply, Some(body)).await?;
        let uri = self
            .publish_text(tx, &cache, body, "txt", "text/plain")
            .await?;
        let size = body.chars().count();
        Ok(Value::String(if state.french {
            format!("Transcription écrite ({size} caractères) : {uri}")
        } else {
            format!("Transcript written ({size} characters): {uri}")
        }))
    }

    pub(super) async fn publish_text(
        &self,
        tx: &mut Tx<'_>,
        cache: &Analysis,
        body: &str,
        extension: &str,
        media: &str,
    ) -> Result<String> {
        let root = storage::configured_file_root().ok_or(DENIED)?;
        let key = hex::encode(Sha256::digest(format!(
            "transcript/v1:{}:file://",
            cache.key()
        )));
        let hash: [u8; 32] = Sha256::digest(body.as_bytes()).into();
        lock_operation_memos(tx, self.agent)
            .await
            .map_err(|_| STORAGE)?;
        let uri = if let Some(row) = read_operation_memo(tx, self.agent, &key)
            .await
            .map_err(|_| STORAGE)?
        {
            let uri = row["uri"].as_str().ok_or(DENIED)?;
            let id = managed::file_id(uri).ok_or(DENIED)?;
            if !managed::prove_owned(tx, &root, self.agent, id, body.len(), hash, media)
                .await
                .map_err(|_| DENIED)?
            {
                return Err(DENIED);
            }
            uri.to_owned()
        } else {
            let path = std::path::Path::new(&self.source.name).with_extension(extension);
            let name = path.file_name().and_then(|v| v.to_str()).ok_or(INVALID)?;
            let uri = managed::create(
                tx,
                &root,
                managed::Create {
                    id: Uuid::new_v4(),
                    agent_id: self.agent,
                    name,
                    media_type: media,
                    content: body.as_bytes().to_vec(),
                },
            )
            .await
            .map_err(|_| STORAGE)?;
            store_conversion_memo(tx, self.agent, &key, json!({"uri":uri}))
                .await
                .map_err(|_| STORAGE)?;
            uri
        };
        Ok(uri)
    }
}
