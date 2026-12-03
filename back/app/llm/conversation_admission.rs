//! Conversation-owned evidence for the physical LLM transaction.

use galaris_database::{Error, Postgres, Transaction};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
pub(crate) struct ConversationScope {
    pub attempt_id: String,
    pub model_id: i32,
    pub model_code: String,
    pub reasoning_effort: Option<String>,
    pub request_limit: Option<i64>,
    pub effective_limit: i64,
    pub contact_catalog: Option<Value>,
    #[serde(flatten)]
    pub kind: ConversationKind,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum ConversationKind {
    Round { audio: bool, driver_code: String },
    Deep,
}

impl ConversationScope {
    pub fn purpose(&self) -> &'static str {
        match self.kind {
            ConversationKind::Round { audio: false, .. } => "conversation.text",
            ConversationKind::Round { audio: true, .. } => "conversation.audio",
            ConversationKind::Deep => "conversation.deep",
        }
    }

    pub fn bind<'a>(&'a self, call: &'a Value) -> Option<ConversationCall<'a>> {
        let run = call["agent_run_id"].as_str()?;
        let source = match &self.kind {
            ConversationKind::Round { audio, driver_code } => ConversationSource::Round {
                id: call["conversation_round_id"].as_str()?,
                audio: *audio,
                driver_code,
            },
            ConversationKind::Deep => ConversationSource::Deep {
                session: call["deep_session_id"].as_str()?,
                submission: call["deep_submission_id"].as_str()?,
            },
        };
        Some(ConversationCall {
            attempt_id: &self.attempt_id,
            model_id: self.model_id,
            model_code: &self.model_code,
            reasoning_effort: self.reasoning_effort.as_deref(),
            request_limit: self.request_limit,
            agent_id: i32::try_from(call["agent_id"].as_i64()?).ok()?,
            run,
            model_loop: call["purpose"] == self.purpose(),
            source,
        })
    }
}

#[derive(Clone, Copy)]
pub struct ConversationCall<'a> {
    pub source: ConversationSource<'a>,
    pub run: &'a str,
    pub agent_id: i32,
    pub attempt_id: &'a str,
    pub model_id: i32,
    pub model_code: &'a str,
    pub reasoning_effort: Option<&'a str>,
    pub request_limit: Option<i64>,
    pub model_loop: bool,
}

#[derive(Clone, Copy)]
pub enum ConversationSource<'a> {
    Round {
        id: &'a str,
        audio: bool,
        driver_code: &'a str,
    },
    Deep {
        session: &'a str,
        submission: &'a str,
    },
}

/// Evidence tied to the exact attempt. A renewed expiry is intentionally not an identity change.
#[derive(PartialEq)]
pub struct ConversationProof {
    pub requester: Option<i32>,
    pub lease: String,
    pub access: Value,
    pub checkpoint: Option<String>,
}

pub trait ConversationAuthorizer {
    type CheckpointReader;

    fn checkpoint_reader(key: &str) -> Option<Self::CheckpointReader>;

    fn waits_for_authorization(
        reader: &Self::CheckpointReader,
        record: &str,
    ) -> Result<bool, &'static str>;

    /// Allowed or denied from durable Messenger facts. None asks the bridge
    /// to supply domain-specific authorization before locks are taken.
    fn native_access(
        tx: &mut Transaction<'_, Postgres>,
        call: ConversationCall<'_>,
        proof: &ConversationProof,
        catalog: &Value,
        checkpoints: Option<&Self::CheckpointReader>,
    ) -> impl Future<Output = Result<Option<bool>, Error>>;

    /// The second read holds only the durable Conversation locks until commit.
    fn inspect(
        tx: &mut Transaction<'_, Postgres>,
        call: ConversationCall<'_>,
        lock: bool,
    ) -> impl Future<Output = Result<Result<ConversationProof, &'static str>, Error>>;
}
