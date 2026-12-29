//! A private file analysis has three short authorization points. Decoding,
//! inference and settlement do not hold the MCP caller's transaction.
use super::{
    analysis_transport::{self, Driver},
    contracts::{Operation, Request},
};
use crate::{
    app::{
        agent::execution::media,
        file_share::{analysis::Analysis, managed},
        harness::contracts::InferenceError,
        llm::model_admission::specialist::{self, Specialty},
        services::native_capabilities as caps,
    },
    core::{params::crypto::Encryption, storage},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use std::sync::{Arc, LazyLock, OnceLock};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod codec;
mod speech;

/// Reuse the complete transcription path, including the final partial chunk.
pub(crate) async fn speech_chunks(bytes: Vec<u8>) -> Result<Vec<Vec<u8>>> {
    Ok(speech::segments(bytes.into())
        .await?
        .into_iter()
        .map(|s| s.bytes)
        .collect())
}
mod summary;
mod transcript;
mod work;
type Tx<'a> = Transaction<'a, Postgres>;
type Result<T> = std::result::Result<T, InferenceError>;
const DENIED: InferenceError = InferenceError::Forbidden;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid media file or request.");
const STORAGE: InferenceError = InferenceError::Storage;
static SLOTS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(2)));

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Read {
    Transcribe,
    Audio,
    Video,
    Image,
}

struct Contract {
    definition: Value,
    validator: OnceLock<jsonschema::Validator>,
}

/// One live discovery pass for this principal. Dispatch always rechecks
/// the requested tool and file permissions in its own transaction.
pub(crate) async fn available(tx: &mut Tx<'_>, agent: i32) -> Result<Vec<Value>> {
    let tools = Read::ALL.map(Read::tool);
    let access = match caps::media_tools(tx, agent, "multimedia", &tools).await {
        Ok(granted) => granted,
        Err(InferenceError::Storage) => return Err(STORAGE),
        Err(_) => return Ok(Vec::new()),
    };
    Ok(Read::ALL.into_iter()
        .filter(|op| op.enabled(&access))
        .map(Read::definition)
        .collect())
}

impl Read {
    pub(crate) const ALL: [Self; 4] = [Self::Transcribe, Self::Audio, Self::Video, Self::Image];
    pub(crate) fn tool(self) -> &'static caps::Tool {
        match self {
            Self::Transcribe => &caps::AUDIO_TRANSCRIBE,
            Self::Audio => &caps::AUDIO_LISTEN,
            Self::Video => &caps::VIDEO_READ,
            Self::Image => &caps::IMAGE_READ,
        }
    }
    fn specialty(self) -> Specialty {
        match self {
            Self::Transcribe => Specialty::Transcription,
            Self::Audio => Specialty::AudioRead,
            Self::Video => Specialty::VideoRead,
            Self::Image => Specialty::ImageRead,
        }
    }
    fn enabled(self, access: &caps::MediaAccess) -> bool {
        access.enabled.contains(&self.tool().name)
            && (self != Self::Transcribe || access.can_edit)
    }
    async fn access(self, tx: &mut Tx<'_>, agent: i32) -> Result<caps::MediaAccess> {
        // A video can use speech only when this same live account allows it.
        // The extra grant never authorizes the video by itself.
        let tools = [self.tool(), Self::Transcribe.tool()];
        let requested = if self == Self::Video { &tools[..] } else { &tools[..1] };
        let access = caps::media_tools(tx, agent, "multimedia", requested).await?;
        self.enabled(&access).then_some(access).ok_or(DENIED)
    }
    fn build_schema(self) -> Value {
        if self == Self::Transcribe {
            return speech::schema();
        }
        if self == Self::Image {
            return crate::app::image::analysis::schema();
        }
        let mut schema = json!({"type":"object","additionalProperties":false,"required":["uri"],"properties":{
            "uri":{"type":"string"},
            "prompt":{"type":"string"}
        }});
        if self == Self::Video {
            schema["properties"]["subtitles_uri"] = json!({"type":"string"});
            schema["properties"]["language"] =
                json!({"type":"string"});
        }
        schema
    }
    fn contract(self) -> &'static Contract {
        static CONTRACTS: [OnceLock<Contract>; Read::ALL.len()] =
            [const { OnceLock::new() }; Read::ALL.len()];
        CONTRACTS[self as usize].get_or_init(|| Contract {
            definition: json!({
                "name": self.tool().name,
                "description": self.tool().description,
                "inputSchema": self.build_schema(),
                "annotations": {"readOnlyHint": false, "destructiveHint": false, "openWorldHint": true}
            }),
            validator: OnceLock::new(),
        })
    }
    pub(crate) fn schema(self) -> Value {
        self.contract().definition["inputSchema"].clone()
    }
    pub(crate) fn definition(self) -> Value {
        self.contract().definition.clone()
    }
    fn valid(self, input: &Value) -> bool {
        let contract = self.contract();
        contract.validator.get_or_init(|| {
            jsonschema::validator_for(&contract.definition["inputSchema"])
                .expect("valid built-in multimedia schema")
        }).is_valid(input)
    }
}

