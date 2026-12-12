//! The Python transcript cache uses the field order below. URI and excerpt
//! truncation belong to the response and must not enter the stored digest.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Transcript {
    source: String,
    status: String,
    text: String,
    language: String,
    truncated: bool,
    warnings: Vec<String>,
}

impl Plan {
    pub(super) async fn optional_speech(
        &self,
        tx: &mut Tx<'_>,
        key: Option<&Encryption>,
    ) -> Result<Option<specialist::Model>> {
        // Video transcripts never create an output file. Keep the service
        // permission without requesting the separate file destination grant.
        match caps::media_access(tx, self.agent, "multimedia", Read::Transcribe.tool()).await {
            Ok(grant) if grant == self.grant => (),
            Err(InferenceError::Storage) => return Err(STORAGE),
            _ => return Ok(None),
        }
        Ok(specialist::select_in(
            tx,
            key,
            self.agent,
            Some(self.grant.2),
            Specialty::Transcription,
            None,
        )
        .await
        .ok())
    }

    pub(crate) fn needs_speech(&self) -> bool {
        !self.speech_parts.is_empty() || self.long.as_ref().is_some_and(|s| s.summary.is_none())
    }

    /// One physical call per fresh, authenticated admission. The visual call
    /// runs only after another authorization check, even on the last segment.
    pub(crate) async fn transcribe_next(
        &mut self,
        mut tx: Tx<'static>,
        pool: PgPool,
        key: Option<&Encryption>,
        shutdown: CancellationToken,
    ) -> Result<()> {
        if self.long.is_some() {
            return Box::pin(self.advance_long(tx, pool, key, shutdown)).await;
        }
        self.current(&mut tx, key).await?;
        let model = self.optional_speech(&mut tx, key).await?.ok_or(DENIED)?;
        if Some(&model.binding) != self.speech_model.as_ref() {
            return Err(DENIED);
        }
        if self.rendered.is_empty() {
            self.reuse_speech(&mut tx).await?;
            if self
                .transcript
                .as_ref()
                .is_some_and(|t| t["source"] == "speech_to_text")
            {
                self.speech_parts.clear();
                return tx.commit().await.map_err(|_| STORAGE);
            }
        }
        let part = self.speech_parts.pop_front().ok_or(INVALID)?;
        let cache = self.speech_cache()?;
        let proof = if part.start == 0. {
            cache.key().to_owned()
        } else {
            hex::encode(Sha256::digest(format!("{}:{}", cache.key(), part.start)))
        };
        let result =
            Box::pin(self.speech_call(tx, pool, model, &proof, shutdown, part.bytes)).await;
        let text = match result {
            Ok((text, _)) => text,
            Err(
                error @ (InferenceError::Storage
                | InferenceError::Cancelled
                | InferenceError::Forbidden),
            ) => return Err(error),
            Err(_) => {
                self.speech_parts.clear();
                String::new()
            }
        };
        self.rendered.push(json!({"index":self.rendered.len()+1,"start_seconds":part.start,"end_seconds":part.end,"transcript":text}));
        if self.speech_parts.is_empty() {
            let segments = std::mem::take(&mut self.rendered);
            self.render_speech(&segments)?;
            self.rendered = segments;
        }
        Ok(())
    }

    fn transcript_cache(&self) -> Result<Analysis> {
        let format = match self.subtitle.as_ref() {
            None => "",
            Some(sub) if sub.name.to_ascii_lowercase().ends_with(".srt") => "srt",
            Some(sub) if sub.name.to_ascii_lowercase().ends_with(".vtt") => "webvtt",
            _ => return Err(INVALID),
        };
        Analysis::with_dependency(
            self.agent,
            "video_transcript",
            &self.source.uri,
            &self.source.name,
            &self.source.media,
            &self.source.sha,
            &[json!(self.language), json!(format)],
            self.subtitle
                .as_ref()
                .map(|sub| (sub.uri.as_str(), sub.media.as_str(), sub.sha.as_str())),
        )
    }

    pub(super) fn serialize_transcript(&self) -> Result<String> {
        let Some(mut value) = self.transcript.clone() else {
            return Ok(String::new());
        };
        let object = value.as_object_mut().ok_or(INVALID)?;
        object.remove("uri");
        object.remove("specialist_context_truncated");
        let body: Transcript = serde_json::from_value(value).map_err(|_| INVALID)?;
        serde_json::to_string(&body).map_err(|_| INVALID)
    }

