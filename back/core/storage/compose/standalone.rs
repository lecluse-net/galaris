//! Offline validation of the DbAdmin and standalone Compose models. The input
//! contains credentials. Diagnostics may name a setting, never its value.
use serde_json::Value;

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

// The release and runtime checks share the same empty-value semantics.
const REQUIRED: &[&str] = &[
    "POSTGRES_HOST",
    "POSTGRES_PORT",
    "POSTGRES_DB",
    "POSTGRES_USER",
    "ENCRYPTION_MASTER_KEY",
];
const MAY_BE_EMPTY: &[&str] = &[
    "POSTGRES_PASSWORD",
    "APP_ENV",
    "APP_HOST",
    "WEBRTC_TURN_MODE",
    "WEBRTC_TURN_PORT",
    "WEBRTC_TURN_TTL_SECONDS",
    "WEBRTC_ICE_URLS",
    "WEBRTC_TURN_HOST",
    "WEBRTC_TURN_RELAY_IP_RESOLVED",
    "WEBRTC_TURN_SHARED_SECRET",
];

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

pub(crate) fn validate_backend_environment(
    reference: &Value,
    runtime: &Value,
) -> Result<(), String> {
    for &name in REQUIRED.iter().chain(MAY_BE_EMPTY) {
        let expected = reference[name].as_str();
        if (expected.is_none_or(str::is_empty) && REQUIRED.contains(&name))
            || runtime[name] != reference[name]
        {
            return Err(format!(
                "Check {name} in the source, DbAdmin and standalone Compose settings"
            ));
        }
    }
    if reference["APP_ENV"] != "dev"
        && reference["ENCRYPTION_MASTER_KEY"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .chars()
            .count()
            < 32
    {
        return Err("ENCRYPTION_MASTER_KEY must contain at least 32 characters".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn models() -> [Value; 2] {
        let mut env = json!({});
        for key in REQUIRED {
            env[*key] = json!("fixture");
        }
        for key in MAY_BE_EMPTY {
            env[*key] = json!("");
        }
        env["ENCRYPTION_MASTER_KEY"] = json!("synthetic fixture with at least 32 characters");
        let mut base = json!({"services":{"backend":{"environment":env,"volumes":[{"type":"volume","target":"/data","source":"app"}]}}});
        let mut companion = super::super::storage_overlay(&base, "123:456").unwrap();
        let mut overlay = standalone_storage_overlay(&base, "123:456").unwrap();
        companion["services"]["back"]["environment"] = env.clone();
        base["services"]["back"] = companion["services"]["back"].clone();
        let rust = &mut overlay["services"]["back"];
        rust["environment"] = env;
        rust["command"] = json!([]);
        overlay["services"]["frontend"] = json!({});
        [base, overlay]
    }

    #[test]
    fn standalone_without_ssh_gives_code_only_the_original_data_root() {
        let [mut base, default] = models();
        assert!(default["services"].get("code-executor").is_none());
        base["services"]["code-executor"] = json!({});
        let enabled = standalone_storage_overlay(&base, "123:456").unwrap();
        assert_eq!(enabled["services"]["code-executor"]["volumes"][0]["source"], "app");
        base["services"]["back"]["environment"]["SSH_EXECUTOR_ENABLED"] = json!("false");
        for root in [
            json!({"type":"volume","target":"/data","source":"app","volume":{"subpath":"tenant","nocopy":true}}),
            json!({"type":"bind","target":"/data","source":"/srv/app","bind":{"create_host_path":false}}),
        ] {
            base["services"]["backend"]["volumes"] = json!([
                root, {"type":"bind","target":"/data/files","source":"/srv/files"}
            ]);
            let overlay = standalone_storage_overlay(&base, "123:456").unwrap();
            assert_eq!(overlay["services"]["code-executor"]["volumes"], json!([root]));
        }
    }

    #[test]
    fn standalone_compose_requires_matching_targets_without_exposing_credentials() {
        validate_standalone_compose(models()).unwrap();
        for index in 0..=1 {
            for setting in REQUIRED.iter().chain(MAY_BE_EMPTY) {
                let mut pair = models();
                pair[index]["services"]["back"]["environment"][*setting] =
                    json!("private-fixture");
                let error = validate_standalone_compose(pair).unwrap_err();
                assert!(error.contains(*setting) && !error.contains("private-fixture"));
            }
        }
        for mode in ["dev", "DEV", "demo", ""] {
            let mut pair = models();
            for service in pair
                .iter_mut()
                .flat_map(|config| config["services"].as_object_mut().unwrap().values_mut())
            {
                if let Some(env) = service.get_mut("environment") {
                    env["APP_ENV"] = json!(mode);
                    env["ENCRYPTION_MASTER_KEY"] = json!("short");
                }
            }
            assert_eq!(validate_standalone_compose(pair).is_ok(), mode == "dev");
        }
    }

    #[test]
    fn standalone_compose_keeps_the_operators_chat_bind_and_companion_read_only() {
        let config = json!({"services":{"backend":{"volumes":[
            {"type":"volume","target":"/data","source":"app"},
            {"type":"bind","target":"/data/chat","source":"/synthetic/blobs"}
        ]}}});
        let companion = super::super::storage_overlay(&config, "123:456").unwrap();
        let server = standalone_storage_overlay(&config, "123:456").unwrap();
        let location = "/services/back/volumes/6";
        assert_eq!(companion.pointer(location).unwrap()["read_only"], true);
        let mount = server.pointer(location).unwrap();
        assert_eq!(mount["source"], "/synthetic/blobs");
        assert_eq!(mount["read_only"], false);
        assert_eq!(mount["bind"]["create_host_path"], false);
        let mut pair = models();
        pair[1]
            .pointer_mut(location)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("read_only");
        validate_standalone_compose(pair).unwrap();
    }

    #[test]
    fn standalone_compose_rejects_extra_api_or_altered_storage() {
        for (path, value) in [
            ("/services/back/command", json!(["serve-pilot"])),
            ("/services/back/user", json!("0:0")),
            ("/services/back/volumes/0/source", json!("other")),
            ("/services/back/volumes/6/read_only", json!(true)),
            (
                "/services/back/volumes/6/volume/subpath",
                json!("files"),
            ),
            ("/services/frontend", Value::Null),
        ] {
            let mut pair = models();
            *pair[1].pointer_mut(path).unwrap() = value;
            assert!(validate_standalone_compose(pair).is_err());
        }
        let mut pair = models();
        pair[0]["services"]["back"]["volumes"][6]["read_only"] = json!(false);
        assert!(validate_standalone_compose(pair).is_err());
        let mut pair = models();
        pair[1]["services"]["backend"] = json!({});
        assert!(validate_standalone_compose(pair).is_err());
    }
}
