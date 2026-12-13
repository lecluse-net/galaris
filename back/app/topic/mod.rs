use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::modules::Module;

mod catalogue;
pub(crate) mod change;
mod content;
mod edit;
mod models;
mod privileges;
mod read;
pub(crate) mod resources;
mod router;
pub(crate) mod tools;

pub(crate) use router::routes;
pub(crate) use edit::ensure_memory;

/// Bound the catalogue visible to a live, closed-choice topic decision.
/// The request embeds descriptions, so the caller rechecks the shortlist
/// before both transport and publication.
pub(crate) async fn shortlist(
    db: &mut Transaction<'_, Postgres>,
    activity: &str,
) -> Result<std::collections::BTreeMap<String, String>, sqlx::Error> {
    let rows=sqlx::query_as::<_,(String,String)>(
        "WITH terms AS(SELECT plainto_tsquery('simple',left($1,4000)) AS q)
         SELECT t.id::text,jsonb_build_object('title',t.title,'description',left(t.description,1000),
               'keywords',left(t.keywords::text,500))::text
         FROM topics t CROSS JOIN terms WHERE t.deleted_at IS NULL
         ORDER BY ts_rank(to_tsvector('simple',concat_ws(' ',t.title,left(t.description,4000),left(t.keywords::text,1000))),terms.q) DESC,
            t.updated_at DESC NULLS LAST,t.id LIMIT 100 FOR SHARE OF t")
        .bind(activity).fetch_all(&mut **db).await?;
    Ok(rows.into_iter().collect())
}

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.topic")
};

pub(crate) async fn lock_existing(
    db: &mut Transaction<'_, Postgres>,
    topic_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let topic = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.topics WHERE id = $1 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(topic_id)
    .fetch_optional(&mut **db)
    .await?;
    Ok(topic.is_some())
}
