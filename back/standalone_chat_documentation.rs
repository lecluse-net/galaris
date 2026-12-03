//! Connect the authorized Chat tool to the documentation shipped in the image.

use std::{future::Future, path::Path, pin::Pin};

use galaris_conversation::standalone_round::LocalReadPort;
use galaris_database::{Error, PgConnection, Settings};
use galaris_documentation::{Corpus, DISTRIBUTION_ROOT, catalogue, load_corpus};
use serde_json::Value;
use tokio::sync::OnceCell;

pub(crate) struct ShippedCatalogue {
    settings: Settings,
    corpus: OnceCell<Corpus>,
}

impl ShippedCatalogue {
    pub(crate) fn new(settings: Settings) -> Self {
        Self {
            settings,
            corpus: OnceCell::new(),
        }
    }
}

impl LocalReadPort for ShippedCatalogue {
    fn documentation_catalog<'a>(
        &'a self,
        db: &'a mut PgConnection,
    ) -> Pin<Box<dyn Future<Output = Result<Value, Error>> + Send + 'a>> {
        Box::pin(async move {
            let corpus = self
                .corpus
                .get_or_try_init(|| async {
                    tokio::task::spawn_blocking(|| load_corpus(Path::new(DISTRIBUTION_ROOT)))
                        .await
                        .map_err(|error| {
                            Error::Protocol(format!("load the shipped documentation: {error}"))
                        })?
                        .map_err(|error| Error::Protocol(error.to_string()))
                })
                .await?;
            let model_key = galaris_llm::embedding_identity::current_key(db, &self.settings)
                .await
                .map_err(Error::Protocol)?;
            catalogue(db, corpus, model_key.as_deref())
                .await
                .map_err(|error| match error {
                    galaris_documentation::Error::Database(_, source) => source,
                    other => Error::Protocol(other.to_string()),
                })
        })
    }
}
