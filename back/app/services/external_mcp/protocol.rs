//! FastMCP namespaces prefix the name of a prompt or tool and insert a
//! path segment after the scheme of a resource. Never infer a different
//! connection from a returned URI.
use super::*;

fn member_name(name: &str) -> bool {
    !name.trim().is_empty() && !name.chars().any(char::is_control)
}

pub(super) fn allowed(kind: Kind, code: &str, name: &str) -> bool {
    match kind {
        Kind::Tool => {
            member_name(name)
                && !super::super::assistant_installation::reserved_native_name(&format!(
                    "{code}_{name}"
                ))
        }
        Kind::Prompt => member_name(name),
        Kind::Resource => {
            (!name.contains(['{', '}']) || supported_template(name))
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
    let mut has_variable = false;
    path.split('/').all(|segment| {
        if !segment.contains(['{', '}']) {
            return true;
        }
        let Some((prefix, rest)) = segment.split_once('{') else {
            return false;
        };
        let Some((key, suffix)) = rest.split_once('}') else {
            return false;
        };
        has_variable = true;
        !prefix.contains('}') && valid(key) && !suffix.contains(['{', '}'])
    }) && has_variable
}

pub(super) fn matches(template: &str, uri: &str) -> bool {
    if !supported_template(template) {
        return false;
    }
    let mut variables = BTreeMap::new();
    let mut segments = uri.split('/');
    template.split('/').all(|part| {
        segments.next().is_some_and(|value| {
            let Some((prefix, rest)) = part.split_once('{') else {
                return part == value;
            };
            let Some((key, suffix)) = rest.split_once('}') else {
                return false;
            };
            let Some(capture) = value
                .strip_prefix(prefix)
                .and_then(|v| v.strip_suffix(suffix))
            else {
                return false;
            };
            !matches!(value, "." | "..")
                && valid(capture)
                && variables
                    .insert(key, capture)
                    .is_none_or(|previous| previous == capture)
        })
    }) && segments.next().is_none()
}

#[test]
fn template_variables_keep_static_parts_and_repeated_values() {
    let template = "memo://report/{id}/part-{id}.json";
    assert!(matches(template, "memo://report/17/part-17.json"));
    assert!(!matches(template, "memo://report/17/part-18.json"));
    assert!(!matches(template, "memo://report/17/other-17.json"));
    assert!(!matches(template, "memo://report/../part-...json"));
    assert!(!matches(template, "memo://report/17/part-17.json/child"));
    assert!(allowed(Kind::Tool, "metrics", "résumer les mesures"));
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
        let description = item["description"].as_str().unwrap_or("");
        match self.kind {
            Kind::Tool => {
                let schema = &item["inputSchema"];
                if !member_name(&name)
                    || !schema.is_object()
                    || (!schema["type"].is_null() && schema["type"] != "object")
                    || !http::safe_schema(schema)
                {
                    return None;
                }
                Some(json!({"name":name,"description":description,"inputSchema":schema}))
            }
            Kind::Prompt => {
                if !member_name(&name) {
                    return None;
                }
                let mut args = vec![];
                if !item["arguments"].is_null() {
                    for arg in item["arguments"].as_array()? {
                        let key = arg["name"].as_str().filter(|n| member_name(n))?;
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

/// Keep public MCP content in order. Server _meta and private extensions
/// never cross this boundary, and a link does not authorize a read.
pub(super) fn content(block: &Value) -> Option<Value> {
    let kind = block["type"].as_str()?;
    match kind {
        "text" => Some(json!({"type":kind,"text":block["text"].as_str()?})),
        "image" | "audio" => Some(json!({
            "type":kind, "mimeType":block["mimeType"].as_str()?, "data":block["data"].as_str()?
        })),
        "resource_link" => {
            let mut link =
                json!({"type":kind, "uri":block["uri"].as_str()?, "name":block["name"].as_str()?});
            for key in ["mimeType", "description", "title"] {
                if let Some(text) = block[key].as_str() {
                    link[key] = json!(text);
                }
            }
            Some(link)
        }
        "resource" => {
            let resource = &block["resource"];
            let mut result = json!({"uri":resource["uri"].as_str()?});
            if let Some(media) = resource["mimeType"].as_str() {
                result["mimeType"] = json!(media);
            }
            match (resource["text"].as_str(), resource["blob"].as_str()) {
                (Some(text), None) => result["text"] = json!(text),
                (None, Some(blob)) => result["blob"] = json!(blob),
                _ => return None,
            }
            Some(json!({"type":kind,"resource":result}))
        }
        _ => None,
    }
}

pub(super) fn prompt(data: &Value) -> Option<Value> {
    let input = data["messages"].as_array()?;
    let mut messages = vec![];
    for message in input {
        if let Some(role @ ("user" | "assistant")) = message["role"].as_str()
            && let Some(block) = content(&message["content"])
        {
            messages.push(json!({"role":role,"content":block}));
        }
    }
    if messages.is_empty() && !input.is_empty() {
        return None;
    }
    Some(json!({"messages":messages,"description":data["description"].as_str().unwrap_or("")}))
}

#[test]
fn mixed_prompt_returns_public_blocks_and_keeps_unfamiliar_metadata_private() {
    let source = json!({"messages":[
        {"role":"user","content":{"type":"image","mimeType":"image/png","data":"AA==","_meta":{"private":"x"}}},
        {"role":"assistant","content":{"type":"text","text":"visible"}},
        {"role":"assistant","content":{"type":"future"}},
        {"role":"user","content":{"type":"resource","resource":{"uri":"doc://item","text":"body","_meta":"secret"}}}
    ]});
    let reply = prompt(&source).unwrap();
    assert_eq!(reply["messages"].as_array().unwrap().len(), 3);
    assert_eq!(reply["messages"][0]["content"]["data"], "AA==");
    assert_eq!(reply["messages"][1]["content"]["text"], "visible");
    assert_eq!(
        reply["messages"][2]["content"]["resource"]["uri"],
        "doc://item"
    );
    assert!(!reply.to_string().contains("_meta"));
}

pub(super) fn resource(data: &Value, account: &Account, local: &str) -> Option<Value> {
    let mut contents = vec![];
    let incoming = data["contents"].as_array()?;
    for item in incoming {
        if item["uri"] != local {
            continue;
        }
        let mut content = json!({"uri":account.qualify(local),"mimeType":item["mimeType"].as_str().unwrap_or("text/plain")});
        match (item["text"].as_str(), item["blob"].as_str()) {
            (Some(text), None) => content["text"] = json!(text),
            (None, Some(blob)) => content["blob"] = json!(blob),
            _ => continue,
        }
        contents.push(content);
    }
    (incoming.is_empty() || !contents.is_empty()).then(|| json!({"contents":contents}))
}
