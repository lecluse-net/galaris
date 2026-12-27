//! Stream decoded samples into provider-sized segments until EOF or the requested prefix.
use super::*;
use axum::body::Bytes;
use crate::app::file_share::{lock_operation_memos, read_operation_memo, store_conversion_memo};
pub(super) const LIMIT: f64 = crate::app::audio::TRANSCRIPTION_CHUNK_SECONDS as f64;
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
                    .filter(|n| n.is_finite() && *n > 0.)
                    .ok_or(INVALID)?,
            ),
        };
        if !matches!(&args["destination"], Value::Null)
            && !matches!(args["destination"].as_str(), Some("" | "file://"))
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
        let segments = decode_segments(bytes.into(), self.limit).await?;
        self.duration = segments.back().ok_or(INVALID)?.end;
        Ok(segments)
    }
}

async fn decode_segments(
    input: Bytes,
    prefix: Option<f64>,
) -> Result<std::collections::VecDeque<Segment>> {
    use tokio::io::AsyncReadExt;

    let mut args = vec![
        "-nostdin",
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
    ];
    let seconds = prefix.map(|value| value.to_string());
    if let Some(value) = seconds.as_deref() {
        args.extend(["-t", value]);
    }
    args.extend(["-ac", "1", "-ar", "32000", "-f", "s16le", "pipe:1"]);
    let mut child = codec::start(input, false, &args).await?;
    let mut output = child.stdout.take().ok_or(STORAGE)?;
    let mut segments = std::collections::VecDeque::new();
    let chunk = (LIMIT * RATE * 2.) as u64;
    let mut start = 0.;
    loop {
        let mut data = Vec::new();
        (&mut output)
            .take(chunk)
            .read_to_end(&mut data)
            .await
            .map_err(|_| INVALID)?;
        if data.is_empty() {
            break;
        }
        if data.len() % 2 != 0 {
            return Err(INVALID);
        }
        let end = start + data.len() as f64 / (2. * RATE);
        let bytes = encode(data.into()).await?;
        segments.push_back(Segment { start, end, bytes });
        start = end;
    }
    if !child.wait().await.map_err(|_| STORAGE)?.success() {
        return Err(INVALID);
    }
    Ok(segments)
}

async fn encode(pcm: Bytes) -> Result<Vec<u8>> {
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
    )
    .await
}

pub(super) struct Segment {
    pub start: f64,
    pub end: f64,
    pub bytes: Vec<u8>,
}

pub(super) async fn segments(input: Bytes) -> Result<std::collections::VecDeque<Segment>> {
    decode_segments(input, None).await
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
        let call = media::Analysis::admit(
            &mut tx,
            self.grant.2,
            self.agent,
            Specialty::Transcription,
            &model,
            proof,
            self.source_work,
        )
        .await?;
        let lang = self.language.clone();
        call.dispatch(tx, pool, shutdown, move || async move {
            model.transcribe(bytes, lang).await
        }).await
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn whole_recording_and_requested_prefix_cross_former_two_segment_limit() {
        // Mono PCM at 8 kHz, unsigned 8-bit. No external fixtures.
        let samples = 1_201 * 8_000u32;
        let mut wav = b"RIFF".to_vec();
        wav.extend_from_slice(&(36 + samples).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        wav.extend_from_slice(&8_000u32.to_le_bytes());
        wav.extend_from_slice(&8_000u32.to_le_bytes());
        wav.extend_from_slice(b"\x01\0\x08\0data");
        wav.extend_from_slice(&samples.to_le_bytes());
        wav.resize(44 + samples as usize, 128);
        let mut speech = Speech::new(&json!({"file":"audio"}), false).unwrap();
        let all = speech.decode(wav.clone()).await.unwrap();
        assert_eq!(all.len(), 3);
        assert!(all.iter().all(|part| !part.bytes.is_empty()));
        assert_eq!((all[2].start, all[2].end), (1_200., 1_201.));
        assert!(Speech::new(&json!({"minutes":21}), false).is_ok());
        let mut short = Speech::new(&json!({"minutes":0.5}), false).unwrap();
        let part = short.decode(wav).await.unwrap();
        assert_eq!(part.len(), 1);
        assert_eq!(part[0].end, 30.);
        assert!(Speech::new(&json!({"minutes":0}), false).is_err());
    }
}