    pub(super) async fn save_transcript(&self, tx: &mut Tx<'_>) -> Result<()> {
        if self.op != Read::Video {
            return Ok(());
        }
        let Some(value) = self
            .transcript
            .as_ref()
            .filter(|v| v["status"] == "available")
        else {
            return Ok(());
        };
        let text = value["text"].as_str().ok_or(INVALID)?;
        if !self.rendered.is_empty() {
            let raw = serde_json::to_string(&self.rendered).map_err(|_| INVALID)?;
            let speech = self
                .rendered
                .iter()
                .filter_map(|s| s["transcript"].as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            self.speech_cache()?.save(tx, &raw, Some(&speech)).await?;
        }
        let cache = self.transcript_cache()?;
        if cache.read(tx).await?.is_none() {
            cache
                .save(tx, &self.serialize_transcript()?, Some(text))
                .await?;
        }
        Ok(())
    }

    pub(super) async fn load_transcript(&mut self, tx: &mut Tx<'_>) -> Result<()> {
        if self.op != Read::Video {
            return Ok(());
        }
        let Some(raw) = self.transcript_cache()?.read(tx).await? else {
            return Ok(());
        };
        let data: Transcript = serde_json::from_str(&raw).map_err(|_| INVALID)?;
        let uri = match data.source.as_str() {
            "external_subtitles" => &self.subtitle.as_ref().ok_or(DENIED)?.uri,
            "embedded_subtitles" | "speech_to_text" => &self.source.uri,
            _ => return Err(INVALID),
        };
        if data.status != "available"
            || data.truncated
            || data.text.trim().is_empty()
            || data.text.chars().count() > 120000
        {
            return Err(INVALID);
        }
        let mut value = json!(data);
        value["uri"] = json!(uri);
        value["specialist_context_truncated"] = json!(super::codec::enrich(&self.prompt, &value).1);
        self.transcript = Some(value);
        Ok(())
    }

    pub(super) async fn reuse_speech(&mut self, tx: &mut Tx<'_>) -> Result<()> {
        if self.op != Read::Video
            || !self
                .transcript
                .as_ref()
                .is_some_and(|v| v["status"] == "unavailable")
        {
            return Ok(());
        }
        let Some(raw) = self.speech_cache()?.read(tx).await? else {
            return Ok(());
        };
        let segments: Vec<Value> = serde_json::from_str(&raw).map_err(|_| INVALID)?;
        self.render_speech(&segments)
    }

    fn speech_cache(&self) -> Result<Analysis> {
        Analysis::new(
            self.agent,
            "audio_transcribe",
            &self.source.uri,
            &self.source.name,
            &self.source.media,
            &self.source.sha,
            &[json!(self.language), Value::Null],
        )
    }

    fn render_speech(&mut self, segments: &[Value]) -> Result<()> {
        let mut excerpts = Vec::new();
        let mut warnings = Vec::new();
        let mut last = 0.;
        for segment in segments {
            let start = segment["start_seconds"].as_f64().ok_or(INVALID)?;
            let end = segment["end_seconds"].as_f64().ok_or(INVALID)?;
            if start < last || end <= start || end > 1201. {
                return Err(INVALID);
            }
            last = end;
            let text = segment["transcript"].as_str().ok_or(INVALID)?.trim();
            if text.is_empty() {
                warnings
                    .push("An audio segment returned no speech text; coverage may be incomplete.");
            } else {
                excerpts.push(format!("[segment {start:.1}–{end:.1}s]\n{text}"));
            }
        }
        if excerpts.is_empty() {
            return Ok(());
        }
        let text = excerpts.join("\n\n");
        let truncated = text.chars().count() > 120000;
        let mut value = json!({"source":"speech_to_text","status":if truncated||!warnings.is_empty(){"partial"}else{"available"},
            "language":self.language,"uri":self.source.uri,"truncated":truncated,
            "text":text.chars().take(120000).collect::<String>(),"warnings":warnings});
        value["specialist_context_truncated"] = json!(super::codec::enrich(&self.prompt, &value).1);
        self.transcript = Some(value);
        Ok(())
    }
}