#[cfg(test)]
#[test]
fn media_inputs_follow_the_selected_tool_across_repeated_calls() {
    let file = json!({"file":"file://synthetic","destination":"file://","minutes":1});
    let image = json!({"file":"file://synthetic","prompt":null});
    let video = json!({"uri":"file://synthetic","subtitles_uri":"file://captions"});
    let audio = json!({"uri":"file://synthetic"});
    for (op, accepted, rejected) in [
        (Read::Transcribe, &file, &image),
        (Read::Audio, &audio, &video),
        (Read::Image, &image, &file),
        (Read::Video, &video, &file),
    ] {
        assert!(op.valid(accepted));
        assert!(!op.valid(rejected));
        assert!(op.valid(accepted));
    }
}

#[derive(PartialEq)]
enum Content {
    Managed(Uuid),
    Inline(Vec<u8>),
}

#[derive(PartialEq)]
struct Source {
    content: Content,
    uri: String,
    name: String,
    media: String,
    sha: String,
}
impl Source {
    async fn lock(tx: &mut Tx<'_>, agent: i32, uri: &str, op: Read) -> Result<Self> {
        if op == Read::Image
            && let Some((name, media, bytes)) =
                crate::app::file_share::analysis::inline_image(tx, agent, uri).await?
        {
            return Ok(Self {
                uri: uri.into(),
                name,
                media: media.into(),
                sha: hex::encode(Sha256::digest(&bytes)),
                content: Content::Inline(bytes),
            });
        }
        let root = storage::configured_file_root().ok_or(DENIED)?;
        let (id, file) = managed::conversion_source(tx, &root, agent, uri)
            .await
            .map_err(|_| DENIED)?;
        if file.size == 0 {
            return Err(INVALID);
        }
        Ok(Self {
            content: Content::Managed(id),
            uri: uri.into(),
            name: file.name,
            media: file.media_type,
            sha: file.sha256,
        })
    }
    async fn bytes(&self, tx: &mut Tx<'_>) -> Result<Vec<u8>> {
        let id = match &self.content {
            Content::Managed(id) => *id,
            Content::Inline(bytes) => return Ok(bytes.clone()),
        };
        let root = storage::configured_file_root().ok_or(DENIED)?;
        storage::read_immutable_file(tx, &root, id)
            .await
            .map_err(|_| DENIED)
    }
}

/// Recheck the live share without decoding the image or calling vision again.
pub(crate) async fn authorize_image(tx: &mut Tx<'_>, agent: i32, uri: &str) -> Result<()> {
    Source::lock(tx, agent, uri, Read::Image).await.map(drop)
}

pub(crate) struct Plan {
    source_work: Option<media::WorkSource>,
    speech: Option<speech::Speech>,
    agent: i32,
    grant: (i32, i32, i32),
    op: Read,
    source: Source,
    subtitle: Option<Source>,
    model: specialist::Binding,
    language: String,
    prompt: String,
    bytes: Vec<u8>,
    captions: Option<Vec<u8>>,
    transcript: Option<Value>,
    speech_parts: std::collections::VecDeque<speech::Segment>,
    speech_model: Option<specialist::Binding>,
    rendered: Vec<Value>,
    long: Option<summary::Long>,
    transport_media: Option<String>,
}

