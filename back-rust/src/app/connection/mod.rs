use crate::{core::dbadmin::schema_projection::SchemaProjection, modules::Module};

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
