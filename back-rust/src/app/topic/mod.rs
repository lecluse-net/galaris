use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::modules::Module;

mod models;
mod privileges;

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
