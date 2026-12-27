//! Derive the Rust storage mounts from the operator's resolved Compose configuration.
//! Never persist that configuration: it contains credentials.
use serde_json::{Value, json};
use std::path::{Component, Path};

mod standalone;
pub(crate) use standalone::{standalone_storage_overlay, validate_standalone_compose, validate_backend_environment};

const CATALOGUE: &str = "/data/plugins/catalog";
const ROOTS: [&str; 8] = [
    "/data/memory",
    "/data/files",
    "/data/skills",
    "/data/service-catalog",
    CATALOGUE,
    "/data/thumbnails",
    "/data/chat",
    "/data/runs",
];

fn mount(config: &Value, target: &str) -> Result<Value, &'static str> {
    let volumes = config["services"]["backend"]["volumes"]
        .as_array()
        .ok_or("Missing backend data mounts")?;
    let mut selected = None;
    for volume in volumes {
        let path = volume["target"].as_str().ok_or("Missing mount target")?;
        // Code inherits only the root volume, never the API's separate disks.
        if target != "/data" && path != target && Path::new(path).starts_with(target) {
            return Err("Nested backend storage mounts cannot be mirrored safely");
        }
        // A deployment may dedicate a disk to /data/plugins. Mirror only
        // the catalogue subtree from the most specific parent mount.
        if (path == "/data" || path.starts_with("/data/"))
            && Path::new(target).starts_with(path)
            && selected.is_none_or(|old: &Value| old["target"].as_str().unwrap().len() < path.len())
        {
            selected = Some(volume);
        }
    }
    let volume = selected.ok_or("Backend must mount /data or all storage roots")?;
    if volume["read_only"] == true {
        return Err("Backend storage must be writable");
    }
    let source = volume["source"].as_str().filter(|s| !s.is_empty())
        .ok_or("Backend storage requires a named volume or a bind mount")?;
    let leaf = Path::new(target)
        .strip_prefix(volume["target"].as_str().unwrap())
        .map_err(|_| "Invalid storage parent")?;
    match volume["type"].as_str() {
        Some("volume") => {
            let base = volume["volume"]["subpath"].as_str().unwrap_or("");
            if !base.is_empty() && base.split('/').any(|p| matches!(p, "" | "." | "..")) {
                return Err("Unsafe backend volume subpath");
            }
            let mut result = json!({"type":"volume","source":source,"target":target,
                                    "volume":{"nocopy":true}});
            let path = if leaf.as_os_str().is_empty() { Path::new(base).to_owned() } else { Path::new(base).join(leaf) };
            if !path.as_os_str().is_empty() {
                result["volume"]["subpath"] = json!(path);
            }
            Ok(result)
        }
        Some("bind") => {
            let root = Path::new(source);
            if !root.is_absolute() || root.parent().is_none()
                || root.components().any(|c| c == Component::ParentDir) {
                return Err("Unsafe backend storage bind source");
            }
            let path = if leaf.as_os_str().is_empty() { root.to_owned() } else { root.join(leaf) };
            Ok(json!({"type":"bind","source":path,"target":target,
                      "bind":{"create_host_path":false}}))
        }
        _ => Err("Unsupported backend storage mount type"),
    }
}

fn numeric_identity(identity: &str) -> Result<(&str, &str), &'static str> {
    let (uid, gid) = identity.split_once(':').ok_or("Missing application UID:GID")?;
    if [uid, gid].iter().any(|s| {
        !s.bytes().all(|b| b.is_ascii_digit()) ||
            !matches!(s.parse::<u32>(), Ok(1..=4_294_967_294))
    }) {
        return Err("Rust storage requires a non-root application UID and GID");
    }
    Ok((uid, gid))
}

