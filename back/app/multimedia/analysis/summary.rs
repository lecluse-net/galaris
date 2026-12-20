//! A long public transcript has two bounded segments. Summaries are private
//! model inputs and never appear in the tool's return value.
use super::*;

#[derive(Default)]
pub(super) struct Long {
    pub binding: Option<specialist::Binding>,
    parts: Vec<String>,
    pub summary: Option<String>,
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
        if self.source_work.is_some() {
            return Err(DENIED);
        }
        let cache = self.analysis()?;
        if self.rendered.is_empty()
            && let Some(raw) = cache.read(&mut tx).await?
        {
            self.rendered = serde_json::from_str(&raw).map_err(|_| INVALID)?;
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
        if self.rendered.len() != 2 {
            return Err(INVALID);
        }
        let raw = serde_json::to_string(&self.rendered).map_err(|_| INVALID)?;
        let sections = self
            .rendered
            .iter()
            .map(section)
            .collect::<Result<Vec<_>>>()?;
        if cache.read(&mut tx).await?.is_none() {
            cache.save(&mut tx, &raw, Some(&sections.concat())).await?;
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
            if parts.chars().count() > 42000 {
                return Err(INVALID);
            }
            (Specialty::AudioFinal, parts)
        };
        let model =
            specialist::select_in(&mut tx, key, self.agent, Some(self.grant.2), stage, None)
                .await
                .map_err(|_| DENIED)?;
        if state.binding.get_or_insert_with(|| model.binding.clone()) != &model.binding {
            return Err(DENIED);
        }
        let prompt = format!("Output language: {language}\n\n{payload}");
        let result = Box::pin(model.summarize_transcript(
            tx,
            pool,
            self.grant.2,
            self.agent,
            stage,
            summary.key(),
            prompt,
            shutdown,
        ))
        .await?;
        if stage == Specialty::AudioSegment {
            state.parts.push(result)
        } else {
            state.summary = Some(result)
        }
        Ok(())
    }

    pub(super) async fn publish_long(&self, tx: &mut Tx<'_>, data: &[Value]) -> Result<Value> {
        let summary = self
            .long
            .as_ref()
            .and_then(|state| state.summary.as_deref())
            .ok_or(DENIED)?;
        if data != self.rendered.as_slice() || data.len() != 2 {
            return Err(DENIED);
        }
        let transcript = self.analysis()?;
        let (cache, _) = self.summary_key()?;
        cache.save(tx, summary, Some(summary)).await?;
        let stem = std::path::Path::new(&self.source.name)
            .file_stem()
            .and_then(|v| v.to_str())
            .unwrap_or("audio");
        let sections = data.iter().map(section).collect::<Result<Vec<_>>>()?;
        let body = format!(
            "# Transcript — {stem}\n\nSegments: 2 × approximately 10 minutes\n\n{}",
            sections.concat()
        );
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
            if self.speech.as_ref().ok_or(DENIED)?.french {
                format!("Transcription en 2 segments : {first}\nSynthèse : {second}")
            } else {
                format!("Transcript in 2 segments: {first}\nSummary: {second}")
            },
        ))
    }
}
