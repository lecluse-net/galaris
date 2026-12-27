//! Pin the backup to the installed storage, identity and network before downtime.
//! Neither the rendered Compose configuration nor container metadata may be logged.
use serde_json::Value;
use std::io;

type Check<T> = Result<T, &'static str>;

pub(crate) fn validate(directory: &str, project: &str) -> Result<(), Box<dyn std::error::Error>> {
    let input: Value = serde_json::from_reader(io::stdin().lock())
        .map_err(|_| "Incomplete backup installation metadata")?;
    let fields = installation(&input, directory, project)?;
    println!("{}", fields.join("\n"));
    Ok(())
}

fn text(value: &Value) -> Check<&str> {
    value
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("Missing installation metadata")
}

fn safe(path: &str) -> bool {
    !path.contains([',', '\n', '\r', '"', '\0'])
        && path
            .split('/')
            .all(|segment| !matches!(segment, "" | "." | ".."))
}

fn identifier(value: &str) -> bool {
    value
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}

fn one<'a>(list: &'a Value, key: &str, target: &str) -> Check<&'a Value> {
    let mut found = list
        .as_array()
        .ok_or("Missing mount list")?
        .iter()
        .filter(|m| m[key] == target);
    let mount = found.next().ok_or("Missing installed data mount")?;
    if found.next().is_some() {
        return Err("Duplicate data mount");
    }
    Ok(mount)
}

fn subpath(value: &Value) -> Check<&str> {
    match value {
        Value::Null => Ok(""),
        Value::String(s) if s.is_empty() || safe(s) => Ok(s),
        _ => Err("Invalid installed volume subpath"),
    }
}

fn mount<'a>(container: &'a Value, target: &str) -> Check<(&'a str, &'a str, &'a str)> {
    let found = one(&container["Mounts"], "Destination", target)?;
    if found["RW"] != true {
        return Err("Read-only data mount");
    }
    match text(&found["Type"])? {
        "bind" => {
            let path = text(&found["Source"])?;
            if !path.strip_prefix('/').is_some_and(safe) {
                return Err("Invalid installed bind source");
            }
            Ok(("bind", path, ""))
        }
        "volume" => {
            let name = text(&found["Name"])?;
            if !identifier(name) {
                return Err("Invalid volume name");
            }
            let mounts = &container["HostConfig"]["Mounts"];
            let mut matching = mounts
                .as_array()
                .into_iter()
                .flatten()
                .filter(|m| m["Target"] == target);
            let sub = match matching.next() {
                Some(m) => subpath(&m["VolumeOptions"]["Subpath"])?,
                None => "",
            };
            if matching.next().is_some() {
                return Err("Ambiguous installed volume");
            }
            Ok(("volume", name, sub))
        }
        _ => Err("Unexpected installed mount type"),
    }
}

/// Validate a stopped service's real mount against the effective Compose model.
/// Used before offline migrations as well as coordinated backups.
pub(crate) fn checked_mount<'a>(
    base: &Value,
    service: &Value,
    container: &'a Value,
    target: &str,
) -> Check<(&'a str, &'a str, &'a str)> {
    let root = one(&service["volumes"], "target", target)?;
    let (kind, source, sub) = mount(container, target)?;
    let selected = text(&root["source"])?;
    let expected = if kind == "bind" {
        selected
    } else {
        text(&base["volumes"][selected]["name"])?
    };
    if !matches!(root["read_only"], Value::Null | Value::Bool(false))
        || root["type"] != kind
        || source != expected
        || sub != subpath(&root["volume"]["subpath"])?
    {
        return Err("Installed data root differs from configuration");
    }
    Ok((kind, source, sub))
}