pub(crate) fn storage_overlay(config: &Value, identity: &str) -> Result<Value, &'static str> {
    let (uid, gid) = numeric_identity(identity)?;
    // The offline archive and restore swap operate on the complete data tree.
    // A separate run disk would leave the SQL references without their bytes.
    if config["services"]["backend"]["volumes"].as_array().is_some_and(|volumes| {
        volumes.iter().any(|volume| volume["target"] == "/data/runs")
    }) {
        return Err("Private run storage must reside in the application data volume");
    }
    let catalogue = config["services"]["backend"]["environment"]["PLUGIN_CATALOG_DIRECTORY"]
        .as_str().unwrap_or(CATALOGUE);
    if !catalogue.starts_with("/data/") || catalogue[1..].split('/').any(|p| matches!(p, "" | "." | "..")) {
        return Err("Plugin catalogue requires a normalized directory under /data");
    }
    let mounts = ROOTS.iter().map(|&root| {
        let mut volume = mount(config, if root == CATALOGUE { catalogue } else { root })?;
        volume["target"] = json!(root);
        if root == "/data/chat" { volume["read_only"] = json!(true); }
        Ok(volume)
    }).collect::<Result<Vec<_>, &'static str>>()?;
    let location = |v: &Value| {
        if v["type"] == "volume" {
            let key = v["source"].as_str().unwrap();
            let name = config["volumes"][key]["name"].as_str().unwrap_or(key);
            Path::new(name).join(v["volume"]["subpath"].as_str().unwrap_or(""))
        } else {
            Path::new(v["source"].as_str().unwrap()).to_owned()
        }
    };
    let paths: Vec<_> = mounts.iter().map(location).collect();
    for (index, root) in paths.iter().enumerate() {
        if paths[..index].iter().any(|other| root.starts_with(other) || other.starts_with(root)) {
            return Err("Backend storage roots overlap");
        }
    }
    Ok(json!({"services":{"back":{
        "user":identity, "read_only":true,
        "tmpfs":[format!("/run/galaris-claude/workspaces:size=256m,mode=0700,uid={uid},gid={gid},nosuid,nodev,noexec"),
            format!("/tmp:size=1g,mode=0700,uid={uid},gid={gid},nosuid,nodev,noexec")],
        "volumes":mounts,
        "environment":{"GALARIS_MEMORY_ROOT":ROOTS[0],"GALARIS_FILE_ROOT":ROOTS[1],
            "GALARIS_SKILLS_ROOT":ROOTS[2],"GALARIS_THUMBNAIL_ROOT":ROOTS[5],
            "PLUGIN_CATALOG_DIRECTORY":CATALOGUE}
    }}}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirrors_exact_backend_storage_without_inheriting_other_mounts_or_secrets() {
        let mut config = json!({"services":{"backend":{
            "environment":{"TOKEN":"private"},
            "volumes":[{"type":"volume","source":"app","target":"/data","volume":{"subpath":"tenant"}},
                       {"type":"bind","source":"/disk/example","target":"/data/files"},
                       {"type":"volume","source":"private","target":"/run/credentials"}]
        }}});
        let overlay = storage_overlay(&config, "102:105").unwrap();
        assert!(!overlay.to_string().contains("private"));
        assert_eq!(overlay["services"]["back"]["tmpfs"][0],
            "/run/galaris-claude/workspaces:size=256m,mode=0700,uid=102,gid=105,nosuid,nodev,noexec");
        assert_eq!(overlay["services"]["back"]["tmpfs"][1],
            "/tmp:size=1g,mode=0700,uid=102,gid=105,nosuid,nodev,noexec");
        let mounts = &overlay["services"]["back"]["volumes"];
        assert_eq!(mounts[0]["volume"]["subpath"], "tenant/memory");
        assert_eq!(mounts[1]["source"], "/disk/example");
        assert_eq!(mounts[2]["volume"]["subpath"], "tenant/skills");
        assert_eq!(mounts[2]["target"], "/data/skills");
        assert_eq!(mounts[3]["volume"]["subpath"], "tenant/service-catalog");
        assert_eq!(mounts[4]["volume"]["subpath"], "tenant/plugins/catalog");
        assert_eq!(mounts[5]["volume"]["subpath"], "tenant/thumbnails");
        assert_eq!(mounts[6]["volume"]["subpath"], "tenant/chat");
        assert_eq!(mounts[6]["read_only"], true);
        assert_eq!(mounts[7]["target"], "/data/runs");
        assert_eq!(mounts[7]["volume"]["subpath"], "tenant/runs");
        let mut split = config.clone();
        split["services"]["backend"]["volumes"].as_array_mut().unwrap().push(
            json!({"type":"bind","source":"/disk/separate","target":"/data/runs"})
        );
        assert!(storage_overlay(&split, "102:105").is_err());
        let mut custom = config.clone();
        custom["services"]["backend"]["environment"]["PLUGIN_CATALOG_DIRECTORY"] = json!("/data/extensions/packages");
        let custom_mounts = storage_overlay(&custom, "102:105").unwrap();
        let catalogue = &custom_mounts["services"]["back"]["volumes"][4];
        assert_eq!(catalogue["volume"]["subpath"], "tenant/extensions/packages");
        assert_eq!(catalogue["target"], "/data/plugins/catalog");
        for bad in ["/data", "/data/files", "/data/chat", "/data/runs", "/data/runs/cache", "/data/plugins/../", "/etc"] {
            custom["services"]["backend"]["environment"]["PLUGIN_CATALOG_DIRECTORY"] = json!(bad);
            assert!(storage_overlay(&custom, "102:105").is_err());
        }
        let mut dedicated = config.clone();
        dedicated["services"]["backend"]["volumes"].as_array_mut().unwrap().push(
            json!({"type":"bind","source":"/disk/publishers","target":"/data/plugins"})
        );
        let split = storage_overlay(&dedicated, "102:105").unwrap();
        assert_eq!(split["services"]["back"]["volumes"][4]["source"], "/disk/publishers/catalog");
        assert_eq!(mounts[1]["bind"]["create_host_path"], false);
        assert!(storage_overlay(&config, "0:0").is_err());
        let mut overlap = config.clone();
        overlap["services"]["backend"]["volumes"][1]["source"] = json!("/disk/example/a");
        overlap["services"]["backend"]["volumes"][2] = json!({"type":"bind","source":"/disk/example","target":"/data/skills"});
        assert!(storage_overlay(&overlap, "102:105").is_err());
        let files = &mut config["services"]["backend"]["volumes"][1];
        *files = json!({"type":"volume","source":"app","target":"/data/files"});
        assert!(storage_overlay(&config, "102:105").is_err());
        config["services"]["backend"]["volumes"][1]["source"] = json!("disk");
        let overlay = storage_overlay(&config, "102:105").unwrap();
        assert_eq!(overlay["services"]["back"]["volumes"][1]["volume"], json!({"nocopy":true}));
    }
}
