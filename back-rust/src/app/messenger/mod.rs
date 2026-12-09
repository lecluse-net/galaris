use crate::modules::Module;
use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

pub(crate) mod external_delivery;
pub(crate) mod external_ingress;
pub(crate) mod inbound_work;
mod models;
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
mod privileges;
pub(crate) mod setup_status;

/// Project the live Messenger evidence for a stored part in a lateral query.
/// The caller supplies the JSON part as part.value and the selected Agent as $1.
/// Results contain only hashes and an attachment check, never the message body.
pub(crate) fn conversation_evidence_part_sql() -> &'static str {
    include_str!("conversation_evidence.sql")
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
