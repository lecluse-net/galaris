//! Offline validation of the DbAdmin and standalone Compose models. The input
//! contains credentials. Diagnostics may name a setting, never its value.
use serde_json::Value;
use super::environment::validate_backend_environment;
#[cfg(test)]
use super::environment::{MAY_BE_EMPTY, REQUIRED};

/// Reuse the validated mount sources, UID and read-only container filesystem.
/// Only standalone owns cleanup of the historical Chat directories.
pub(crate) fn standalone_storage_overlay(
    config: &Value,
    identity: &str,
) -> Result<Value, &'static str> {
    let mut overlay = super::storage_overlay(config, identity)?;
    let chat = overlay["services"]["back"]["volumes"]
        .as_array_mut()
        .and_then(|mounts| {
            mounts
                .iter_mut()
                .find(|volume| volume["target"] == "/data/chat")
        })
        .ok_or("Missing Chat mount")?;
    chat["read_only"] = Value::Bool(false);
    // Code uses the same data root whether or not the local SSH service runs.
    if config["services"].get("code-executor").is_some() {
        overlay["services"]["code-executor"]["volumes"] =
            serde_json::json!([super::mount(config, "/data")?]);
    }
    Ok(overlay)
}

pub(crate) fn validate_standalone_compose([base, standalone]: [Value; 2]) -> Result<(), String> {
    let services = &standalone["services"];
    let rust = &services["back"];
    if services.get("backend").is_some()
        || !services["frontend"].is_object()
        || !rust["command"].as_array().is_some_and(Vec::is_empty)
    {
        return Err("Expected only the configured Rust API and frontend".into());
    }
    let dbadmin = &base["services"]["back"];
    let identity = rust["user"]
        .as_str()
        .ok_or("Missing Rust storage identity")?;
    super::numeric_identity(identity)?;
    if dbadmin["user"] != identity || rust["read_only"] != true {
        return Err("Check the installed Rust UID:GID and read-only filesystem".into());
    }
    for root in super::ROOTS {
        let find = |service: &Value| {
            service["volumes"]
                .as_array()?
                .iter()
                .find(|volume| volume["target"] == root)
                .cloned()
        };
        let mut mount =
            find(rust).ok_or_else(|| format!("Missing Rust storage mount for {root}"))?;
        if mount["read_only"] == true {
            return Err(format!("Standalone storage must be writable for {root}"));
        }
        // Compose may omit read_only=false in its normalized configuration.
        if root == "/data/chat" {
            mount["read_only"] = Value::Bool(true);
        }
        if find(dbadmin).as_ref() != Some(&mount) {
            return Err(format!(
                "Check the DbAdmin and standalone storage mounts for {root}"
            ));
        }
    }
    let reference = &base["services"]["backend"]["environment"];
    validate_backend_environment(reference, &dbadmin["environment"])?;
    validate_backend_environment(reference, &rust["environment"])
}

#[cfg(test)]
#[path = "../tests/compose/standalone/mod.rs"]
mod tests;
