//! Initial exposure defaults for Calendar tools. Operators own existing overrides.

use galaris_database::{Settings, query};
use galaris_dbadmin::{
    dataset_merge::{Counts, transactional},
    native_action::sql_diagnostic,
    native_data::Catalogue,
};

const FUNCTION_DEFAULTS: &str = "app.calendar.personal_function_defaults";
const TOOLS: &[&str] = &[
    "calendar_create_event",
    "calendar_update_event",
    "calendar_delete_event",
    "calendar_action_set",
];

const INSERT_MISSING: &str = "
    WITH calendar AS (
        SELECT id FROM public.services WHERE code = 'calendar' FOR KEY SHARE
    )
    INSERT INTO public.service_function_state (service_id, capability_kind, function_name, state, enabled)
    SELECT calendar.id, 'tool', defaults.name, 'enabled', true
    FROM calendar CROSS JOIN unnest($1::text[]) AS defaults(name)
    WHERE NOT EXISTS (
        SELECT 1 FROM public.service_function_state AS current
        WHERE current.service_id = calendar.id
          AND current.capability_kind = 'tool'
          AND current.function_name = defaults.name
    )
    ON CONFLICT (service_id, capability_kind, function_name) DO NOTHING";

async fn personal_function_defaults(database: &Settings) -> Result<Counts, String> {
    transactional(database, async |tx| {
        // Avoid allocating IDs on a replay. The unique constraint also protects
        // administrator writes concurrent with the initial creation.
        let inserted = query(INSERT_MISSING)
            .bind(TOOLS)
            .execute(&mut **tx)
            .await
            .map_err(|error| sql_diagnostic(database, "initialize Calendar tool defaults", &error))?
            .rows_affected();
        Ok(Counts::from_writes(inserted, 0))
    })
    .await
}

pub fn register_data(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_dataset(
        "app.calendar",
        FUNCTION_DEFAULTS,
        &["app.services.mandatory.services"],
        true,
        personal_function_defaults,
    )
}
