//! Auth-free core of the shipped documentation. Transports own live grants.

pub mod agent_search;
pub mod chat_search;
mod catalogue;
mod corpus;
mod readiness;
mod search;
mod unicode;

pub use catalogue::{ROOT_URI, catalogue};
pub use corpus::{Corpus, DISTRIBUTION_ROOT, Page, Passage, load_corpus};
pub use readiness::{Check, Ready, offline_check, refresh};
pub use search::{Search, SearchHit, SearchResult, search};

mod protocol;
pub use protocol::run_index_command;

#[derive(Debug)]
pub enum Error {
    Corpus(String),
    Database(&'static str, galaris_database::Error),
    Transaction(String),
    Timeout,
}

impl std::fmt::Display for Error {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Corpus(message) | Self::Transaction(message) => out.write_str(message),
            Self::Database(phase, cause) => {
                if let Some(code) = cause.as_database_error().and_then(|error| error.code()) {
                    // The PostgreSQL DETAIL can include titles and text of
                    // failed rows. Keep this durable diagnostic data-free.
                    write!(out, "{phase}: SQLSTATE {code}")
                } else {
                    write!(out, "{phase}: {cause}")
                }
            }
            Self::Timeout => out.write_str("refresh exceeded 120 seconds"),
        }
    }
}

impl std::error::Error for Error {}

fn invalid(message: impl Into<String>) -> Error {
    Error::Corpus(message.into())
}
