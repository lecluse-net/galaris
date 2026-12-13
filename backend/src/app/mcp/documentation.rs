//! Three read-only documentation commands shared by MCP and internal runtimes.
//! A caller supplies its already authenticated agent, never a provider-supplied
//! identity. The port checks the Services grants again before returning content.

#[cfg(test)]
use std::path::PathBuf;
use std::{sync::Arc, time::Duration};

use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use tokio::sync::OnceCell;

use crate::{
    app::{
        documentation::{self, Corpus, EmbeddingQuery, SearchFilters, Snapshots},
        file_share::documentation_read,
        harness::contracts::InferenceError,
        llm::configured_embeddings::{self, ConfiguredEmbedding},
        services::native_capabilities::{DocumentationTool, FILE_READ, documentation_access},
    },
    core::params::crypto::Encryption,
};

#[derive(Clone)]
pub(crate) struct Sources {
    snapshots: Snapshots,
    corpus: OnceCell<Result<Arc<Corpus>, Error>>,
}

impl Sources {
    pub(crate) fn new(snapshots: Snapshots) -> Self {
        Self {
            snapshots,
            corpus: OnceCell::new(),
        }
    }

    #[cfg(test)]
    pub(super) fn fixture(root: PathBuf) -> Self {
        Self::new(Snapshots::fixture(root, false))
    }

    pub(crate) fn request(&self) -> Self {
        Self::new(self.snapshots.clone())
    }

    pub(super) async fn corpus(&self) -> Result<&Corpus, Error> {
        Ok(self.snapshot().await?.as_ref())
    }

    async fn snapshot(&self) -> Result<&Arc<Corpus>, Error> {
        // Preflight and final projection must share one manifest, even if a
        // developer edits a mounted source while the provider is answering.
        self.corpus
            .get_or_init(|| async {
                self.snapshots
                    .current()
                    .await
                    .map_err(|_| Error::Unavailable)
            })
            .await
            .as_ref()
            .map_err(|error| *error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Denied,
    Unavailable,
    InvalidArguments,
    Collection,
    NotFound,
    Operation,
}

impl From<InferenceError> for Error {
    fn from(error: InferenceError) -> Self {
        match error {
            InferenceError::Forbidden | InferenceError::Unavailable(_) => Self::Denied,
            _ => Self::Operation,
        }
    }
}

impl From<documentation_read::ReadError> for Error {
    fn from(error: documentation_read::ReadError) -> Self {
        use documentation_read::ReadError;
        match error {
            ReadError::InvalidArguments => Self::InvalidArguments,
            ReadError::Collection => Self::Collection,
            ReadError::NotFound => Self::NotFound,
            ReadError::Operation => Self::Operation,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Operation {
    Catalogue,
    Search,
    ReadSource,
}

impl Operation {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Catalogue => DocumentationTool::Catalogue.name(),
            Self::Search => DocumentationTool::Search.name(),
            Self::ReadSource => FILE_READ.name,
        }
    }

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Catalogue => "Documentation Catalog",
            Self::Search => "Documentation Search",
            Self::ReadSource => "File Read",
        }
    }

    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::Catalogue => DocumentationTool::Catalogue.description(),
            Self::Search => DocumentationTool::Search.description(),
            Self::ReadSource => FILE_READ.description,
        }
    }

    pub(crate) async fn admit<'op, 'db>(
        self,
        tx: &'op mut Transaction<'db, Postgres>,
        agent: i32,
    ) -> Result<Admitted<'op, 'db>, Error> {
        let access = match self {
            Self::Catalogue => {
                documentation_access(tx, agent, DocumentationTool::Catalogue).await?;
                Access::Catalogue
            }
            Self::Search => {
                documentation_access(tx, agent, DocumentationTool::Search).await?;
                Access::Search
            }
            Self::ReadSource => Access::ReadSource(documentation_read::authorize(tx, agent).await?),
        };
        Ok(Admitted { tx, access, agent })
    }

    pub(crate) fn schema(self) -> Value {
        match self {
            Self::Catalogue => {
                json!({"type": "object", "properties": {}, "additionalProperties": false})
            }
            Self::Search => json!({
                "type": "object", "required": ["query"], "additionalProperties": false,
                "properties": {
                    "query": {"type": "string", "minLength": 1, "maxLength": 1000},
                    "language": {"type": "string", "enum": ["", "fr", "en", "und"], "default": ""},
                    "domain": {"type": "string", "default": ""},
                    "kind": {"type": "string", "enum": ["", "documentation", "decision", "plan"], "default": ""},
                    "path_prefix": {"type": "string", "default": ""},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 50, "default": default_limit()}
                }
            }),
            Self::ReadSource => documentation_read::schema(),
        }
    }
}

enum Access {
    Catalogue,
    Search,
    ReadSource(documentation_read::Permit),
}

/// A checked grant can only be used while borrowing the transaction holding it.
pub(crate) struct Admitted<'op, 'db> {
    tx: &'op mut Transaction<'db, Postgres>,
    access: Access,
    agent: i32,
}

