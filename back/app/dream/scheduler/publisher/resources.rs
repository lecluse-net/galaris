//! Discovery counts only. Retry and running receipts are reported separately.
use crate::app::llm::configured_embeddings;
use sqlx::PgConnection;

pub(super) async fn counts(db: &mut PgConnection) -> Result<[i64; 5], sqlx::Error> {
    let model = configured_embeddings::current(db).await?.map(|m| m.key());
    pending(db, model.as_deref()).await
}

async fn pending(db: &mut PgConnection, model: Option<&str>) -> Result<[i64; 5], sqlx::Error> {
    let (documents, datasets, indexes, document_topics, dataset_topics) =
        sqlx::query_as::<_, (i64, i64, i64, i64, i64)>(include_str!("resources.sql"))
            .bind(model)
            .fetch_one(db)
            .await?;
    Ok([
        documents,
        datasets,
        indexes,
        document_topics,
        dataset_topics,
    ])
}

#[cfg(test)]
mod tests;
