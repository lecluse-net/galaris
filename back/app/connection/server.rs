//! Server registration and integration test composition.
use crate::{core::dbadmin::schema_projection::SchemaProjection, modules::Module};

#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_app_connection::*;
#[cfg(any(test, galaris_coverage))]
include!("mod.rs");

mod models;
mod privileges;
mod singleton_migration;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[&singleton_migration::MIGRATE_SINGLETON_UNIQUENESS],
    schema_projections: &[(
        singleton_migration::MIGRATE_SINGLETON_UNIQUENESS.key,
        SchemaProjection::RetireUnique(singleton_migration::LEGACY_UNIQUE),
    )],
    ..Module::new("app.connection")
};
