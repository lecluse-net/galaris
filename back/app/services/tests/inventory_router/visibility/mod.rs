use super::super::definitions;
use super::*;

fn tool(name: &str) -> &'static Definition {
    definitions()
        .iter()
        .find(|d| d.name == name)
        .expect("native declaration")
}

#[test]
fn management_discovery_respects_each_domain_and_global_scope() {
    let mut profile = Visibility::default();
    assert!(profile.allowed(tool("agent_get")));
    assert!(profile.allowed(tool("services_list")));
    profile.privileges.insert("AGENT_EDIT".to_owned());
    assert!(!profile.allowed(tool("agent_connection_create")));
    profile.agent_admin = true;
    assert!(!profile.allowed(tool("agent_connection_create")));
    profile.privileges.insert("CONNECTION_EDIT".to_owned());
    assert!(profile.allowed(tool("agent_connection_create")));
    profile
        .privileges
        .extend(["TEAM_ACCESS", "TEAM_EDIT", "AGENT_MANAGE_ALL"].map(String::from));
    assert!(!profile.allowed(tool("agent_team_set")));
    assert!(!profile.allowed(tool("agent_group_create")));
    profile.global_agent_admin = true;
    assert!(profile.allowed(tool("agent_group_create")));
    profile.privileges.remove("AGENT_MANAGE_ALL");
    assert!(!profile.allowed(tool("agent_group_create")));
    assert!(!profile.visible(tool("process_admin_engines")));
    profile.process_engines = true;
    assert!(profile.visible(tool("process_admin_engines")));
}

#[test]
fn catalog_hides_unconfigured_specialists_and_marks_unsupported_runtime_features() {
    let mut profile = Visibility::default();
    let music = tool("music_generate");
    let portrait = tool("agent_avatar_generate");
    let console = tool("console_exec");
    assert!(!profile.visible(music));
    assert!(!profile.visible(portrait));
    assert!(profile.visible(console));
    assert!(!profile.supported(console));
    profile.media.insert("music_generate");
    profile.avatar = true;
    profile.runtime.insert("console_execution");
    assert!(profile.visible(music));
    assert!(profile.visible(portrait));
    assert!(profile.supported(console));
    assert!(!profile.allowed(portrait));
    assert!(supported_model("music_generate", "elevenlabs", "music_v2"));
    assert!(!supported_model("music_generate", "sunoapi", "music_v2"));
}
