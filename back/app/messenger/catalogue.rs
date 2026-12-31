//! The installed bridges are immutable. Activation belongs to the instance
//! configuration and must be checked independently for each operation.
use std::sync::LazyLock;

use serde::Serialize;
use sqlx::{Postgres, Transaction};

use crate::{app::connection::messenger_account::matches_protocol, core::params};

pub(super) const CHANNELS: &str = "MESSENGER_ENABLED_CHANNELS";

#[derive(Serialize)]
pub(super) struct Bridge {
    service: &'static str,
    label: &'static str,
    settings: Vec<Param>,
    params: Vec<Param>,
}

#[derive(Serialize)]
struct Param {
    key: &'static str,
    label: &'static str,
    #[serde(rename = "type")]
    kind: &'static str,
    required: bool,
    default: &'static str,
    description: &'static str,
}

fn param(key: &'static str, label: &'static str, description: &'static str) -> Param {
    Param {
        key,
        label,
        description,
        required: true,
        default: "",
        kind: match key {
            "token" | "password" | "access_token" | "app_secret" | "verify_token" => "password",
            _ => "string",
        },
    }
}

pub(super) fn bridges() -> &'static [Bridge] {
    static BRIDGES: LazyLock<Vec<Bridge>> = LazyLock::new(|| {
        vec![
            Bridge {
                service: "internal",
                label: "Chat",
                settings: vec![],
                params: vec![],
            },
            Bridge {
                service: "mail",
                label: "Mail",
                settings: vec![],
                params: vec![],
            },
            Bridge {
                service: "one_bot",
                label: "OneBot 11",
                settings: vec![param(
                    "platform",
                    "Platform",
                    "OneBot adapter platform shared by the Tool",
                )],
                params: vec![
                    param(
                        "user_id",
                        "User Id",
                        "Bot identifier on the OneBot platform",
                    ),
                    param("token", "Token", "OneBot reverse WebSocket token"),
                ],
            },
            Bridge {
                service: "matrix",
                label: "Matrix",
                settings: vec![param(
                    "homeserver",
                    "Homeserver",
                    "Matrix homeserver URL shared by the Tool",
                )],
                params: vec![
                    param(
                        "user_id",
                        "User Id",
                        "Matrix bot ID (for example @bot:example.org)",
                    ),
                    Param {
                        required: false,
                        ..param("token", "Token", "Long-lived access token")
                    },
                    Param {
                        required: false,
                        ..param(
                            "password",
                            "Password",
                            "Password used when no token is provided",
                        )
                    },
                ],
            },
            #[cfg(room_polling)]
            {
                use crate::bridge::room_polling::talk as provider;
                Bridge {
                    service: provider::PROTOCOL,
                    label: provider::LABEL,
                    settings: provider::SETTINGS.iter().map(|&(key,label,description)| param(key,label,description)).collect(),
                    params: provider::PARAMETERS.iter().map(|&(key,label,description)| param(key,label,description)).collect(),
                }
            },
            Bridge {
                service: "telegram",
                label: "Telegram",
                settings: vec![],
                params: vec![param("token", "Token", "Telegram BotFather token")],
            },
            Bridge {
                service: "whatsapp",
                label: "WhatsApp Cloud",
                settings: vec![
                    param(
                        "app_secret",
                        "App Secret",
                        "Meta application secret used to verify webhook signatures",
                    ),
                    param(
                        "verify_token",
                        "Verify Token",
                        "Token configured when registering the Meta webhook",
                    ),
                ],
                params: vec![
                    param(
                        "access_token",
                        "Access Token",
                        "Meta permanent access token",
                    ),
                    param(
                        "phone_number_id",
                        "Phone Number Id",
                        "WhatsApp Business phone number ID",
                    ),
                ],
            },
        ]
    });
    &BRIDGES[..]
}

pub(super) fn protocol(value: &str) -> Option<&'static str> {
    bridge_protocols()
        .map(|(kind, _)| kind)
        .find(|kind| matches_protocol(value, kind))
}

pub(super) async fn lock_channels(
    db: &mut Transaction<'_, Postgres>,
) -> Result<Option<String>, sqlx::Error> {
    params::lock_stored_value(db, CHANNELS).await
}

pub(super) fn enabled(configured: Option<&str>) -> Vec<&'static str> {
    let configured =
        serde_json::from_str::<Vec<serde_json::Value>>(configured.unwrap_or(r#"["internal"]"#))
            .unwrap_or_default();
    bridges()
        .iter()
        .map(|bridge| bridge.service)
        .filter(|kind| configured.iter().any(|entry| entry.as_str() == Some(*kind)))
        .collect()
}

pub(crate) fn bridge_definition(service: &str) -> Option<serde_json::Value> {
    let descriptor = bridges().iter().find(|bridge| bridge.service == service)?;
    serde_json::to_value(descriptor).ok()
}

pub(crate) fn bridge_protocols() -> impl Iterator<Item = (&'static str, &'static str)> {
    bridges()
        .iter()
        .map(|bridge| (bridge.service, bridge.label))
}
