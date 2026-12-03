//! Standalone convergence of inherited Memory metadata.

use galaris_database::{Acquire, query};
use galaris_dbadmin::native_action::sql_diagnostic;
use galaris_dbadmin::native_data::{Catalogue, ReconcileContext, ReconcileEvent};

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_reconciler(
        "app.memory", "app.memory.temporal_timezone", &[], true, retire_temporal_timezones,
    )?;
    catalogue.register_reconciler(
        "app.memory", "app.memory.catalogue_editability", &[], true, upgrade_catalogue_editability,
    )
}

async fn retire_temporal_timezones(context: ReconcileContext<'_>) -> Result<(), String> {
    let database = context.database;
    let mut connection = database.connect_for_write("galaris-dbadmin-memory-timezone").await?;
    let mut tx = connection.begin().await
        .map_err(|error| sql_diagnostic(database, "begin Memory temporal timezone repair", &error))?;
    // Both current and historical canonical dates retain every calendar field.
    // The remaining occurrences are old temporal snapshots in provenance.
    for (table, embedded) in [
        ("memory_items", false), ("memory_revisions", false),
        ("memory_items", true), ("memory_revisions", true),
        ("memory_candidates", true), ("memory_sources", true),
    ] {
        // The interpolation is restricted to this closed table list.
        let change = if embedded {
            "SET metadata = jsonb_set(metadata, '{temporal}', (metadata -> 'temporal') - 'timezone')
             WHERE jsonb_typeof(metadata -> 'temporal') = 'object' AND (metadata -> 'temporal') ? 'timezone'"
        } else {
            "SET temporal = temporal - 'timezone' WHERE temporal ? 'timezone'"
        };
        let sql = format!("UPDATE public.{table} {change}");
        query(&sql).execute(&mut *tx).await
            .map_err(|error| sql_diagnostic(database, "retire a legacy Memory temporal timezone", &error))?;
    }
    tx.commit().await.map_err(|error| sql_diagnostic(database, "commit Memory temporal timezone repair", &error))?;
    (context.report)(ReconcileEvent::Progress)
}

async fn upgrade_catalogue_editability(context: ReconcileContext<'_>) -> Result<(), String> {
    let database = context.database;
    let mut connection = database.connect_for_write("galaris-dbadmin-catalogue-editability").await?;
    let mut tx = connection.begin().await
        .map_err(|error| sql_diagnostic(database, "begin Memory catalogue editability repair", &error))?;
    // The marker is the durable evidence of the one-time upgrade. A later
    // read-only choice is independent of it and must survive subsequent runs.
    query(
        "UPDATE public.memory_items
         SET read_only = false, metadata = metadata || jsonb_build_object('catalogue_editable', true)
         WHERE managed_source_kind = 'file_catalogue' AND node_kind IN ('file', 'directory')
           AND (metadata ->> 'catalogue_editable')::boolean IS NOT TRUE",
    )
    .execute(&mut *tx).await
    .map_err(|error| sql_diagnostic(database, "upgrade inherited Memory catalogue editability", &error))?;
    tx.commit().await.map_err(|error| sql_diagnostic(database, "commit Memory catalogue editability repair", &error))?;
    (context.report)(ReconcileEvent::Progress)
}
