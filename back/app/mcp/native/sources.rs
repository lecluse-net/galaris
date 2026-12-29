//! Local packaged Documentation and File Share operations. No model or
//! remote call is made while the Work attempt and policy rows are locked.
use super::{InferenceError, Outcome, Tx, caps};
use crate::app::{
    file_share::documentation_navigation::{self as navigation, Error as NavigationError},
    llm::configured_embeddings,
    mcp::documentation::{self, Operation, ReadOutcome, Sources},
};
use serde_json::{Map, Value};

#[derive(Clone, Copy)]
pub(super) enum Read {
    Documentation(Operation),
    Navigation(navigation::Tool),
}

impl Read {
    pub(super) const ALL: [Self; 5] = [
        Self::Documentation(Operation::Catalogue),
        Self::Documentation(Operation::Search),
        Self::Documentation(Operation::ReadSource),
        Self::Navigation(navigation::Tool::List),
        Self::Navigation(navigation::Tool::Info),
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Documentation(op) => op.name(),
            Self::Navigation(tool) => tool.declaration().name,
        }
    }

    pub(super) fn description(self) -> &'static str {
        match self {
            Self::Documentation(Operation::ReadSource) => {
                "Read any exact URI offering read. Use a returned etag as expected_etag for changes. Read an owned or shared file://<uuid>, a galaris:// resource returned by file_list, a packaged documentation source or shared document://<uuid> text. Use an exact memory://<uuid> for a private text memory when available. For external Messenger attachments use the exact received URI in a separate Work tool call. For visual analysis, pass the exact image URI (including avatar_uri) to image_read when available. Use file_read on an image only when its raw base64 bytes are needed. Follow next_offset as offset. Pass revision for a saved Document version. Use the returned revision as expected_revision for edits. For native process runs, selector accepts /nodes/<page> or /events/<cursor>. For HTML offset counts whole blocks and max_chars bounds serialized content."
            }
            Self::Documentation(op) => op.description(),
            Self::Navigation(navigation::Tool::List) => {
                "Use file_schemes first for authorized roots. Follow next_cursor as cursor with the same uri even after short pages. List file:// for private files. List galaris:// to discover agents, goals, Work, contacts, code, conversations, project tasks, calendars, topics, processes, skills and documentation. List document://folders/<uuid>/ shared with both the requester and the agent. Use document://folders/ for discovery and next_cursor to continue."
            }
            Self::Navigation(navigation::Tool::Info) => {
                "Inspect the exact URI from an attachment or file_list. Check capabilities and version before editing. Inspect an owned or shared file://<uuid> or an exact galaris://, memory://<uuid>, document://<uuid> or document://folders/<uuid>/ URI. For an external Messenger attachment use the exact received URI in a separate Work tool call."
            }
        }
    }

    pub(super) fn schema(self) -> Value {
        match self {
            Self::Documentation(Operation::ReadSource) => {
                let mut schema = Operation::ReadSource.schema();
                schema["properties"]["revision"] = serde_json::json!({"type":["integer","null"],"minimum":1,"description":"Saved content revision for a document:// URI."});
                schema["properties"]["uri"]["description"] = Value::String(
                    "Exact URI from an attachment, file_list, a generated file, documentation_search or the avatar_uri field of an agent profile.".into(),
                );
                schema
            }
            Self::Documentation(op) => op.schema(),
            Self::Navigation(tool) => navigation::schema(tool),
        }
    }

    pub(super) async fn admit(
        self,
        tx: &mut Tx<'_>,
        agent: i32,
    ) -> Result<caps::DocumentationAccounts, InferenceError> {
        let accounts = caps::documentation_accounts(tx, agent, self.name()).await?;
        if matches!(self, Self::Documentation(Operation::Search))
            && configured_embeddings::current(tx)
                .await
                .map_err(|_| InferenceError::Storage)?
                .is_some()
        {
            // The public MCP transport commits before a paid embedding.
            // A leased Work turn cannot hold a transaction over this step.
            return Err(InferenceError::Forbidden);
        }
        Ok(accounts)
    }

    pub(super) async fn authorize_packaged(
        self, tx: &mut Tx<'_>, agent: i32, requester: Option<i32>,
        args: &Map<String, Value>, result: &Value,
    ) -> Result<(), InferenceError> {
        // Per-resource entitlements were handled by verify_files. Here
        // only packaged content, collection descriptors and refusals remain.
        if let Some(uri) = args.get("uri").and_then(Value::as_str) {
            #[cfg(target_os = "linux")]
            if uri == "file://" && self.name() == "file_info" {
                return crate::app::file_share::managed::allowed(
                    tx, agent, requester.ok_or(InferenceError::Forbidden)?, false,
                ).await?.then_some(()).ok_or(InferenceError::Forbidden);
            }
            if super::super::file_directory::handles(uri)
                || ["file://", "memory://", "document://", "data://"].iter().any(|prefix| uri.starts_with(prefix))
            {
                return result.as_str().is_some_and(|text| !text.starts_with('{'))
                    .then_some(()).ok_or(InferenceError::Forbidden);
            }
        }
        match self {
            Self::Documentation(op) => op.admit(tx, agent).await.map(drop).map_err(|error| match error {
                documentation::Error::Denied => InferenceError::Forbidden,
                _ => InferenceError::Storage,
            }),
            Self::Navigation(tool) => navigation::authorize(tx, agent, tool).await.map(drop),
        }
    }

    pub(super) async fn call(
        self,
        tx: &mut Tx<'_>,
        agent: i32,
        args: Map<String, Value>,
        sources: &Sources,
    ) -> Result<Outcome, InferenceError> {
        let reject = |message: &str| Ok(Outcome::Rejected(Value::String(message.into())));
        let value = match self {
            Self::Documentation(op) => {
                let admission = op.admit(tx, agent).await.map_err(|error| match error {
                    documentation::Error::Denied => InferenceError::Forbidden,
                    _ => InferenceError::Storage,
                })?;
                match admission.read(sources, args).await {
                    Ok(ReadOutcome::Complete(text)) => text,
                    Ok(ReadOutcome::Search(_)) | Err(documentation::Error::Denied) => {
                        return Err(InferenceError::Forbidden);
                    }
                    Err(documentation::Error::Operation) => return Err(InferenceError::Storage),
                    Err(documentation::Error::Unavailable) => {
                        return reject("Documentation is unavailable.");
                    }
                    Err(documentation::Error::InvalidArguments) => {
                        return reject("Invalid tool arguments.");
                    }
                    Err(_) => return reject("Documentation source not found."),
                }
            }
            Self::Navigation(tool) => {
                let permit = navigation::authorize(tx, agent, tool).await?;
                let outcome = match permit.prepare(args) {
                    Ok(request) => {
                        let corpus = if request.needs_corpus() {
                            let Ok(corpus) = sources.corpus().await else {
                                return reject("Documentation is unavailable.");
                            };
                            Some(corpus)
                        } else {
                            None
                        };
                        request.execute(corpus, true)
                    }
                    Err(error) => Err(error),
                };
                match outcome {
                    Ok(text) => text,
                    Err(NavigationError::Operation) => return Err(InferenceError::Storage),
                    Err(NavigationError::InvalidCursor) => {
                        return reject("Invalid or expired cursor.");
                    }
                    Err(NavigationError::InvalidArguments) => {
                        return reject("Invalid tool arguments.");
                    }
                    Err(_) => return reject("Documentation source or collection unavailable."),
                }
            }
        };
        Ok(Outcome::Completed(Value::String(value)))
    }
}

