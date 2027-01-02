//! Assemble the same HTTP surfaces for cross-domain conversation and messaging tests.
use crate::{
    app::{chat, conversation, messenger},
    core::{crypto::Encryption, http::AppState},
};
use axum::Router;
use sqlx::{Postgres, Transaction};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[cfg(room_polling)]
pub(crate) mod media {
    use crate::app::chat::incoming::Audio;
    use crate::bridge::room_polling::voice::MediaPeer;
    pub(crate) type Connection =
        <crate::app::voice::listeners::Call as crate::bridge::room_polling::voice::Session>::Peer;

    pub(crate) async fn publish() -> (Connection, String, Audio) {
        Connection::publish(vec![]).await.unwrap()
    }

    pub(crate) async fn subscribe(sdp: &str) -> (Connection, String, Audio) {
        Connection::subscribe(sdp, vec![]).await.unwrap()
    }
}

pub(crate) fn messages() -> Router<AppState> {
    chat::message_router::routes()
}

pub(crate) fn activity() -> Router<AppState> {
    messages().merge(chat::activity_router::routes())
}

pub(crate) fn activity_history() -> Router<AppState> {
    activity().merge(chat::history_router::routes())
}

pub(crate) fn deep() -> Router<AppState> {
    messages().merge(chat::deep_router::routes())
}

pub(crate) fn deep_history() -> Router<AppState> {
    messages().merge(chat::history_router::routes()).merge(chat::deep_router::routes())
}

pub(crate) fn rooms() -> Router<AppState> {
    chat::room_list_router::routes().merge(chat::history_router::routes())
}

pub(crate) async fn serve_external_text(state: AppState, shutdown: CancellationToken) {
    conversation::execution::serve_external_text(state, shutdown).await
}

pub(crate) async fn mode_enabled(tx: &mut Transaction<'_, Postgres>, room: Uuid) -> Result<bool, sqlx::Error> {
    conversation::deep_text_admission::mode_enabled(tx, room).await
}

pub(crate) async fn toggle(
    tx: &mut Transaction<'_, Postgres>,
    target: &messenger::native_input::Target,
    message: Uuid,
    enabled: bool,
    language: &str,
    encryption: Option<&Encryption>,
) -> Result<(), messenger::response::TextRejection> {
    conversation::deep_text_admission::toggle(tx, target, message, enabled, language, encryption).await
}