impl Plan {
    pub(crate) async fn prepare(
        tx: &mut Tx<'_>,
        agent: i32,
        op: Read,
        input: Value,
        key: Option<&Encryption>,
        french: bool,
    ) -> Result<Self> {
        if !op.valid(&input) {
            return Err(INVALID);
        }
        let access = op.access(tx, agent).await?;
        let grant = access.source;
        let model = specialist::select_in(tx, key, agent, Some(grant.2), op.specialty(), None)
            .await
            .map_err(|_| DENIED)?;
        let speech = if op == Read::Transcribe {
            Some(speech::Speech::new(&input, french)?)
        } else {
            None
        };
        let uri = input[if matches!(op, Read::Image | Read::Transcribe) {
            "file"
        } else {
            "uri"
        }]
        .as_str()
        .ok_or(INVALID)?;
        let source = Source::lock(tx, agent, uri, op).await?;
        let prompt = if op == Read::Image {
            crate::app::image::analysis::prompt(input.as_object().ok_or(INVALID)?)?
        } else {
            input["prompt"]
                .as_str()
                .unwrap_or(if op == Read::Audio {
                    "Describe the audible sounds and music, with timestamps and uncertainty."
                } else {
                    "Describe this video with timestamps, actions and uncertainty."
                })
                .to_owned()
        };
        let language = if op == Read::Image {
            if french { "fr" } else { "en" }
        } else {
            input["language"].as_str().unwrap_or_default()
        };
        let (subtitle, captions) =
            if let Some(uri) = input["subtitles_uri"].as_str().filter(|s| !s.is_empty()) {
                let sub = Source::lock(tx, agent, uri, op).await?;
                let bytes = sub.bytes(tx).await?;
                (Some(sub), Some(bytes))
            } else {
                (None, None)
            };
        let bytes = source.bytes(tx).await?;
        let mut plan = Self {
            source_work: None,
            speech,
            agent,
            grant,
            op,
            source,
            subtitle,
            model: model.binding,
            language: language.into(),
            prompt,
            bytes,
            captions,
            transcript: None,
            speech_parts: Default::default(),
            speech_model: None,
            rendered: Vec::new(),
            long: None,
            transport_media: None,
        };
        plan.load_transcript(tx).await?;
        if op == Read::Video && plan.transcript.is_none() {
            plan.speech_model = plan.optional_speech(tx, key, &access).await.map(|m| m.binding);
        }
        Ok(plan)
    }

    async fn current(
        &self,
        tx: &mut Tx<'_>,
        key: Option<&Encryption>,
    ) -> Result<(specialist::Model, Option<specialist::Model>)> {
        let access = self.op.access(tx, self.agent).await?;
        if access.source != self.grant
            || Source::lock(tx, self.agent, &self.source.uri, self.op).await? != self.source
        {
            return Err(DENIED);
        }
        if let Some(sub) = &self.subtitle
            && Source::lock(tx, self.agent, &sub.uri, self.op).await? != *sub
        {
            return Err(DENIED);
        }
        let model = specialist::select_in(
            tx,
            key,
            self.agent,
            Some(self.grant.2),
            self.op.specialty(),
            None,
        )
        .await
        .map_err(|_| DENIED)?;
        if model.binding != self.model {
            return Err(DENIED);
        }
        // A summary has a separate binding. Check it before delivering the
        // summary. Each synthesis step also verifies it before sending text.
        if let Some(binding) = self
            .long
            .as_ref()
            .filter(|state| state.summary.is_some())
            .and_then(|state| state.binding.as_ref())
        {
            let selected = specialist::select_in(
                tx,
                key,
                self.agent,
                Some(self.grant.2),
                Specialty::AudioSegment,
                None,
            )
            .await
            .map_err(|_| DENIED)?;
            if &selected.binding != binding {
                return Err(DENIED);
            }
        }
        let speech = if self.speech_model.is_some()
            && (!self.speech_parts.is_empty()
                || self.transcript.as_ref().is_some_and(|t| t["source"] == "speech_to_text"))
        {
            let selected = self.optional_speech(tx, key, &access).await.ok_or(DENIED)?;
            if Some(&selected.binding) != self.speech_model.as_ref() {
                return Err(DENIED);
            }
            Some(selected)
        } else {
            None
        };
        Ok((model, speech))
    }

