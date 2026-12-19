//! Technical protocols available to the Service editor. Do not mix the
//! connection roles with settings owned by the Service itself.
use super::protocol_catalogue::{self, Protocol};
use crate::{
    app::{file_share, messenger, plugin},
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
};
use axum::{Json, Router, extract::State, http::HeaderMap, routing::get};
use serde_json::{Value, json};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/services/capabilities", get(list))
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Value>>, ApiError> {
    authorize::require_any(
        &state.pool,
        &actor,
        &headers,
        &["SERVICE_ACCESS", "SERVICE_EDIT"],
    )
    .await?;
    let extensions = plugin::active_file_protocols(&state.pool).await?;
    catalogue(&extensions).map(Json)
}

fn settings(code: &str, protocol: &Protocol) -> Result<(Value, Value), ApiError> {
    let mut parameters = json!({});
    let mut connection = json!({});
    for (order, p) in protocol.parameters.iter().enumerate() {
        if code == "mail" && p.name == "poll_interval_s" {
            continue;
        }
        let mut definition = p.definition(code, order);
        let mut local = false;
        for binding in protocol
            .bindings
            .iter()
            .filter(|b| b.legacy_parameter == p.name)
        {
            local = true;
            let mut item = json!({
                "parameter":binding.parameter,"legacy_parameter":p.name,
                "label":format!("services.connectionParamLabels.{}",binding.role),
                "definition":definition,
            });
            if binding.login_label {
                item["definition"]["label"] = json!("services.connectionParamLabels.login");
                item["definition"]["description"] = json!("");
            }
            if let Some(section) = &binding.section {
                item["section"] = json!(format!("services.protocolSections.{section}"));
            }
            connection[&binding.role] = item;
        }
        if !local {
            if code == "mail" {
                let section = if p.name.starts_with("smtp_") || p.name.starts_with("max_") {
                    "smtp"
                } else {
                    "imap"
                };
                definition["section"] = json!(format!("services.protocolSections.{section}"));
            }
            parameters[&p.name] = definition;
        }
    }
    if connection.as_object().map(|map| map.len()) != Some(protocol.bindings.len()) {
        return Err(ApiError::internal());
    }
    Ok((parameters, connection))
}

fn catalogue(extensions: &[(String, String)]) -> Result<Vec<Value>, ApiError> {
    let source = protocol_catalogue::catalogue().map_err(|_| ApiError::internal())?;
    let mut result = Vec::new();
    for (code, standard) in [
        ("mcp", &["http", "sse", "stdio"][..]),
        ("api", &["rest"]),
        ("file_share", &["affine", "nextcloud", "samba"]),
        (
            "messenger",
            &[
                "matrix",
                "nextcloud_talk",
                "one_bot",
                "telegram",
                "whatsapp",
            ],
        ),
        ("listener", &["webhook"]),
        ("mail", &["imap_smtp"]),
        ("calendar", &["caldav"]),
        ("contact", &["carddav"]),
    ] {
        let choices = match code {
            "file_share" => {
                let mut protocols: Vec<(&str, &str)> = file_share::bridge_protocols();
                protocols.extend(
                    extensions
                        .iter()
                        .map(|(key, label)| (key.as_str(), label.as_str())),
                );
                protocols
            }
            "messenger" => messenger::bridge_protocols()
                .into_iter()
                .filter(|(key, _)| !matches!(*key, "internal" | "mail"))
                .collect(),
            _ => standard.iter().map(|&name| (name, name)).collect(),
        };
        let (parameters, connection) = match code {
            "mail" => settings(code, &source.mail)?,
            "calendar" => settings(code, &source.calendar)?,
            "contact" => settings(code, &source.contact)?,
            _ => (json!({}), json!({})),
        };
        let protocols=choices.into_iter().map(|(key,label)|{
            let builtin=standard.contains(&key);
            let label=if builtin{format!("services.protocolLabels.{key}")}else if label.is_empty(){key.to_owned()}else{label.to_owned()};
            json!({"value":format!("{key}.{code}"),"capability":code,"label":label,"builtin":builtin,
                 "parameters":parameters,"connection_parameters":connection})
        }).collect::<Vec<_>>();
        result.push(json!({"code":code,"label":format!("services.capabilityLabels.{code}"),"builtin":true,"protocols":protocols}));
    }
    Ok(result)
}

#[test]
fn editor_separates_settings_from_shared_account_parameters_and_extensions() {
    let choices = catalogue(&[("synthetic.storage".into(), "Synthetic storage".into())]).unwrap();
    let protocol = |name: &str| {
        choices
            .iter()
            .flat_map(|item| item["protocols"].as_array().unwrap())
            .find(|row| row["value"] == name)
    };
    assert_eq!(choices.len(), 8);
    let book = protocol("carddav.contact").unwrap();
    assert_eq!(book["parameters"]["base_url"]["type"], "string");
    assert_eq!(book["connection_parameters"]["login"]["parameter"], "login");
    assert_eq!(book["connection_parameters"]["password"]["definition"]["type"], "password");
    assert!(protocol("mail.messenger").is_none());
    assert!(protocol("internal.messenger").is_none());
    let extension = protocol("synthetic.storage.file_share").unwrap();
    assert_eq!(extension["builtin"], false);
    assert_eq!(extension["label"], "Synthetic storage");
    let mail = protocol("imap_smtp.mail").unwrap();
    let connection = &mail["connection_parameters"];
    for field in [
        "password",
        "email_address",
        "allowed_mailboxes",
        "approver_user_id",
        "poll_interval_s",
    ] {
        assert!(mail["parameters"].get(field).is_none());
    }
    assert_eq!(
        mail["parameters"]["max_attachment_mb"]["section"],
        "services.protocolSections.smtp"
    );
    assert_eq!(connection["imap_username"]["parameter"], "login");
    assert_eq!(connection["smtp_username"]["definition"]["description"], "");
    assert_eq!(connection["imap_password"]["parameter"], "password");
    assert_eq!(connection["smtp_password"]["parameter"], "password");
    assert_eq!(
        connection["allowed_mailboxes"]["definition"]["widget"],
        "mail_folder_tree"
    );
    let calendar = protocol("caldav.calendar").unwrap();
    assert_eq!(
        calendar["connection_parameters"]["username"]["parameter"],
        "login"
    );
    assert_eq!(
        calendar["parameters"]["slot_step_minutes"]["type"],
        "integer"
    );
}
