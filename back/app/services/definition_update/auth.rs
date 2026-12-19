//! Authentication changes retire old account values only when no other selected
//! protocol still refers to them. All account changes share the Service transaction.
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use super::{Rejection, SECRET_MASK, auth_mode, bad, fields, protocol_catalogue};
use crate::app::services::parameter_schema::{mcp_refs, references, rest_parameter_references};

pub(super) fn replace(
    old: &Value,
    target: &mut Map<String, Value>,
) -> Result<BTreeSet<String>, Rejection> {
    let old_auth = &old["auth"];
    let mut retired = BTreeSet::new();
    if auth_mode(old) == "basic" {
        retired.insert(
            old_auth["login_param"]
                .as_str()
                .unwrap_or("login")
                .to_owned(),
        );
        retired.insert(
            old_auth["password_param"]
                .as_str()
                .unwrap_or("password")
                .to_owned(),
        );
    } else if (matches!(auth_mode(old), "bearer" | "header" | "oauth")
        || protocol_catalogue::truthy(&old_auth["url_param"]))
        && let Some(name) = old_auth["param"].as_str().filter(|s| !s.is_empty())
    {
        retired.insert(name.to_owned());
    }
    let old_header = old_auth["header_name"].as_str().unwrap_or("Authorization");
    let is_auth_header = |name: &str| {
        name.eq_ignore_ascii_case("authorization")
            || (auth_mode(old) == "header" && name.eq_ignore_ascii_case(old_header))
    };
    let mut headers = BTreeMap::new();
    if let Some(map) = old["headers"].as_object() {
        for (name, value) in map.iter().filter(|(name, _)| is_auth_header(name)) {
            references(value, false, &mut retired);
            headers.insert(name.to_ascii_lowercase(), value);
        }
    }
    let new = target
        .get_mut("mcp_config")
        .expect("selected MCP configuration");
    if !new.is_null() {
        let kind = auth_mode(new);
        if matches!(kind, "basic" | "none" | "oauth") {
            let mut auth = json!({"type":kind});
            if kind == "basic" {
                auth["login_param"] = new["auth"]["login_param"].clone();
                auth["password_param"] = new["auth"]["password_param"].clone();
            }
            new["auth"] = fields::mcp(&json!({"auth":auth})).map_err(bad)?["auth"].clone();
        }
        let token = &new["auth"]["token_static"];
        if token.is_null() || token == SECRET_MASK || *token == old_auth["token_static"] {
            new["auth"]["token_static"] = json!("");
        }
        if let Some(map) = new["headers"].as_object_mut() {
            map.retain(|name, value| {
                !is_auth_header(name)
                    || (*value != SECRET_MASK
                        && headers.get(&name.to_ascii_lowercase()).copied() != Some(&*value))
            });
        }
    }
    let mut used = rest_parameter_references(&target["rest_config"]).map_err(bad)?;
    mcp_refs(&target["mcp_config"], &mut used).map_err(bad)?;
    for name in [
        "file_share_config",
        "listener_config",
        "messenger_config",
        "calendar_config",
        "carddav_config",
        "mail_config",
    ] {
        references(&target[name], true, &mut used);
    }
    let mail = &target["mail_config"];
    if !mail.is_null()
        && !protocol_catalogue::truthy(&mail["param_map"])
        && !protocol_catalogue::truthy(&mail["settings"])
    {
        let source = protocol_catalogue::catalogue().map_err(bad)?;
        used.extend(
            source
                .mail
                .bindings
                .iter()
                .map(|b| b.legacy_parameter.clone()),
        );
    }
    retired.retain(|key| !used.contains(key));
    Ok(retired)
}
