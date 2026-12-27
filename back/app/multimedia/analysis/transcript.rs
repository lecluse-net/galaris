//! The Python transcript cache uses the field order below. The URI and
//! specialist context flag belong to the response, outside the stored digest.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Transcript {
    source: String,
    status: String,
    text: String,
    language: String,
    truncated: bool,
    warnings: Vec<String>,
}

// Keep the same hints as the decoder. Other subtitle containers are probed
// by FFmpeg and remain bound to the exact authorized file and digest.
pub(super) fn subtitle_format(name: &str) -> Option<&'static str> {
    let (_, extension) = name.rsplit_once('.')?;
    if extension.eq_ignore_ascii_case("srt") {
        Some("srt")
    } else if extension.eq_ignore_ascii_case("vtt") {
        Some("webvtt")
    } else {
        None
    }
}

fn cached_transcript(raw: &str) -> Option<Transcript> {
    let data: Transcript = serde_json::from_str(raw).ok()?;
    if !matches!(data.status.as_str(), "available" | "partial") || data.text.trim().is_empty() {
        return None;
    }
    // Historical summaries sometimes contain a partial transcription.
    // Re-extract captions locally, but do not pay to repeat a speech call.
    if (data.truncated || data.status == "partial") && data.source != "speech_to_text" {
        return None;
    }
    Some(data)
}

impl Plan {
    pub(super) async fn optional_speech(
        &self,
        tx: &mut Tx<'_>,
        key: Option<&Encryption>,
        access: &caps::MediaAccess,
    ) -> Option<specialist::Model> {
        // Video transcripts never create an output file. Keep the service
        // permission without requesting the separate file destination grant.
        if !access.enabled.contains(&Read::Transcribe.tool().name) {
            return None;
        }
        specialist::select_in(
            tx,
            key,
            self.agent,
            Some(self.grant.2),
            Specialty::Transcription,
            None,
        )
        .await
        .ok()
    }

    pub(crate) fn needs_speech(&self) -> bool {
        !self.speech_parts.is_empty()
            || self
                .long
                .as_ref()
                .is_some_and(|s| !s.transcript_only && s.summary.is_none())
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
        let (_, speech) = self.current(&mut tx, key).await?;
        let model = speech.ok_or(DENIED)?;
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
                | InferenceError::ConnectionDenied
                | InferenceError::Forbidden),
            ) => return Err(error),
            // Silence or an unusable reply for one segment says nothing
            // about speech later in this video.
            Err(InferenceError::InvalidOutput(_)) => String::new(),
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
        let format = self
            .subtitle
            .as_ref()
            .and_then(|sub| subtitle_format(&sub.name))
            .unwrap_or_default();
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
        let Some(data) = cached_transcript(&raw) else {
            return Ok(());
        };
        let uri = match data.source.as_str() {
            "external_subtitles" => &self.subtitle.as_ref().ok_or(DENIED)?.uri,
            "embedded_subtitles" | "speech_to_text" => &self.source.uri,
            _ => return Err(INVALID),
        };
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
            if start < last || end <= start {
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
        let mut value = json!({"source":"speech_to_text","status":if !warnings.is_empty(){"partial"}else{"available"},
            "language":self.language,"uri":self.source.uri,"truncated":false,
            "text":text,"warnings":warnings});
        value["specialist_context_truncated"] = json!(super::codec::enrich(&self.prompt, &value).1);
        self.transcript = Some(value);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caption_probe_and_cache_preserve_usable_evidence() {
        assert_eq!(subtitle_format("dialogue.SRT"), Some("srt"));
        assert_eq!(subtitle_format("dialogue.vtt"), Some("webvtt"));
        assert_eq!(subtitle_format("dialogue.txt"), None);
        let mut old = json!({
            "source":"speech_to_text", "status":"partial", "text":"A retained passage",
            "language":"en", "warnings":["Partial transcript"], "truncated":true
        });
        let transcript = cached_transcript(&old.to_string()).unwrap();
        assert!(transcript.truncated);
        assert_eq!(transcript.text, "A retained passage");
        old["source"] = json!("external_subtitles");
        assert!(cached_transcript(&old.to_string()).is_none());
        old["status"] = json!("available");
        old["truncated"] = json!(false);
        assert!(cached_transcript(&old.to_string()).is_some());
        old["text"] = json!("  ");
        assert!(cached_transcript(&old.to_string()).is_none());
    }
}
