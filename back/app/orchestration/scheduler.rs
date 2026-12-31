//! Drive domain admissions and projections alongside the physical queue.
//! Both loops share the existing rollout guard and shutdown signal.
use super::analysis_read;
use crate::{
    app::{
        conversation::{self, work_command::queue as chat_work_queue},
        inference::{store::InferenceStore, worker},
        signals,
    },
    core::crypto::Encryption,
};
use sqlx::PgPool;
use std::{sync::Arc, time::Duration};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

pub(crate) async fn serve(
    pool: PgPool,
    encryption: Option<Arc<Encryption>>,
    shutdown: CancellationToken,
) {
    tokio::join!(
        worker::serve(pool.clone(), encryption.clone(), shutdown.clone()),
        coordinate(pool, encryption, shutdown),
    );
}

async fn coordinate(
    pool: PgPool,
    encryption: Option<Arc<Encryption>>,
    shutdown: CancellationToken,
) {
    let store = InferenceStore::new(pool.clone());
    // Subscribe before discovery. An empty queue keeps Clock's five-minute
    // recovery scan unless the database reports an earlier lease. Busy pages,
    // failed discoveries and listener loss keep the short recovery cadence.
    let recovery = Duration::from_secs(5);
    let mut topic_clock = signals::TOPICS.clock(recovery);
    let mut analysis_clock = signals::ANALYSIS.clock(recovery);
    let mut cancellations = signals::ANALYSIS.clock(recovery);
    let mut conversations = signals::CONVERSATION.clock(recovery);
    let mut chat_work = signals::CHAT_WORK.clock(recovery);
    let mut queued_work_items = None;
    let mut admissions = JoinSet::new();
    let mut analysis = JoinSet::new();
    let mut topics = JoinSet::new();
    let cache = analysis_read::analyze::Cache::default();
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = topic_clock.tick(), if topics.is_empty() => {
                let (pool, store, key) = (pool.clone(), store.clone(), encryption.clone());
                topics.spawn(async move {
                    crate::app::dream::live::tick(&pool, &store, key.as_deref()).await
                });
            }
            Some(result) = topics.join_next(), if !topics.is_empty() => {
                match result {
                    Ok(Ok((true, _))) => topic_clock.retry(),
                    Ok(Ok((false, next))) => topic_clock.deadline(Ok(next)),
                    Ok(Err(error)) => {
                        topic_clock.retry();
                        tracing::warn!(%error, "Could not advance live topic classification");
                    }
                    Err(error) => {
                        topic_clock.retry();
                        tracing::warn!(%error, "Live topic worker stopped");
                    }
                }
            }
            _ = analysis_clock.tick(), if analysis.is_empty() => {
                let (pool, store, cache) = (pool.clone(), store.clone(), cache.clone());
                analysis.spawn(async move {
                    analysis_read::analyze::tick_cached(&pool, &store, &cache).await
                });
            }
            // A long PDF conversion must not block other cancellations.
            _ = cancellations.tick() => {
                match analysis_read::drain_with_deadline(&pool).await {
                    Ok((0, next)) => cancellations.deadline(Ok(next)),
                    Ok(_) => cancellations.retry(),
                    Err(error) => {
                        cancellations.retry();
                        tracing::warn!(%error, "Could not settle cancelled document analyses");
                    }
                }
            }
            Some(result) = analysis.join_next(), if !analysis.is_empty() => {
                match result {
                    Ok(Ok((true, _))) => analysis_clock.retry(),
                    Ok(Ok((false, next))) => analysis_clock.deadline(Ok(next)),
                    Ok(Err(error)) => {
                        analysis_clock.retry();
                        tracing::warn!(%error, "Could not advance document analysis");
                    }
                    Err(error) => {
                        analysis_clock.retry();
                        tracing::warn!(%error, "Document analysis worker stopped");
                    }
                }
            }
            _ = conversations.tick() => {
                match conversation::execution::recover_terminal(&pool, &store, encryption.as_deref()).await {
                    Ok(true) => conversations.retry(),
                    Ok(false) => {}
                    Err(error) => {
                        conversations.retry();
                        tracing::warn!(%error, "Could not project completed conversation inferences");
                    }
                }
            }
            // A page of room and admission checks must not delay the very
            // inferences that release capacity. Keep a single ordered drain.
            _ = chat_work.tick(), if admissions.is_empty() => {
                let (pool, store, key) = (pool.clone(), store.clone(), encryption.clone());
                admissions.spawn(async move {
                    chat_work_queue::drain(&pool, &store, key.as_deref(), queued_work_items).await
                });
            }
            Some(result) = admissions.join_next(), if !admissions.is_empty() => {
                match result {
                    Ok(Ok((cursor, busy))) => {
                        queued_work_items = cursor;
                        if busy {
                            chat_work.retry();
                        }
                    }
                    Ok(Err(error)) => {
                        chat_work.retry();
                        tracing::warn!(%error, "Could not admit queued Chat WorkItems");
                    }
                    Err(error) => {
                        chat_work.retry();
                        tracing::warn!(%error, "Chat admission worker stopped");
                    }
                }
            }
        }
    }
    while admissions.join_next().await.is_some() {}
}
