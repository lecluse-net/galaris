//! A long recording is transcribed in order. Standalone calls can also
//! produce a separate private summary when a summary model is available.
use super::*;

#[derive(Default)]
pub(super) struct Long {
    pub binding: Option<specialist::Binding>,
    parts: Vec<String>,
    pub summary: Option<String>,
    pub transcript_only: bool,
}

impl Long {
    fn summary_failed(&mut self, error: InferenceError) -> Result<()> {
        match error {
            InferenceError::Forbidden
            | InferenceError::ConnectionDenied
            | InferenceError::Cancelled
            | InferenceError::Storage => Err(error),
            _ => {
                // Never bypass admission or switch models. Only deliver the
                // transcript, which has its own authorization and receipt.
                self.binding = None;
                self.transcript_only = true;
                Ok(())
            }
        }
    }
}

fn clock(seconds: f64) -> String {
    let time = seconds as u64;
    format!("{:02}:{:02}:{:02}", time / 3600, time / 60 % 60, time % 60)
}

fn section(item: &Value) -> Result<String> {
    let number = item["index"].as_u64().ok_or(INVALID)?;
    let start = clock(item["start_seconds"].as_f64().ok_or(INVALID)?);
    let end = clock(item["end_seconds"].as_f64().ok_or(INVALID)?);
    let text = item["transcript"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or(INVALID)?
        .trim();
    Ok(format!("## Segment {number} — {start}–{end}\n\n{text}\n\n"))
}

/// Use only committed segments in a Work receipt. Renaming the original
/// resource must not change the body digest of a successful transcription.
pub(super) fn transcript_body(name: &str, data: &[Value]) -> Result<String> {
    match data {
        [] => Err(INVALID),
        [item] => item["transcript"]
            .as_str()
            .map(|text| text.trim().to_owned())
            .ok_or(INVALID),
        many => {
            let stem = std::path::Path::new(name)
                .file_stem()
                .and_then(|v| v.to_str())
                .unwrap_or("audio");
            let sections = many.iter().map(section).collect::<Result<Vec<_>>>()?;
            Ok(format!(
                "# Transcript — {stem}\n\nSegments: {} × approximately 10 minutes\n\n{}",
                data.len(),
                sections.concat()
            ))
        }
    }
}

impl Plan {
    fn summary_key(&self) -> Result<(Analysis, String)> {
        let speech = self.speech.as_ref().ok_or(DENIED)?;
        let language = if self.language.is_empty() {
            if speech.french { "fr" } else { "en" }
        } else {
            self.language.as_str()
        };
        let mut options = speech.options(&self.language);
        options.push(json!(language));
        Ok((
            Analysis::new(
                self.agent,
                "audio_summary",
                &self.source.uri,
                &self.source.name,
                &self.source.media,
                &self.source.sha,
                &options,
            )?,
            language.to_owned(),
        ))
    }

    pub(super) async fn advance_long(
        &mut self,
        mut tx: Tx<'static>,
        pool: PgPool,
        key: Option<&Encryption>,
        shutdown: CancellationToken,
    ) -> Result<()> {
        let (speech, _) = self.current(&mut tx, key).await?;
        let cache = self.analysis()?;
        let cached = cache.read(&mut tx).await?;
        if let Some(raw) = cached.as_deref()
            && self.long.as_ref().is_some_and(|s| s.parts.is_empty())
        {
            self.rendered = serde_json::from_str(raw).map_err(|_| INVALID)?;
            self.speech_parts.clear();
        }
        if let Some(part) = self.speech_parts.pop_front() {
            let proof = if part.start == 0. {
                cache.key().to_owned()
            } else {
                hex::encode(Sha256::digest(format!("{}:{}", cache.key(), part.start)))
            };
            let (text, _) = self
                .speech_call(tx, pool, speech, &proof, shutdown, part.bytes)
                .await?;
            self.rendered.push(json!({"index":self.rendered.len()+1,"start_seconds":part.start,"end_seconds":part.end,"transcript":text}));
            return Ok(());
        }
        if self.rendered.is_empty() {
            return Err(INVALID);
        }
        let sections = self
            .rendered
            .iter()
            .map(section)
            .collect::<Result<Vec<_>>>()?;
        if cached.is_none() {
            let raw = serde_json::to_string(&self.rendered).map_err(|_| INVALID)?;
            cache.save(&mut tx, &raw, Some(&sections.concat())).await?;
            // A summary may be refused before its transaction commits (e.g.
            // the text provider is at capacity). Commit the speech first.
            // The next step obtains fresh access and reads the saved result.
            if self.source_work.is_none() {
                return tx.commit().await.map_err(|_| STORAGE);
            }
        }
        // Summary permits are standalone. A Work authorizes the requested
        // transcription only, including every segment of a long recording.
        if self.source_work.is_some() {
            self.long.as_mut().ok_or(DENIED)?.transcript_only = true;
            return tx.commit().await.map_err(|_| STORAGE);
        }
        let (summary, language) = self.summary_key()?;
        let state = self.long.as_mut().ok_or(DENIED)?;
        if let Some(reused) = summary.read(&mut tx).await? {
            state.summary = Some(reused);
            return tx.commit().await.map_err(|_| STORAGE);
        }
        let (stage, payload) = if let Some(part) = sections.get(state.parts.len()) {
            (
                Specialty::AudioSegment,
                format!("<transcript>\n{part}\n</transcript>"),
            )
        } else {
            let parts = state.parts.join("\n\n");
            (Specialty::AudioFinal, parts)
        };
        let model =
            match specialist::select_in(&mut tx, key, self.agent, Some(self.grant.2), stage, None)
                .await
            {
                Ok(model) => model,
                Err(error) => return state.summary_failed(error.inference_error()),
            };
        if state.binding.get_or_insert_with(|| model.binding.clone()) != &model.binding {
            return state.summary_failed(InferenceError::Unavailable("Summary model changed."));
        }
        let prompt = format!("Output language: {language}\n\n{payload}");
        let result = match Box::pin(model.summarize_transcript(
            tx,
            pool,
            self.grant.2,
            self.agent,
            stage,
            summary.key(),
            prompt,
            shutdown,
        ))
        .await
        {
            Ok(result) => result,
            Err(error) => return state.summary_failed(error),
        };
        if stage == Specialty::AudioSegment {
            state.parts.push(result)
        } else {
            state.summary = Some(result)
        }
        Ok(())
    }

    pub(super) async fn publish_long(&self, tx: &mut Tx<'_>, data: &[Value]) -> Result<Value> {
        let state = self.long.as_ref().ok_or(DENIED)?;
        if data != self.rendered.as_slice() || data.is_empty() {
            return Err(DENIED);
        }
        let transcript = self.analysis()?;
        let count = data.len();
        let french = self.speech.as_ref().ok_or(DENIED)?.french;
        if state.transcript_only {
            let body = transcript_body(&self.source.name, data)?;
            let first = self
                .publish_text(tx, &transcript, &body, "txt", "text/plain")
                .await?;
            let label = match (self.source_work.is_some(), french) {
                (true, true) => "Transcription",
                (true, false) => "Transcript",
                (false, true) => "Transcription (synthèse indisponible)",
                (false, false) => "Transcript (summary unavailable)",
            };
            return Ok(Value::String(format!("{label}: {first}")));
        }
        let summary = state.summary.as_deref().ok_or(DENIED)?;
        let (cache, _) = self.summary_key()?;
        cache.save(tx, summary, Some(summary)).await?;
        let body = transcript_body(&self.source.name, data)?;
        let first = self
            .publish_text(tx, &transcript, &body, "txt", "text/plain")
            .await?;
        let second = self
            .publish_text(
                tx,
                &cache,
                &format!("{}\n", summary.trim_end()),
                "summary.md",
                "text/markdown",
            )
            .await?;
        Ok(Value::String(
            if french {
                format!("Transcription en {count} segments : {first}\nSynthèse : {second}")
            } else {
                format!("Transcript in {count} segments: {first}\nSummary: {second}")
            },
        ))
    }
}

#[cfg(test)]
#[test]
fn optional_synthesis_keeps_transcripts_without_overriding_access_or_cancellation() {
    let mut state = Long::default();
    for error in [
        DENIED,
        InferenceError::ConnectionDenied,
        InferenceError::Cancelled,
        STORAGE,
    ] {
        assert_eq!(state.summary_failed(error), Err(error));
        assert!(!state.transcript_only);
    }
    state
        .summary_failed(InferenceError::Unavailable("Provider at capacity."))
        .unwrap();
    assert!(state.transcript_only);
    assert!(state.summary.is_none());
}