fn storage(base: &Value, reference: &Value, rust: &Value, witness: &Value) -> Check<(String, String)> {
    let volumes = &reference["volumes"];
    let (kind, source, sub) = checked_mount(base, reference, witness, "/data")?;
    let mut separate_files = false;
    for volume in volumes.as_array().ok_or("Missing configured mounts")? {
        match text(&volume["target"])? {
            "/data/files" => separate_files = true,
            "/data/ssh-executor/run" => {}
            other if other.starts_with("/data/") => return Err("Split data root"),
            _ => {}
        }
    }
    if rust["Mounts"].as_array().is_some_and(|mounts| {
        mounts.iter().any(|m| {
            m["Destination"].as_str().is_some_and(|p| p.starts_with("/data/runs/"))
        })
    }) {
        return Err("Split run storage");
    }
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
        let target = format!("/data/{suffix}");
        let children = mount(rust, &target)?;
        // /data/files is always outside the backup and restore swap.
        if separate_files && suffix == "files" {
            continue;
        }
        let path = format!("{source}/{suffix}");
        let nested = if sub.is_empty() {
            suffix.to_owned()
        } else {
            format!("{sub}/{suffix}")
        };
        let expected = if kind == "bind" {
            (kind, path.as_str(), "")
        } else {
            (kind, source, nested.as_str())
        };
        if children != expected {
            return Err("Installed Rust storage differs from data root");
        }
    }
    let mut spec = format!("type={kind},source={source},target=/data");
    let path = text(&one(&witness["Mounts"], "Destination", "/data")?["Source"])?;
    if !path.strip_prefix('/').is_some_and(safe) {
        return Err("Invalid installed root path");
    }
    if kind == "volume" {
        spec.push_str(",volume-nocopy");
        if !sub.is_empty() {
            spec.push_str(&format!(",volume-subpath={sub}"));
        }
    }
    Ok((spec, path.to_owned()))
}

pub(crate) fn check_database_target(
    installed: &Value,
    reference: &Value,
    runtime: &Value,
) -> Check<()> {
    let env = installed["Config"]["Env"]
        .as_array()
        .ok_or("Missing installed environment")?;
    for key in [
        "POSTGRES_HOST",
        "POSTGRES_PORT",
        "POSTGRES_DB",
        "POSTGRES_USER",
        "POSTGRES_PASSWORD",
        "ENCRYPTION_MASTER_KEY",
    ] {
        let mut values = env
            .iter()
            .filter_map(|s| s.as_str()?.split_once('='))
            .filter(|(k, _)| *k == key);
        let (_, v) = values
            .next()
            .ok_or("Missing database or encryption setting")?;
        if v.is_empty()
            || values.next().is_some()
            || reference["environment"][key] != v
            || runtime["environment"][key] != v
            || (key == "POSTGRES_DB" && (v.contains('=') || v.contains("://")))
        {
            return Err("Database target or encryption key mismatch");
        }
    }
    Ok(())
}

fn installation(input: &Value, directory: &str, project: &str) -> Check<[String; 4]> {
    let [base, live, inspected] = input.as_array().ok_or("Missing configuration")?.as_slice()
    else {
        return Err("Incomplete installation");
    };
    let [rust, witness] = inspected.as_array().ok_or("Missing containers")?.as_slice() else {
        return Err("Unexpected installed containers");
    };
    if base["name"] != project
        || live["name"] != project
        || live["services"].get("backend").is_some()
    {
        return Err("Unexpected project or running backend");
    }
    let labels = &rust["Config"]["Labels"];
    let files = text(&labels["com.docker.compose.project.config_files"])?;
    if files.split(',').next() != Some(format!("{directory}/compose.yaml").as_str()) {
        return Err("Unexpected deployment");
    }
    let release = files
        .split(',')
        .any(|f| f.ends_with("/compose.release.yaml"));
    let executor = if live["services"]["back"]["environment"]["SSH_EXECUTOR_ENABLED"] == "false" {
        "code-executor"
    } else {
        "ssh-executor"
    };
    for (installed, service) in [(rust, "back"), (witness, executor)] {
        let labels = &installed["Config"]["Labels"];
        if labels["com.docker.compose.project"] != project
            || labels["com.docker.compose.service"] != service
            || labels["com.docker.compose.project.working_dir"] != directory
            || !text(&labels["com.docker.compose.oneoff"])?.eq_ignore_ascii_case("false")
        {
            return Err("Unexpected installed service origin");
        }
        if release && text(&installed["Image"])? != text(&live["services"][service]["image"])? {
            return Err("Release image mismatch");
        }
    }
    let reference = &base["services"]["backend"];
    let runtime = &live["services"]["back"];
    check_database_target(rust, reference, runtime)?;
    let network = text(&live["networks"]["galaris_net"]["name"])?;
    let installed = &rust["NetworkSettings"]["Networks"][network];
    if !identifier(network) || !installed.is_object() {
        return Err("Unexpected database network");
    }
    let id = match &installed["NetworkID"] {
        Value::Null => "-",
        Value::String(id) if id.is_empty() => "-",
        Value::String(id) if id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()) => {
            id.as_str()
        }
        _ => return Err("Unexpected network identifier"),
    };
    let (spec, path) = storage(base, reference, rust, witness)?;
    Ok([network.to_owned(), spec, path, id.to_owned()])
}

#[cfg(test)]
mod tests {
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
}
