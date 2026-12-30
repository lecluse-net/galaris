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
