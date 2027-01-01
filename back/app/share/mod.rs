use crate::modules::Module;

mod cache;
mod directory;
mod models;
mod policy;

pub(crate) use directory::directory;
pub(crate) use policy::{
    Collaborator, Grant, Kind, Level, Policy, Principal, SingleGrantUpdate, State, Update,
    UpdateError, transfer_grants,
};

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    objects: cache::OBJECTS,
    reconcilers: &[&cache::REBUILD],
    ..Module::new("app.share")
};

pub(crate) async fn agent_readers(
    db: &mut sqlx::PgConnection,
    share: uuid::Uuid,
) -> Result<Vec<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT agent_id FROM public.share_effective_access WHERE share_id=$1 AND agent_id IS NOT NULL",
    ).bind(share).fetch_all(db).await
}
