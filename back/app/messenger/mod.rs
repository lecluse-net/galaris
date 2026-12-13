use crate::modules::Module;
use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

mod archived_accounts;
mod contact_rebuild;
pub(crate) use contact_rebuild::rebuild_contacts;
mod download;
pub(crate) use download::{download_archive, resolve as resolve_archive, Attachment as ArchivedAttachment};
pub(crate) mod service_deleted;
pub(crate) mod clarification;
pub(crate) use archived_accounts::{archived_accounts, remote_archives, verify_archive, VerifiedArchive, with_archive_accounts};
pub(crate) mod external_delivery;
pub(crate) mod external_ingress;
pub(crate) mod inbound_work;
pub(crate) mod listeners;
mod models;
pub(crate) mod process_choices;
pub(crate) mod choices;
pub(crate) mod interaction_answer;
pub(crate) mod native_events;
pub(crate) mod native_fork;
pub(crate) mod native_history;
pub(crate) mod native_input;
pub(crate) mod native_preferences;
pub(crate) mod native_read_marker;
pub(crate) mod native_recipients;
pub(crate) mod native_reply;
pub(crate) mod native_resources;
pub(crate) mod native_room;
pub(crate) mod native_room_list;
pub(crate) mod unread;
mod privileges;
pub(crate) mod requests;
pub(crate) mod remote;
mod router;
pub(crate) use router::{bridge_protocols, bridge_definition, routes, test_saved_connection, active_messenger_route, search_agent_users, DirectoryUser};
pub(crate) mod setup_status;

/// Project the live Messenger evidence for a stored part in a lateral query.
/// The caller supplies the JSON part as part.value and the selected Agent as $1.
/// Results contain only hashes and an attachment check, never the message body.
pub(crate) fn conversation_evidence_part_sql() -> &'static str {
    include_str!("conversation_evidence.sql")
}

/// Check the archived Messenger descriptor for an already matched conversation
/// part. No row means the Service needs a different provider resolver.
pub(crate) fn agent_archived_attachment_sql() -> &'static str {
    include_str!("agent_archived_attachment.sql")
}

/// Validate a single external attachment against the same live account evidence
/// for catalogue previews and agent metadata requests.
pub(crate) async fn check_archive(
    db: &mut sqlx::PgConnection,
    agent: i32,
    connection: i32,
    uri: &str,
    key: Option<&crate::core::params::crypto::Encryption>,
    verified: &[VerifiedArchive],
) -> Result<bool, sqlx::Error> {
    let accounts = archived_accounts(db, agent, key, verified).await?;
    let check = with_archive_accounts(&catalogue_attachment_sql(), "$4::jsonb");
    let sql = format!("SELECT ({check}) FROM (SELECT $2::text AS uri) entry
        CROSS JOIN (SELECT split_part($2,'://',1) AS service_code,$3::integer AS connection_id) binding");
    sqlx::query_scalar(&sql)
        .bind(agent)
        .bind(uri)
        .bind(connection)
        .bind(json!(accounts))
        .fetch_one(db)
        .await
}

/// Recheck the journal URI of one selected File Share catalogue binding.
pub(crate) fn catalogue_attachment_sql() -> String {
    include_str!("catalogue_attachment.sql")
        .replace("/* archive part */", conversation_evidence_part_sql())
        .replace("/* archive account */", agent_archived_attachment_sql())
        .replace("/* Chat account */", agent_chat_attachment_sql())
}

/// Resolve one selected Agent's live Chat attachment from `source.uri`. The
/// caller binds the Agent as `$1`. A confirmed row carries its registered file
/// identity and size. Legacy filenames are resolved only within
/// recent room history. No row denies the source.
pub(crate) fn agent_chat_attachment_sql() -> &'static str {
    include_str!("agent_chat_attachment.sql")
}

pub(crate) async fn notify_message(
    db: &mut Transaction<'_, Postgres>,
    room: Uuid,
    message: Uuid,
    is_new: bool,
) -> Result<(), sqlx::Error> {
    if is_new {
        native_events::publish(db, native_events::NewMessage { room, message }).await?;
    }
    notify_chat_message(db, room, &message.to_string(), is_new).await
}

async fn notify_chat_message(
    db: &mut Transaction<'_, Postgres>,
    room: Uuid,
    message: &str,
    is_new: bool,
) -> Result<(), sqlx::Error> {
    let room_name = format!("ChatRoom:{room}");
    let data = json!({"room_id":room, "message_id":message, "is_new":is_new});
    for event in ["chat.personal_message", "chat.message"] {
        crate::core::websocket::notify(db, event, Some(&room_name), data.clone()).await?;
    }
    Ok(())
}

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.messenger")
};

/// Check only identifiers from the historical Chat store. Disabling an
/// account or hiding a message does not authorize removal of its payload.
#[cfg(target_os = "linux")]
pub(crate) async fn retained_chat_files(
    db: &mut sqlx::PgConnection,
    ids: &[Uuid],
) -> Result<std::collections::HashSet<Uuid>, sqlx::Error> {
    let rows = sqlx::query_scalar(
        "SELECT f.id FROM public.messenger_files f
         JOIN public.connections c ON c.id=f.connection_id
         JOIN public.services s ON s.id=c.service_id
         WHERE f.id=ANY($1) AND s.code='chat'",
    )
    .bind(ids)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().collect())
}
