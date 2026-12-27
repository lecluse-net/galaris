use super::*;

#[tokio::test]
async fn preflight_stops_on_a_silent_postgres_server() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let env = json!({
        "POSTGRES_HOST":"127.0.0.1","POSTGRES_PORT":listener.local_addr().unwrap().port().to_string(),
        "POSTGRES_DB":"demo","POSTGRES_USER":"demo","POSTGRES_PASSWORD":"synthetic",
        "DB_PROBE_TIMEOUT_SECONDS":"1"
    });
    let result = tokio::time::timeout(std::time::Duration::from_secs(3), empty_database(Some(&env)))
        .await.unwrap();
    assert_eq!(result.unwrap_err(), "PostgreSQL preflight timed out");
    let unlimited = json!({"DB_PROBE_TIMEOUT_SECONDS":"0"});
    assert_eq!(preflight(Some(&unlimited), async {
        tokio::task::yield_now().await;
        Err("original failure".into())
    }).await.unwrap_err(), "original failure");
}

fn config() -> Value {
    let data = json!({"type":"volume","source":"app","target":"/data"});
    json!({
        "name":"demo",
        "volumes":{"app":{"name":"demo_app"},"postgres_data":{"name":"demo_pg"}},
        "networks":{"default":{"name":"demo_default"}},
        "services":{
            "backend":{
                "environment":{"POSTGRES_DB":"demo","POSTGRES_USER":"demo","POSTGRES_PASSWORD":"synthetic-private","POSTGRES_HOST":"postgres","POSTGRES_PORT":"5432"},
                "volumes":[data, {"target":"/app","source":"/checkout","type":"bind"},
                    {"target":"/data/ssh-executor/run","source":"control","type":"volume","read_only":true}]
            },
            "back":{"user":"1003:1000"},
            "ssh-executor":{"volumes":[data]}
        }
    })
}

#[test]
fn fresh_deployment_without_ssh_preserves_the_application_volume() {
    let mut model = config();
    let expected = layout(&model, "demo").unwrap();
    model["services"].as_object_mut().unwrap().remove("ssh-executor");
    assert!(layout(&model, "demo").is_err());
    model["services"]["back"]["environment"]["SSH_EXECUTOR_ENABLED"] = json!("false");
    assert_eq!(layout(&model, "demo").unwrap(), expected);
}

#[test]
fn fresh_deployment_reports_only_resource_names_and_a_non_root_identity() {
    let mut model = config();
    let resources = layout(&model, "demo").unwrap();
    assert!(resources.contains("identity 1003:1000\n"));
    model["services"]["back"]["user"] = json!("0:1000");
    assert!(layout(&model, "demo").is_err());
    model["services"]["back"]
        .as_object_mut()
        .unwrap()
        .remove("user");
    assert!(
        layout(&model, "demo")
            .unwrap()
            .contains("identity 1000:1000\n")
    );
    assert!(resources.contains("database external\n"));
    assert!(!resources.contains("synthetic-private"));
    model["services"]["postgres"] = json!({
        "environment":{"POSTGRES_DB":"demo","POSTGRES_USER":"demo","POSTGRES_PASSWORD":"synthetic-private"},
        "volumes":[{"type":"volume","source":"postgres_data","target":"/var/lib/postgresql"}]
    });
    assert!(
        layout(&model, "demo")
            .unwrap()
            .contains("database embedded\n")
    );
    model["services"]["postgres"]["volumes"][0]["target"] = json!("/var/lib/postgresql/data");
    assert!(layout(&model, "demo").is_err());
    model["services"]["postgres"]["volumes"][0]["target"] = json!("/var/lib/postgresql");
    model["services"]["postgres"]["environment"]["POSTGRES_USER"] = json!("other");
    assert!(layout(&model, "demo").is_err());
    for id in [
        "0:12",
        "65534:65534",
        "1:0",
        "100:4294967295",
        "abc:12",
        "1:2:3",
    ] {
        assert!(identity(id).is_err());
    }
}

#[test]
fn fresh_deployment_refuses_ambiguous_or_previously_initialized_storage() {
    for (path, value) in [
        ("/name", json!("different")),
        ("/volumes/app/name", json!("demo_pg")),
        ("/volumes/app/external", json!(true)),
        ("/volumes/app/driver_opts", json!({"device":"external"})),
        ("/services/backend/volumes/0/read_only", json!(true)),
        (
            "/services/backend/volumes/0/volume",
            json!({"subpath":"existing"}),
        ),
        ("/services/ssh-executor/volumes/0/source", json!("other")),
        (
            "/services/backend/environment/AUTH_SECRET_KEY",
            json!("legacy"),
        ),
    ] {
        let mut model = config();
        let (parent, key) = path.rsplit_once('/').unwrap();
        model.pointer_mut(parent).unwrap()[key] = value;
        assert!(layout(&model, "demo").is_err(), "{path}");
    }
}

#[test]
fn volume_preparation_excludes_the_checkout_control_mount_and_credentials() {
    let mut model = config();
    model["services"]["backend"]["volumes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"source":"/mnt/$archive","target":"/data/files","type":"bind"}));
    assert!(
        layout(&model, "demo")
            .unwrap()
            .contains("bind /mnt/$archive\n")
    );
    let storage = overlay(&model).unwrap();
    assert!(storage.contains("!override") && storage.contains("/mnt/$$archive"));
    for private in ["synthetic-private", "/checkout", "ssh-executor"] {
        assert!(!storage.contains(private));
    }
    for path in [
        "/data",
        "/tmp/catalog",
        "/data/plugins/../files",
        "/data//files",
        "/data/plugins/",
    ] {
        assert!(validate_catalogue(path).is_err());
    }
}
