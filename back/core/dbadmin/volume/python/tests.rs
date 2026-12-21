use super::*;
use serde_json::json;

fn fixture() -> Value {
    let env = json!({
        "APP_ENV":"prod","POSTGRES_HOST":"postgres","POSTGRES_PORT":"5432",
        "POSTGRES_DB":"garden","POSTGRES_USER":"gardener","POSTGRES_PASSWORD":"private=test",
        "ENCRYPTION_MASTER_KEY":"private-synthetic-key"
    });
    let root =
        json!({"type":"volume","source":"app","target":"/data","volume":{"subpath":"tenant"}});
    let config = json!({
        "name":"orchard","networks":{"galaris_net":{"name":"orchard-net"}},
        "volumes":{"app":{"name":"orchard_data"},"db":{"name":"orchard_database"}},
        "services":{
            "backend":{"environment":env,"volumes":[root,{"type":"bind","source":"/disk/files","target":"/data/files"}]},
            "back":{"environment":env,"networks":{"galaris_net":null}},
            "ssh-executor":{"volumes":[root]},
            "postgres":{"environment":env,"volumes":[{"type":"volume","source":"db","target":"/var/lib/postgresql/data"}]}
        }
    });
    let service = |name: &str| {
        json!({
            "Config":{
                "Labels":{
                    "com.docker.compose.project":"orchard",
                    "com.docker.compose.project.working_dir":"/orchard",
                    "com.docker.compose.project.config_files":"/orchard/compose.yaml,/orchard/compose.override.yaml",
                    "com.docker.compose.service":name,"com.docker.compose.oneoff":"False"
                },
                "User":"app","Entrypoint":["/app/entrypoint.sh"],
                "Env":["APP_ENV=prod","POSTGRES_HOST=postgres","POSTGRES_PORT=5432","POSTGRES_DB=garden",
                       "POSTGRES_USER=gardener","POSTGRES_PASSWORD=private=test","ENCRYPTION_MASTER_KEY=private-synthetic-key"]
            },
            "State":{"Status":"exited"},
            "NetworkSettings":{"Networks":{"orchard-net":{}}},
            "Mounts":[{"Type":"volume","RW":true,"Name":"orchard_data","Destination":"/data"}],
            "HostConfig":{"Mounts":[{"Target":"/data","VolumeOptions":{"Subpath":"tenant"}}]}
        })
    };
    let mut previous = service("backend");
    previous["Mounts"]
        .as_array_mut()
        .unwrap()
        .push(json!({"Type":"bind","Source":"/disk/files","Destination":"/data/files","RW":true}));
    let mut pg = service("postgres");
    pg["Mounts"] = json!([{"Type":"volume","Name":"orchard_database","Destination":"/var/lib/postgresql/data","RW":true}]);
    json!([
        config,
        [previous, service("frontend"), service("ssh-executor"), pg]
    ])
}

#[test]
fn pins_the_original_database_network_files_and_executor_without_disclosing_credentials() {
    let input = fixture();
    let result = layout(&input, "/orchard", "orchard").unwrap();
    assert_eq!(
        result,
        "network orchard-net\nvolume orchard_data\nbind /disk/files\nvolume orchard_database\n"
    );
    let mut upgrade = fixture();
    upgrade[0]["services"]["postgres"]["image"] = json!("pgvector/pgvector:pg19@sha256:982950097fbc56a7e66f3e2a064d767c7421bd58cf879d9ea1e4be403e2bb837");
    upgrade[0]["services"]["postgres"]["volumes"][0]["target"] = json!("/var/lib/postgresql");
    upgrade[1][3]["Config"]["Env"].as_array_mut().unwrap().push(json!("PG_MAJOR=17"));
    assert_eq!(layout(&upgrade, "/orchard", "orchard").unwrap(), result);
    upgrade[1][3]["Mounts"][0]["Name"] = json!("different");
    assert!(layout(&upgrade, "/orchard", "orchard").is_err());
    for (path, value) in [
        ("/0/name", json!("different")),
        ("/0/services/back/environment/POSTGRES_DB", json!("another")),
        (
            "/0/services/backend/environment/ENCRYPTION_MASTER_KEY",
            json!("private-different"),
        ),
        (
            "/0/services/backend/volumes/0/volume/subpath",
            json!("other"),
        ),
        (
            "/0/services/backend/volumes/1/source",
            json!("/disk/another"),
        ),
        ("/0/networks/galaris_net/name", json!("another")),
        (
            "/1/0/Config/Labels/com.docker.compose.project.working_dir",
            json!("/other"),
        ),
        (
            "/1/0/Config/Labels/com.docker.compose.oneoff",
            json!("True"),
        ),
        (
            "/1/0/Config/Labels/com.docker.compose.project.config_files",
            json!("/orchard/compose.yaml,/bundle/compose.release.yaml"),
        ),
        ("/1/0/Config/User", json!("root")),
        ("/1/0/State/Status", json!("running")),
        ("/1/0/Mounts/0/RW", json!(false)),
        ("/1/0/Mounts/1/Destination", json!("/data/other")),
        ("/1/1/State/Status", json!("running")),
        ("/1/2/Mounts/0/Name", json!("other")),
        ("/1/3/Mounts/0/Name", json!("different")),
        (
            "/1/3/Config/Env/5",
            json!("POSTGRES_PASSWORD=private-different"),
        ),
    ] {
        let mut changed = input.clone();
        *changed.pointer_mut(path).unwrap() = value;
        let error = layout(&changed, "/orchard", "orchard").expect_err(path);
        assert!(!error.contains("private"), "{path}");
    }
}

#[test]
fn external_database_requires_an_existing_external_installation() {
    let mut input = fixture();
    input[0]["services"]
        .as_object_mut()
        .unwrap()
        .remove("postgres");
    input[1].as_array_mut().unwrap().pop();
    assert!(layout(&input, "/orchard", "orchard").is_err());
    let env = input[1][0]["Config"]["Env"].as_array_mut().unwrap();
    env.push(json!("POSTGRES_MODE=external"));
    assert!(layout(&input, "/orchard", "orchard").is_ok());
    input[1][0]["Config"]["Labels"]["io.galaris.deployment"] = json!("coexistence-v1");
    assert!(layout(&input, "/orchard", "orchard").is_err());
}
