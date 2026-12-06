use crate::{core::dbadmin::schema_projection::SchemaProjection, modules::Module};

mod dbadmin;
mod legacy_task_admissions;
mod models;
mod privileges;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[&dbadmin::MIGRATE_CALENDAR_031],
    schema_projections: &[(
        dbadmin::MIGRATE_CALENDAR_031.key,
        SchemaProjection::ArchiveLegacy(dbadmin::ARCHIVE_PREVIEW),
    )],
    ..Module::new("app.calendar")
};