use crate::app::documentation::Snapshots;
// The supervisor and all tool turns share exactly one immutable source
// registry. Each operation acquires its own view (hot reload in development).
static SOURCES: std::sync::OnceLock<Snapshots> = std::sync::OnceLock::new();
pub(crate) fn set_documentation(snapshots: Snapshots) -> Result<(), String> {
    SOURCES
        .set(snapshots)
        .map_err(|_| "Documentation sources already initialized".into())
}
pub(super) fn packaged(_agent: i32) -> Option<Sources> {
    #[cfg(test)]
    if let Ok(local) = TEST_SOURCES.try_with(Clone::clone) {
        return Some(Sources::new(local));
    }
    #[cfg(test)]
    if let Some(local) = workers::snapshot(_agent) {
        return Some(Sources::new(local));
    }
    SOURCES.get().cloned().map(Sources::new)
}

// Each worker turn is a fresh Tokio task. Give the fixture agent a
// registry for the lifetime of the HTTP scenario without changing global
// production sources or granting capabilities to other tests.
#[cfg(test)]
pub(crate) mod workers {
    use super::Snapshots;
    use std::{collections::BTreeMap, sync::Mutex};
    static LIVE: Mutex<BTreeMap<i32, Snapshots>> = Mutex::new(BTreeMap::new());
    pub(crate) struct Registry(i32);
    impl Drop for Registry {
        fn drop(&mut self) {
            LIVE.lock().unwrap().remove(&self.0);
        }
    }
    pub(crate) fn install(agent: i32, snapshot: Snapshots) -> Registry {
        let previous = LIVE.lock().unwrap().insert(agent, snapshot);
        assert!(previous.is_none());
        Registry(agent)
    }
    pub(super) fn snapshot(agent: i32) -> Option<Snapshots> {
        LIVE.lock().unwrap().get(&agent).cloned()
    }
}

#[cfg(test)]
tokio::task_local! {static TEST_SOURCES:Snapshots;}
#[cfg(test)]
pub(crate) async fn with_documentation<F: Future>(snapshot: Snapshots, future: F) -> F::Output {
    TEST_SOURCES.scope(snapshot, future).await
}
