//! Text delivery contracts shared with Conversation. Keep persisted worker and
//! receipt identifiers stable across deployments.
use crate::app::inference::contracts::InferenceError;

#[derive(Clone, Copy)]
pub(crate) struct Channel {
    pub protocol: &'static str,
    pub worker: &'static str,
    pub owner: &'static str,
    pub label: &'static str,
    pub author_parameter: &'static str,
    pub unconfirmed: &'static str,
    pub groups: bool,
    pub early_receipt: Option<&'static str>,
}

pub(crate) const CHANNELS: [Channel; 4 + cfg!(room_polling) as usize] = [
    Channel {
        protocol: "telegram", worker: "rust-telegram-text", owner: "rust-telegram-delivery",
        label: "Telegram", unconfirmed: "Telegram delivery unconfirmed",
        author_parameter: "user_id",
        groups: true, early_receipt: None,
    },
    Channel {
        protocol: "matrix", worker: "rust-matrix-text", owner: "rust-matrix-delivery",
        label: "Matrix", unconfirmed: "Matrix delivery unconfirmed",
        author_parameter: "user_id",
        groups: true, early_receipt: None,
    },
    Channel {
        protocol: "whatsapp", worker: "rust-whatsapp-text", owner: "rust-whatsapp-delivery",
        label: "WhatsApp", unconfirmed: "WhatsApp delivery unconfirmed",
        author_parameter: "user_id",
        groups: false, early_receipt: None,
    },
    #[cfg(room_polling)]
    {
        use crate::bridge::room_polling::talk as provider;
        Channel {
            protocol: provider::PROTOCOL, worker: provider::WORKER, owner: provider::OWNER,
            label: provider::LABEL, author_parameter: provider::AUTHOR,
            unconfirmed: provider::UNCONFIRMED, early_receipt: Some(provider::RECEIPT), groups: true,
        }
    },
    Channel {
        protocol: "one_bot", worker: "rust-one-bot-text", owner: "rust-one-bot-delivery",
        label: "OneBot", unconfirmed: "OneBot delivery unconfirmed",
        author_parameter: "user_id",
        groups: true, early_receipt: Some("awaiting_one_bot_receipt"),
    },
];

impl Channel {
    pub(crate) fn from_platform(value: &str) -> Result<Self, InferenceError> {
        CHANNELS.into_iter().find(|c| c.protocol == value).ok_or(InferenceError::Forbidden)
    }
}

pub(crate) fn author_parameter(service: &str) -> &'static str {
    CHANNELS.iter()
        .find(|channel| crate::app::connection::messenger_account::matches_protocol(service, channel.protocol))
        .map_or("user_id", |channel| channel.author_parameter)
}
