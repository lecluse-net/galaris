mod cache;
mod directory;
mod models;
mod policy;

pub use directory::directory;
pub use policy::{
    Collaborator, Grant, Kind, Level, Policy, Principal, SingleGrantUpdate, State, Update,
    UpdateError, transfer_grants,
};

pub use cache::OBJECTS;
pub use models::MODELS;
pub const RECONCILERS: &[&crate::core::dbadmin::module_actions::ModuleReconciler] =
    &[&cache::REBUILD];

pub async fn agent_readers(
    db: &mut sqlx::PgConnection,
    share: uuid::Uuid,
) -> Result<Vec<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT agent_id FROM public.share_effective_access WHERE share_id=$1 AND agent_id IS NOT NULL",
    ).bind(share).fetch_all(db).await
}
