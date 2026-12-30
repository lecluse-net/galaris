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