pub(crate) enum ReadOutcome {
    Complete(String),
    Search(Box<PendingSearch>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    query: String,
    #[serde(default)]
    language: String,
    #[serde(default)]
    domain: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    path_prefix: String,
    #[serde(default = "default_limit")]
    limit: usize,
}

impl Query {
    fn filters(&self) -> SearchFilters<'_> {
        SearchFilters {
            language: &self.language,
            domain: &self.domain,
            kind: &self.kind,
            path_prefix: &self.path_prefix,
            limit: self.limit,
        }
    }
}

const fn default_limit() -> usize {
    10
}

impl Admitted<'_, '_> {
    pub(crate) async fn read(
        self,
        sources: &Sources,
        arguments: Map<String, Value>,
    ) -> Result<ReadOutcome, Error> {
        let response = match self.access {
            Access::Catalogue => {
                if !arguments.is_empty() {
                    return Err(Error::InvalidArguments);
                }
                let corpus = sources.corpus().await?;
                let key = configured_embeddings::current(self.tx)
                    .await
                    .map_err(|_| Error::Operation)?
                    .map(|model| model.key());
                let catalogue = documentation::catalogue(corpus, key.as_deref(), self.tx)
                    .await
                    .map_err(|_| Error::Operation)?;
                serde_json::to_string(&catalogue).map_err(|_| Error::Operation)?
            }
            Access::Search => {
                let mut query: Query = serde_json::from_value(Value::Object(arguments))
                    .map_err(|_| Error::InvalidArguments)?;
                query.query = documentation::validate_query(&query.query, query.filters())
                    .map_err(|_| Error::InvalidArguments)?
                    .to_owned();
                let corpus = sources.snapshot().await?;
                if let Some(model) = configured_embeddings::current(self.tx)
                    .await
                    .map_err(|_| Error::Operation)?
                {
                    return Ok(ReadOutcome::Search(Box::new(PendingSearch {
                        agent: self.agent,
                        query,
                        corpus: corpus.clone(),
                        model,
                    })));
                }
                search(self.tx, corpus, &query, EmbeddingQuery::Disabled).await?
            }
            Access::ReadSource(permit) => {
                let request = documentation_read::parse(arguments)?;
                permit.read(sources.corpus().await?, request)?
            }
        };
        Ok(ReadOutcome::Complete(response))
    }
}

async fn search(
    tx: &mut Transaction<'_, Postgres>,
    corpus: &Corpus,
    query: &Query,
    embedding: EmbeddingQuery<'_>,
) -> Result<String, Error> {
    let result = documentation::search(corpus, &query.query, query.filters(), embedding, tx)
        .await
        .map_err(|_| Error::Operation)?;
    serde_json::to_string(&result).map_err(|_| Error::Operation)
}

/// The request and corpus are frozen while the configured provider runs.
/// This object is not a grant to read any search result.
pub(crate) struct PendingSearch {
    agent: i32,
    query: Query,
    corpus: Arc<Corpus>,
    model: ConfiguredEmbedding,
}

impl PendingSearch {
    pub(crate) async fn embed_after_commit(
        self,
        tx: Transaction<'_, Postgres>,
        encryption: Option<&Encryption>,
    ) -> Result<EmbeddedSearch, sqlx::Error> {
        tx.commit().await?;
        let key = self.model.key();
        let vector = self
            .model
            .embed(
                encryption,
                vec![self.query.query.clone()],
                Duration::from_secs(5),
            )
            .await
            .ok()
            .filter(|result| result.len() == 1)
            .and_then(|mut result| result.pop());
        Ok(EmbeddedSearch {
            agent: self.agent,
            query: self.query,
            corpus: self.corpus,
            key,
            vector,
        })
    }
}

pub(crate) struct EmbeddedSearch {
    agent: i32,
    query: Query,
    corpus: Arc<Corpus>,
    key: String,
    vector: Option<Vec<f32>>,
}

impl EmbeddedSearch {
    pub(crate) async fn finish(
        self,
        tx: &mut Transaction<'_, Postgres>,
        agent: i32,
    ) -> Result<String, Error> {
        if self.agent != agent {
            return Err(Error::Denied);
        }
        // Recheck both current tool grants under fresh locks, even if the
        // provider failed. A revoked caller never gets a lexical fallback.
        let admitted = Operation::Search.admit(tx, agent).await?;
        let embedding = if let Some(vector) = &self.vector {
            match configured_embeddings::current(admitted.tx)
                .await
                .map_err(|_| Error::Operation)?
            {
                Some(model) if model.key() == self.key => EmbeddingQuery::Vector {
                    model_key: &self.key,
                    value: vector,
                },
                Some(_) => EmbeddingQuery::ProviderUnavailable,
                None => EmbeddingQuery::Disabled,
            }
        } else {
            EmbeddingQuery::ProviderUnavailable
        };
        search(admitted.tx, &self.corpus, &self.query, embedding).await
    }
}
