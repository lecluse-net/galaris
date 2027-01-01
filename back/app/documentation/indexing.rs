//! Run one bounded repair batch for the packaged documentation corpus.

use std::{fmt, sync::Arc, time::Duration};

use sqlx::PgPool;
use tokio::time::{self, Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use crate::core::{crypto::Encryption, events::{Reply, Request}};

use super::{SearchError, Snapshots, search::index_embeddings};

pub static INDEX_NEEDED: Request<for<'a> fn(&'a mut sqlx::PgConnection) -> Reply<'a, Result<bool, ()>>> =
    Request::new("documentation.index_needed");

pub struct EmbeddingModel {
    pub key: String,
    pub embed: Box<dyn for<'a> FnOnce(Option<&'a Encryption>, Vec<String>)
        -> Reply<'a, Result<Vec<Vec<f32>>, ()>> + Send>,
}

pub static EMBEDDING_MODEL: Request<for<'a> fn(&'a mut sqlx::PgConnection)
    -> Reply<'a, Result<Option<EmbeddingModel>, sqlx::Error>>> =
    Request::new("documentation.embedding_model");

const PERIOD: Duration = Duration::from_secs(30);
const FIRST_RETRY: Duration = Duration::from_secs(60);
const MAX_RETRY: Duration = Duration::from_secs(600);
const BATCH_SIZE: usize = 8;

#[derive(Default)]
struct Cooldown {
    until: Option<Instant>,
    delay: Duration,
}

impl Cooldown {
    fn active(&self, now: Instant) -> bool {
        self.until.is_some_and(|until| now < until)
    }

    fn failed(&mut self, now: Instant) -> Duration {
        self.delay = (self.delay * 2).clamp(FIRST_RETRY, MAX_RETRY);
        self.until = Some(now + self.delay);
        self.delay
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Idle,
    Busy,
    CoolingDown,
    Indexed(u64),
    RetryAfter(Duration),
}

#[derive(Debug)]
enum Error {
    Index(SearchError),
    Source(super::SourceError),
    Policy,
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Index(_) => "Documentation index operation failed",
            Self::Source(_) => "Packaged documentation could not be loaded",
            Self::Policy => "The documentation catalog's account policy could not be checked",
        })
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Index(error) => Some(error),
            Self::Source(error) => Some(error),
            Self::Policy => None,
        }
    }
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        Self::Index(error.into())
    }
}

struct Indexer {
    sources: Snapshots,
    cooldown: Cooldown,
}

impl Indexer {
    fn new(sources: Snapshots) -> Self {
        Self {
            sources,
            cooldown: Cooldown::default(),
        }
    }

    async fn tick(
        &mut self,
        pool: &PgPool,
        encryption: Option<&Encryption>,
        now: impl Fn() -> Instant,
    ) -> Result<Outcome, Error> {
        if self.cooldown.active(now()) {
            return Ok(Outcome::CoolingDown);
        }
        let mut tx = pool.begin().await?;
        #[cfg(all(test, galaris_server))]
        crate::bind_domain_adapters();
        if !INDEX_NEEDED.emit(&mut *tx)
            .await
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
            .map_err(|_| Error::Policy)?
        {
            return Ok(Outcome::Idle);
        }
        let Some(model) = EMBEDDING_MODEL.emit(&mut *tx)
            .await
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))??
        else {
            return Ok(Outcome::Idle);
        };
        // Python and Rust share this transaction lock. Neither another worker
        // nor release refresh waits on a provider while holding passage locks.
        let acquired: bool = sqlx::query_scalar(
            "SELECT pg_try_advisory_xact_lock(hashtextextended('galaris-documentation-index', 0))",
        )
        .fetch_one(&mut *tx)
        .await?;
        if !acquired {
            return Ok(Outcome::Busy);
        }
        let corpus = self.sources.current().await.map_err(Error::Source)?;
        let key = model.key;
        let update = index_embeddings(&corpus, &key, BATCH_SIZE, &mut tx, |texts| async move {
            (model.embed)(encryption, texts)
                .await
                .map_err(|_| SearchError::Provider)
        })
        .await;
        match update {
            Ok(count) => {
                tx.commit().await?;
                self.cooldown = Cooldown::default();
                Ok(Outcome::Indexed(count))
            }
            Err(SearchError::Provider) => {
                tx.rollback().await?;
                Ok(Outcome::RetryAfter(self.cooldown.failed(now())))
            }
            Err(error) => Err(Error::Index(error)),
        }
    }
}

/// Keep lexical reads available while semantic maintenance is slow or failing.
/// Worker cancellation or a tick deadline drops its transaction and lock.
pub async fn serve_indexing(
    pool: PgPool,
    encryption: Option<Arc<Encryption>>,
    sources: Snapshots,
    shutdown: CancellationToken,
) {
    let mut timer = time::interval(PERIOD);
    timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut indexer = Indexer::new(sources);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            _ = timer.tick() => {},
        }
        let outcome = tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            outcome = indexer.tick(&pool, encryption.as_deref(), Instant::now) => outcome,
        };
        match outcome {
            Ok(Outcome::RetryAfter(delay)) => tracing::warn!(
                retry_seconds = delay.as_secs(),
                "Documentation embeddings deferred; lexical search is still available"
            ),
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "Documentation index tick failed"),
        }
    }
}

#[cfg(all(test, galaris_server))]
#[path = "tests/indexing/mod.rs"]
mod tests;
