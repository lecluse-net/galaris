use super::{Images, Result, selected};
use serde_json::Value;

pub(super) fn validate(images: &Images, config: &Value) -> Result<()> {
    let services = &config["services"];
    for (name, component, required) in [
        ("rust-backend", "rust-back", true),
        ("frontend", "front", true),
        ("browser-executor", "browser-executor", false),
        ("browser-secrets", "browser-executor", false),
        ("ssh-executor", "ssh-executor", false),
        ("code-executor", "code-executor", false),
        ("code-secrets", "code-executor", false),
    ] {
        if !required && services.get(name).is_none() {
            continue;
        }
        let service = &services[name];
        if service["image"] != selected(images, component)?
            || !service["build"].is_null()
            || service["pull_policy"] != "never"
        {
            return Err(
                format!("Effective Compose must pin the qualified image for {name}").into(),
            );
        }
        let dependencies = &service["depends_on"];
        if required
            && (dependencies.get("backend").is_some()
                || dependencies
                    .as_array()
                    .is_some_and(|items| items.iter().any(|d| d == "backend")))
        {
            return Err(format!("{name} must not depend on offline tools").into());
        }
    }
    let rust = &services["rust-backend"];
    if !rust["command"].as_array().is_some_and(Vec::is_empty) {
        return Err("The release must start the Rust server without arguments".into());
    }
    crate::core::storage::validate_backend_environment(
        &services["backend"]["environment"],
        &rust["environment"],
    )?;
    Ok(())
}
