//! Editor operations dispatched only after galaris-exec authenticates the request.
use galaris_exec::authentication::AuthorizedCommand;
use uuid::Uuid;

use crate::installations;

mod editor_bundle;
pub(crate) mod editor_runtime;
pub(crate) mod editor_transport;
mod sandbox;

pub(crate) fn execute(
    installation: &str,
    connection_directory: &str,
    command: AuthorizedCommand,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if command.argv == ["editor", "proxy"] && command.stdin.is_empty() {
        editor_transport::forward(installation, connection_directory, None)?;
        return Ok(());
    }
    if command.argv == ["editor", "check"] {
        let checkout = serde_json::from_slice(&command.stdin)?;
        editor_runtime::check(installation, connection_directory, &checkout)?;
        println!("{}", serde_json::json!({"sandbox": "ready"}));
        return Ok(());
    }
    if command.argv == ["editor", "prepare"] {
        let (_, connection, release) =
            editor_runtime::release(installation, connection_directory)?;
        let _installation = editor_runtime::use_installation(&connection)?;
        editor_bundle::prepare(&release, &command.stdin)?;
        println!("{}", serde_json::json!({"editor": "prepared"}));
        return Ok(());
    }
    if let [_, action, session] = command.argv.as_slice() {
        if action == "preflight" && command.stdin.is_empty() {
            let mode = match session.as_str() {
                "read" => sandbox::Mode::Read,
                "edit" => sandbox::Mode::Edit,
                _ => return Err("Invalid editor preflight mode".into()),
            };
            editor_runtime::preflight(installation, connection_directory, mode)?;
            println!("{}", serde_json::json!({"sandbox": "ready"}));
            return Ok(());
        }
        if action == "serve" || action == "start" {
            let checkout = serde_json::from_slice(&command.stdin)?;
            editor_runtime::serve(
                installation,
                connection_directory,
                Uuid::parse_str(session)?,
                &checkout,
                action == "start",
            )?;
            if action == "start" {
                println!("{}", serde_json::json!({"state": "starting"}));
            }
            return Ok(());
        }
        if action == "proxy" && command.stdin.is_empty() {
            let (_, connection, _) =
                editor_runtime::release(installation, connection_directory)?;
            let _lock = editor_runtime::use_installation(&connection)?;
            installations::require_active(&connection, installation)?;
            editor_transport::forward(
                installation,
                connection_directory,
                Some(Uuid::parse_str(session)?),
            )?;
            return Ok(());
        }
        if matches!(action.as_str(), "touch" | "stop" | "navigate") {
            let available = editor_runtime::control(
                installation,
                connection_directory,
                action,
                Uuid::parse_str(session)?,
                &command.stdin,
            )?;
            println!("{}", serde_json::json!({"available": available}));
            return Ok(());
        }
    }
    Err("Unsupported galaris-exec operation".into())
}
