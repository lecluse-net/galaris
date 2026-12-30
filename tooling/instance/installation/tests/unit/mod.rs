use super::*;
use serde_json::json;

#[test]
fn backup_pins_installed_database_key_and_volume_subpaths() {
    let config = json!({"POSTGRES_HOST":"postgres","POSTGRES_PORT":"5432","POSTGRES_DB":"garden","POSTGRES_USER":"gardener","POSTGRES_PASSWORD":"synthetic","ENCRYPTION_MASTER_KEY":"fixture"});
    let env: Vec<String> = config
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, value)| format!("{key}={}", value.as_str().unwrap()))
        .collect();
    let labels = |service: &str| {
        json!({
            "com.docker.compose.project":"garden","com.docker.compose.service":service,
            "com.docker.compose.project.working_dir":"/garden","com.docker.compose.oneoff":"False",
            "com.docker.compose.project.config_files":"/garden/compose.yaml"
        })
    };
    let mut rust = json!({"Config":{"Labels":labels("back"),"Env":env},"Mounts":[],"HostConfig":{"Mounts":[]},
        "NetworkSettings":{"Networks":{"garden_net":{"NetworkID":""}}}});
    for suffix in [
        "memory",
        "skills",
        "service-catalog",
        "plugins/catalog",
        "thumbnails",
        "chat",
        "files",
        "runs",
    ] {
        let path = format!("/data/{suffix}");
        rust["Mounts"]
            .as_array_mut()
            .unwrap()
            .push(json!({"Type":"volume","Name":"garden_vol","RW":true,"Destination":path}));
        rust["HostConfig"]["Mounts"]
            .as_array_mut()
            .unwrap()
            .push(json!({"Target":path,"VolumeOptions":{"Subpath":format!("root/{suffix}")}}));
    }
    let ssh = json!({"Config":{"Labels":labels("ssh-executor")},"Mounts":[{"Type":"volume","Name":"garden_vol","RW":true,"Destination":"/data","Source":"/volumes/garden/root"}],"HostConfig":{"Mounts":[{"Target":"/data","VolumeOptions":{"Subpath":"root"}}]}});
    let base = json!({"name":"garden","volumes":{"data":{"name":"garden_vol"}},"services":{"backend":{"environment":config,"volumes":[{"type":"volume","source":"data","target":"/data","volume":{"subpath":"root"}}]}}});
    let live = json!({"name":"garden","networks":{"galaris_net":{"name":"garden_net"}},"services":{"back":{"environment":config}}});
    let data = json!([base, live, [rust, ssh]]);
    let check = |data: &Value| installation(data, "/garden", "garden");
    assert_eq!(
        check(&data).unwrap(),
        [
            "garden_net",
            "type=volume,source=garden_vol,target=/data,volume-nocopy,volume-subpath=root",
            "/volumes/garden/root",
            "-"
        ]
    );
    for key in [
        "/0/services/backend/environment/POSTGRES_DB",
        "/1/services/back/environment/ENCRYPTION_MASTER_KEY",
        "/2/0/HostConfig/Mounts/1/VolumeOptions/Subpath",
        "/2/0/HostConfig/Mounts/7/VolumeOptions/Subpath",
        "/2/1/Mounts/0/Name",
        "/2/1/Config/Labels/com.docker.compose.project.working_dir",
    ] {
        let mut changed = data.clone();
        *changed.pointer_mut(key).unwrap() = json!("changed");
        assert!(check(&changed).is_err(), "{key}");
    }
    let mut external = data.clone();
    external[1]["services"]["back"]["environment"]["SSH_EXECUTOR_ENABLED"] = json!("false");
    assert!(check(&external).is_err());
    external[2][1]["Config"]["Labels"] = labels("code-executor");
    assert_eq!(check(&external).unwrap(), check(&data).unwrap());
    external[2][1]["Mounts"][0]["Name"] = json!("unrelated");
    assert!(check(&external).is_err());
    let mut split = data;
    split[2][0]["Mounts"].as_array_mut().unwrap().push(json!({
        "Type":"volume", "Name":"other", "RW":true, "Destination":"/data/runs/subtree"
    }));
    assert!(check(&split).is_err());
}