    fn analysis(&self) -> Result<Analysis> {
        let serialized = self.serialize_transcript()?;
        let digest = if serialized.is_empty() {
            String::new()
        } else {
            hex::encode(Sha256::digest(serialized))
        };
        let options = if let Some(speech) = &self.speech {
            speech.options(&self.language)
        } else if self.op == Read::Image {
            crate::app::image::analysis::options(&self.source.media, &self.language, &self.prompt)
        } else {
            vec![json!(self.model.model), json!(self.prompt), json!(digest)]
        };
        Analysis::with_dependency(
            self.agent,
            self.op.tool().name,
            &self.source.uri,
            &self.source.name,
            &self.source.media,
            &self.source.sha,
            &options,
            self.subtitle
                .as_ref()
                .map(|sub| (sub.uri.as_str(), sub.media.as_str(), sub.sha.as_str())),
        )
    }

    fn response(&self, text: String, cost: Option<f64>) -> Value {
        if self.op == Read::Image {
            return Value::String(text);
        }
        let mut output = json!({"uri":self.source.uri,"analysis":text,"model":self.model.model,"cost":cost,
            "cost_quality":if cost.is_some(){"exact"}else{"unknown"},
            "cost_scope":"media_analysis_only; speech-to-text calls are accounted separately"});
        if let Some(transcript) = &self.transcript {
            output["transcript"] = transcript.clone()
        }
        output
    }

    pub(crate) async fn execute(
        &mut self,
        mut tx: Tx<'static>,
        pool: PgPool,
        key: Option<&Encryption>,
        shutdown: CancellationToken,
    ) -> Result<analysis_transport::Analysis> {
        let (model, _) = self.current(&mut tx, key).await?;
        self.reuse_speech(&mut tx).await?;
        self.save_transcript(&mut tx).await?;
        let cache = self.analysis()?;
        if let Some(text) = cache.read(&mut tx).await? {
            tx.commit().await.map_err(|_| STORAGE)?;
            return Ok(analysis_transport::Analysis {
                text,
                cost: Some(0.),
            });
        }
        if self.op == Read::Transcribe {
            return Box::pin(self.transcribe(tx, pool, model, &cache, shutdown)).await;
        }
        let driver = Driver::for_provider(model.transport_code()).ok_or(DENIED)?;
        let transport = driver
            .transport(&self.model.provider_base_url, model.credential.clone())
            .map_err(|_| DENIED)?;
        let operation = match self.op {
            Read::Transcribe => return Err(INVALID),
            Read::Audio => Operation::AudioRead,
            Read::Video => Operation::VideoRead,
            Read::Image => Operation::ImageRead,
        };
        let request:Request=serde_json::from_value(json!({"operation":operation,"model":self.model.model,"prompt":self.specialist_prompt()})).map_err(|_|INVALID)?;
        if !request.valid() {
            return Err(INVALID);
        }
        let call = media::Analysis::admit(
            &mut tx,
            self.grant.2,
            self.agent,
            self.op.specialty(),
            &model,
            cache.key(),
            self.source_work,
        )
        .await?;
        let media = if self.op == Read::Audio {
            "audio/mpeg".to_owned()
        } else {
            self.transport_media
                .clone()
                .unwrap_or_else(|| self.source.media.clone())
        };
        let bytes = std::mem::take(&mut self.bytes);
        let (text, cost) = call.dispatch(tx, pool, shutdown, move || async move {
            driver.analyze(&transport, &request, &media, &bytes)
                .await
                .map(|answer| (answer.text, answer.cost))
                .map_err(|_| InferenceError::Unavailable("Media analysis failed."))
        }).await?;
        Ok(analysis_transport::Analysis { text, cost })
    }

    pub(crate) async fn finish(
        &self,
        tx: &mut Tx<'_>,
        key: Option<&Encryption>,
        answer: analysis_transport::Analysis,
    ) -> Result<Value> {
        self.current(tx, key).await?;
        self.save_transcript(tx).await?;
        if self.op == Read::Transcribe {
            return Box::pin(self.publish_transcript(tx, &answer.text)).await;
        }
        let cache = self.analysis()?;
        if cache.read(tx).await?.is_none() {
            cache.save(tx, &answer.text, None).await?;
        }
        Ok(self.response(answer.text, answer.cost))
    }
}
