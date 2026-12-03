//! `documentation_search` result owner. Services and LLM provide narrow ports.

use std::{future::Future, pin::Pin};

use galaris_database::{Error as DatabaseError, Postgres, Transaction};
use serde::Deserialize;

use crate::{Corpus, Error, Search, SearchResult, search, unicode::space};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSearch {
    pub query: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub domain: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub path_prefix: String,
    #[serde(default = "default_limit")]
    pub limit: i32,
}

fn default_limit() -> i32 {
    10
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Grant {
    Allowed,
    Denied,
    Busy,
}

#[derive(Debug)]
pub enum AgentSearchError {
    Denied,
    Busy,
    Invalid(&'static str),
    Authorization(DatabaseError),
    Search(Error),
}

impl std::fmt::Display for AgentSearchError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Denied => out.write_str(
                "Active documentation_catalog and documentation_search grants are required.",
            ),
            Self::Busy => out.write_str("The documentation grants could not be verified now."),
            Self::Invalid(message) => out.write_str(message),
            Self::Authorization(_) => {
                out.write_str("The current documentation grants could not be read.")
            }
            Self::Search(error) => std::fmt::Display::fmt(error, out),
        }
    }
}

impl std::error::Error for AgentSearchError {}

pub(super) fn require(grant: Result<Grant, DatabaseError>) -> Result<(), AgentSearchError> {
    match grant.map_err(AgentSearchError::Authorization)? {
        Grant::Allowed => Ok(()),
        Grant::Denied => Err(AgentSearchError::Denied),
        Grant::Busy => Err(AgentSearchError::Busy),
    }
}

pub type GrantCheck<'a> = Pin<Box<dyn Future<Output = Result<Grant, DatabaseError>> + Send + 'a>>;

pub trait SearchAuthority: Send + Sync {
    /// Also validate the invocation's sealed agent/account context here when
    /// the transport requires one. The final locking check is inside the same
    /// transaction the caller will use to persist its receipt.
    fn revalidate<'a>(
        &'a self,
        tx: &'a mut Transaction<'_, Postgres>,
        agent: i32,
    ) -> GrantCheck<'a>;
}

/// Bound to the trusted invocation agent, not a model argument. It is not a
/// result or a substitute for reauthorizing before handing data to the model.
pub struct PreparedAgentSearch {
    agent: i32,
    options: Search,
}

impl PreparedAgentSearch {
    pub(super) fn semantic_key(&self) -> Option<&str> {
        self.options.model_key.as_deref()
    }
}

pub(super) fn validate(args: &AgentSearch) -> Result<(), AgentSearchError> {
    let query = args.query.trim_matches(space);
    if query.is_empty() || args.query.chars().count() > 1000 || !(1..=50).contains(&args.limit) {
        return Err(AgentSearchError::Invalid(
            "Use a query of 1–1000 characters and a limit of 1–50 results.",
        ));
    }
    if !matches!(args.language.as_str(), "" | "fr" | "en" | "und")
        || !matches!(
            args.kind.as_str(),
            "" | "documentation" | "decision" | "plan"
        )
    {
        return Err(AgentSearchError::Invalid(
            "Unsupported documentation language or source kind.",
        ));
    }
    Ok(())
}

/// The authorization future must conclude its short transaction before it
/// returns. Provider lookup/HTTP then runs with no Service or Chat lock held.
/// No provider error payload, URL or credential enters the search result.
pub async fn prepare_agent_search<A, E, ProviderError>(
    agent: i32,
    args: AgentSearch,
    authorize: impl FnOnce(i32) -> A,
    embed: impl FnOnce(String) -> E,
) -> Result<PreparedAgentSearch, AgentSearchError>
where
    A: Future<Output = Result<Grant, DatabaseError>>,
    E: Future<Output = Result<Option<(String, Vec<f32>)>, ProviderError>>,
{
    require(authorize(agent).await)?;
    validate(&args)?;
    let mut options = Search {
        query: args.query,
        language: args.language,
        domain: args.domain,
        kind: args.kind,
        path_prefix: args.path_prefix,
        limit: usize::try_from(args.limit).expect("bounded positive limit"),
        model_key: None,
        query_vector: None,
        degradation_reason: None,
    };
    match embed(options.query.clone()).await {
        Ok(Some((key, vector)))
            if !key.is_empty()
                && (1..=16_000).contains(&vector.len())
                && vector.iter().all(|coordinate| coordinate.is_finite()) =>
        {
            options.model_key = Some(key);
            options.query_vector = Some(vector);
        }
        Ok(None) => {}
        Ok(Some(_)) | Err(_) => {
            options.degradation_reason = Some("semantic_provider_unavailable".into());
        }
    }
    Ok(PreparedAgentSearch { agent, options })
}

pub async fn finish_agent_search(
    tx: &mut Transaction<'_, Postgres>,
    corpus: &Corpus,
    prepared: PreparedAgentSearch,
    authority: &impl SearchAuthority,
) -> Result<SearchResult, AgentSearchError> {
    let result = search(tx, corpus, &prepared.options)
        .await
        .map_err(AgentSearchError::Search)?;
    require(authority.revalidate(tx, prepared.agent).await)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use std::future::ready;

    use super::*;
    use serde_json::json;

    #[test]
    fn model_arguments_cannot_select_an_agent_or_semantic_index() {
        for field in [
            "agent_id",
            "connection_id",
            "model_key",
            "query_vector",
            "degradation_reason",
        ] {
            let mut input = json!({"query": "guide"});
            input[field] = json!(1);
            assert!(serde_json::from_value::<AgentSearch>(input).is_err());
        }
        let input: AgentSearch = serde_json::from_value(json!({"query": "guide"})).unwrap();
        assert_eq!(input.limit, 10);
    }

    #[test]
    fn check_live_grants_and_limits_before_embedding_and_redact_provider_errors() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let arguments =
            |query, limit| serde_json::from_value(json!({"query": query, "limit": limit})).unwrap();
        for (grant, query, limit) in [
            (Grant::Denied, "authoritative", 6),
            (Grant::Busy, "authoritative", 6),
            (Grant::Allowed, "  ", 6),
            (Grant::Allowed, "authoritative", 51),
        ] {
            let result = runtime.block_on(prepare_agent_search(
                41,
                arguments(query, limit),
                |agent| {
                    assert_eq!(agent, 41);
                    ready(Ok(grant))
                },
                |_| {
                    panic!("the embedding port must not be invoked");
                    #[allow(unreachable_code)]
                    ready(Ok::<Option<(String, Vec<f32>)>, ()>(None))
                },
            ));
            assert!(match grant {
                Grant::Denied => matches!(result, Err(AgentSearchError::Denied)),
                Grant::Busy => matches!(result, Err(AgentSearchError::Busy)),
                Grant::Allowed => matches!(result, Err(AgentSearchError::Invalid(_))),
            });
        }
        let prepared = runtime
            .block_on(prepare_agent_search(
                41,
                arguments("guide", 5),
                |_| ready(Ok(Grant::Allowed)),
                |text| {
                    assert_eq!(text, "guide");
                    ready(Err::<Option<(String, Vec<f32>)>, _>(
                        "synthetic private provider diagnostic",
                    ))
                },
            ))
            .unwrap();
        assert_eq!(prepared.agent, 41);
        assert_eq!(
            prepared.options.degradation_reason.as_deref(),
            Some("semantic_provider_unavailable")
        );
        assert!(prepared.options.model_key.is_none() && prepared.options.query_vector.is_none());
    }
}
