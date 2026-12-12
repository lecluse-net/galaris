//! FastMCP namespaces prefix the name of a prompt or tool and insert a
//! path segment after the scheme of a resource. Never infer a different
//! connection from a returned URI.
use super::*;

pub(super) fn allowed(kind: Kind, code: &str, name: &str) -> bool {
    match kind {
        Kind::Tool => {
            valid(name)
                && !super::super::assistant_installation::reserved_native_name(&format!(
                    "{code}_{name}"
                ))
        }
        Kind::Prompt => valid(name),
        Kind::Resource => {
            name.len() <= 2000
                && (!name.contains(['{', '}']) || supported_template(name))
                && name.split_once("://").is_some_and(|(scheme, path)| {
                    valid(scheme) && !path.is_empty() && !path.chars().any(char::is_control)
                })
        }
    }
}
pub(super) fn field(kind: Kind) -> &'static str {
    if kind == Kind::Resource {
        "uri"
    } else {
        "name"
    }
}
pub(super) fn category(kind: Kind) -> &'static str {
    match kind {
        Kind::Tool => "tools",
        Kind::Prompt => "prompts",
        Kind::Resource => "resources",
    }
}

// Support simple RFC 6570 path variables only. The client supplies the
// complete opaque URI. Never expand, decode or normalize one for dispatch.
fn supported_template(uri: &str) -> bool {
    let Some((_, path)) = uri.split_once("://") else {
        return false;
    };
    let mut variables = std::collections::BTreeSet::new();
    path.split('/').all(|segment| {
        if !segment.contains(['{', '}']) {
            return true;
        }
        segment
            .strip_prefix('{')
            .and_then(|s| s.strip_suffix('}'))
            .is_some_and(|s| valid(s) && variables.insert(s))
    }) && !variables.is_empty()
}
pub(super) fn matches(template: &str, uri: &str) -> bool {
    if !supported_template(template) {
        return false;
    }
    let mut segments = uri.split('/');
    template.split('/').all(|part| {
        segments.next().is_some_and(|value| {
            if part.starts_with('{') {
                !matches!(value, "." | "..") && valid(value)
            } else {
                value == part
            }
        })
    }) && segments.next().is_none()
}

impl Account {
    pub(super) fn qualify(&self, name: &str) -> String {
        if self.kind == Kind::Resource {
            let Some((scheme, path)) = name.split_once("://") else {
                return String::new();
            };
            format!("{scheme}://{}/{path}", self.code)
        } else {
            format!("{}_{name}", self.code)
        }
    }
    pub(super) fn local(&self, qualified: &str) -> Option<String> {
        let local = if self.kind == Kind::Resource {
            let (scheme, rest) = qualified.split_once("://")?;
            let (code, path) = rest.split_once('/')?;
            if code != self.code {
                return None;
            }
            format!("{scheme}://{path}")
        } else {
            qualified
                .strip_prefix(self.code.as_str())?
                .strip_prefix('_')?
                .to_owned()
        };
        allowed(self.kind, &self.code, &local).then_some(local)
    }
    pub(super) fn policy(&self, local: &str, template: Option<&str>) -> Option<(&str, bool)> {
        use capabilities::State;
        let inherited = template.and_then(|n| self.permissions.get(n));
        if matches!(inherited, Some((_, State::Disabled))) {
            return None;
        }
        match self.permissions.get(local).or(inherited) {
            None => Some(("software", false)),
            Some((source, State::Enabled)) => Some((source, false)),
            Some((source, State::Ask)) => Some((source, true)),
            _ => None,
        }
    }
    pub(super) fn definition(&self, item: &Value, templates: bool) -> Option<Value> {
        let key = if templates {
            "uriTemplate"
        } else {
            field(self.kind)
        };
        let local = item[key].as_str()?;
        if !allowed(self.kind, &self.code, local) || templates != local.contains(['{', '}']) {
            return None;
        }
        self.policy(local, None)?;
        let name = self.qualify(local);
        let description = item["description"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(4096)
            .collect::<String>();
        match self.kind {
            Kind::Tool => {
                let schema = &item["inputSchema"];
                if !valid(&name)
                    || schema["type"] != "object"
                    || schema.to_string().len() > 32768
                    || !http::safe_schema(schema)
                {
                    return None;
                }
                Some(json!({"name":name,"description":description,"inputSchema":schema}))
            }
            Kind::Prompt => {
                if !valid(&name) {
                    return None;
                }
                let mut args = vec![];
                if !item["arguments"].is_null() {
                    for arg in item["arguments"].as_array()? {
                        let key = arg["name"].as_str().filter(|n| valid(n))?;
                        if args.iter().any(|existing: &Value| existing["name"] == key) {
                            return None;
                        }
                        args.push(json!({"name":key,"description":arg["description"].as_str().unwrap_or(""),"required":arg.get("required").map_or(Some(false),Value::as_bool)?}));
                    }
                }
                Some(json!({"name":name,"description":description,"arguments":args}))
            }
            Kind::Resource => Some(
                json!({(key):name,"name":item["name"].as_str()?,"description":description,"mimeType":item["mimeType"].as_str().unwrap_or("text/plain")}),
            ),
        }
    }
}

pub(super) fn arguments(kind: Kind, definition: &Value, args: &Value) -> bool {
    let Some(fields) = args.as_object() else {
        return false;
    };
    match kind {
        Kind::Tool => {
            jsonschema::validator_for(&definition["inputSchema"]).is_ok_and(|v| v.is_valid(args))
        }
        Kind::Resource => fields.is_empty(),
        Kind::Prompt => {
            let Some(schema) = definition["arguments"].as_array() else {
                return false;
            };
            fields
                .iter()
                .all(|(name, v)| v.is_string() && schema.iter().any(|a| a["name"] == *name))
                && schema.iter().all(|a| {
                    a["required"] != true
                        || a["name"]
                            .as_str()
                            .is_some_and(|key| fields.contains_key(key))
                })
        }
    }
}

pub(super) fn prompt(data: &Value) -> Option<Value> {
    let mut messages = vec![];
    for message in data["messages"].as_array()? {
        let role = message["role"]
            .as_str()
            .filter(|v| matches!(*v, "user" | "assistant"))?;
        let block = &message["content"];
        if block["type"] != "text" {
            return None;
        }
        messages
            .push(json!({"role":role,"content":{"type":"text","text":block["text"].as_str()?}}));
    }
    Some(json!({"messages":messages,"description":data["description"].as_str().unwrap_or("")}))
}
pub(super) fn resource(data: &Value, account: &Account, local: &str) -> Option<Value> {
    let mut contents = vec![];
    for item in data["contents"].as_array()? {
        if item["uri"] != local {
            return None;
        }
        let mut content = json!({"uri":account.qualify(local),"mimeType":item["mimeType"].as_str().unwrap_or("text/plain")});
        match (item["text"].as_str(), item["blob"].as_str()) {
            (Some(text), None) => content["text"] = json!(text),
            (None, Some(blob)) => content["blob"] = json!(blob),
            _ => return None,
        }
        contents.push(content);
    }
    Some(json!({"contents":contents}))
}
