//! Repair historical copies without replacing canonical contact observations.

use galaris_database::{Acquire, query};
use galaris_dbadmin::native_action::sql_diagnostic;
use galaris_dbadmin::native_data::{Catalogue, ReconcileContext, ReconcileEvent};

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    let dependencies = &["app.memory.source_projections"];
    catalogue.register_reconciler(
        "app.memory", "app.memory.live_contacts", dependencies, true, retire_bodies,
    )?;
    catalogue.register_reconciler(
        "app.memory", "app.memory.internal_user_identities", dependencies, true, retire_redundant_aliases,
    )
}

async fn retire_bodies(context: ReconcileContext<'_>) -> Result<(), String> {
    let database = context.database;
    let mut connection = database.connect_for_write("galaris-dbadmin-live-contacts").await?;
    let mut tx = connection.begin().await
        .map_err(|error| sql_diagnostic(database, "begin live contact repair", &error))?;
    // Both current and historized rows follow the same live read model. Keep
    // their identity, history, provider references, and meaningful edit date.
    query(
        "UPDATE public.memory_items
         SET content = NULL, content_type = 'text', media_type = 'application/json', content_profile_version = NULL
         WHERE source_managed AND managed_source_kind = 'messenger_contact'
           AND (content IS NOT NULL OR content_type <> 'text' OR media_type <> 'application/json'
                OR content_profile_version IS NOT NULL)",
    )
    .execute(&mut *tx).await
    .map_err(|error| sql_diagnostic(database, "retire obsolete current contact bodies", &error))?;
    query(
        "UPDATE public.memory_revisions revision
         SET content = NULL, content_type = 'text', media_type = 'application/json', content_profile_version = NULL
         FROM public.memory_items contact
         WHERE contact.id = revision.item_id AND contact.source_managed AND contact.managed_source_kind = 'messenger_contact'
           AND (revision.content IS NOT NULL OR revision.content_type <> 'text' OR revision.media_type <> 'application/json'
                OR revision.content_profile_version IS NOT NULL)",
    )
    .execute(&mut *tx).await
    .map_err(|error| sql_diagnostic(database, "retire obsolete historical contact bodies", &error))?;
    tx.commit().await.map_err(|error| sql_diagnostic(database, "commit live contact repair", &error))?;
    (context.report)(ReconcileEvent::Progress)
}

async fn retire_redundant_aliases(context: ReconcileContext<'_>) -> Result<(), String> {
    let database = context.database;
    let mut connection = database.connect_for_write("galaris-dbadmin-contact-aliases").await?;
    let mut tx = connection.begin().await
        .map_err(|error| sql_diagnostic(database, "begin internal contact alias repair", &error))?;
    // An address in any other namespace, owner, or contact is independent.
    query(
        "DELETE FROM public.memory_contact_identities legacy
         USING public.memory_contact_identities canonical
         WHERE legacy.owner_agent_id = canonical.owner_agent_id
           AND legacy.contact_item_id = canonical.contact_item_id
           AND legacy.identity_kind = 'messenger' AND legacy.namespace = 'internal'
           AND canonical.identity_kind = 'galaris_user' AND canonical.namespace = 'galaris'
           AND canonical.external_id = canonical.galaris_user_id::text
           AND legacy.external_id = 'user:' || canonical.galaris_user_id::text",
    )
    .execute(&mut *tx).await
    .map_err(|error| sql_diagnostic(database, "retire redundant internal contact aliases", &error))?;
    tx.commit().await.map_err(|error| sql_diagnostic(database, "commit internal contact alias repair", &error))?;
    (context.report)(ReconcileEvent::Progress)
}
