//! Compose the installed adapters from source declarations. Only bundled,
//! compile-time inputs can contribute SQL, never service or account settings.
use serde_json::Value;
use std::{env, fs, path::{Path, PathBuf}};

fn read(path: impl AsRef<Path>) -> String {
    let path = path.as_ref();
    println!("cargo:rerun-if-changed={}", path.display());
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn json(path: impl AsRef<Path>) -> Value {
    serde_json::from_str(&read(path)).unwrap()
}

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed=bridge");
    println!("cargo:rustc-check-cfg=cfg(galaris_server)");
    println!("cargo:rustc-cfg=galaris_server");
    println!("cargo:rustc-check-cfg=cfg(composed_parameters)");
    println!("cargo:rustc-check-cfg=cfg(room_polling)");
    println!("cargo:rustc-check-cfg=cfg(webdav)");
    let mut installed = String::new();
    let mut owners = String::new();
    let mut parameters = json("core/params/catalogue.json");
    let mut schemas = json("app/inference/structured_output/schemas.json");
    let mut modes = json("app/services/file_indexing_modes.json");
    let mut descriptions = json("app/services/bridge_descriptions.json");
    let mut polling_admission = String::new();
    let mut archive_room = String::new();
    let mut cursor = "NULL::text".to_owned();
    let mut account = String::new();
    let mut polling = String::new();
    let mut sharing = String::new();
    let mut pattern = String::new();
    let mut aliases = Vec::new();
    for entry in fs::read_dir("bridge").unwrap() {
        let path = entry.unwrap().path();
        let manifest = path.join("capabilities.json");
        if !manifest.is_file() { continue; }
        let spec = json(manifest);
        let name = path.file_name().unwrap().to_str().unwrap();
        if path.join("Cargo.toml").is_file() {
            installed.push_str(&format!(
                "#[cfg(not(any(test, galaris_coverage)))] pub(crate) use galaris_bridge_{name} as {name};\n\
                 #[cfg(any(test, galaris_coverage))]\n"
            ));
        }
        installed.push_str(&format!("#[path = {:?}] pub(crate) mod {name};\n",
            path.join("mod.rs").canonicalize().unwrap()));
        for capability in ["room_polling", "webdav"] {
            if let Some(code) = spec[capability].as_str() {
                println!("cargo:rustc-cfg={capability}");
                installed.push_str(&format!("pub(crate) use {name} as {capability};\n"));
                if capability == "webdav" {
                    sharing = format!("'{}',", code.replace('\'', "''"));
                    modes[code] = spec["indexing_modes"].clone();
                    println!("cargo:rustc-env=WEB_DAV_LABEL={}", spec["file_label"].as_str().unwrap());
                    println!("cargo:rustc-env=WEB_DAV_PROTOCOL={code}");
                } else {
                    polling = format!("'{}',", code.replace('\'', "''"));
                    println!("cargo:rustc-env=ROOM_PROTOCOL={code}");
                    polling_admission = read(path.join("referrer_scope.sql"));
                    archive_room = read(path.join("archive_room.sql"));
                    cursor = read(path.join("archive_cursor.sql"));
                    account = read(path.join("archive_account.sql"));
                    pattern = format!("|{}", spec["contact_pattern"].as_str().unwrap());
                    println!("cargo:rustc-env=ROOM_CONTACT_ALIAS={}", spec["contact_alias"].as_str().unwrap());
                    aliases.extend(spec["protocol_aliases"].as_array().unwrap().iter().cloned());
                    for schema in schemas.as_object_mut().unwrap().values_mut() {
                        if let Some(values) = schema.pointer_mut("/properties/messaging_platform/anyOf/0/enum")
                            .and_then(Value::as_array_mut) {
                            values.push(code.into());
                        }
                    }
                    let driver = parameters.as_array_mut().unwrap().iter_mut()
                        .find(|param| param["name"] == "MESSENGER_DRIVER").unwrap();
                    driver["default"] = code.into();
                    driver["runtime"]["choices"].as_array_mut().unwrap().insert(0,code.into());
                }
            }
        }
        let additional = json(path.join("parameters.json"));
        for param in additional.as_array().unwrap() {
            owners.push_str(&format!("({name:?},{}),\n",param["name"]));
            parameters.as_array_mut().unwrap().push(param.clone());
        }
        descriptions.as_object_mut().unwrap().extend(json(path.join("descriptions.json")).as_object().unwrap().clone());
    }
    if !owners.is_empty() || !polling.is_empty() {
        println!("cargo:rustc-cfg=composed_parameters");
    }
    parameters.as_array_mut().unwrap().sort_by(|a,b| a["name"].as_str().cmp(&b["name"].as_str()));
    println!("cargo:rustc-env=ROOM_CONTACT_PATTERN={pattern}");
    installed.push_str(&format!("pub(crate) const ROOM_ALIASES: &[&str] = &{};\n", Value::Array(aliases)));
    installed.push_str(&format!("pub(crate) const PARAMETER_OWNERS: &[(&str,&str)] = &[{owners}];\n"));
    fs::write(out.join("installed.rs"),installed).unwrap();
    for (name,value) in [("catalogue",parameters),("schemas",schemas),("file_indexing_modes",modes),("bridge_descriptions",descriptions)] {
        fs::write(out.join(format!("{name}.json")),value.to_string()).unwrap();
    }
    for (domain, name) in [
        ("file_share","live_bindings"), ("file_share","connected_binding"),
        ("messenger","agent_archived_attachment"), ("messenger","conversation_evidence"),
        ("messenger/referrer","route"),
        ("messenger","download"), ("messenger","archived_accounts"),
    ] {
        let sql = read(format!("app/{domain}/{name}.sql"))
            .replace("/* polling admission */", &polling_admission)
            .replace("/* archive room */", &archive_room)
            .replace("/* archive account predicate */", &account)
            .replace("/* account cursor */", &cursor)
            .replace("/* polling protocols */", &polling)
            .replace("/* sharing protocols */", &sharing);
        fs::write(out.join(format!("{name}.sql")), sql).unwrap();
    }
}
