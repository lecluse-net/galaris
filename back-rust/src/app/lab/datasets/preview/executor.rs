//! Resolve a benchmark example with no runtime, tools or model invocation.
//! executor.json holds the ordered sections from app.agent.executor_prompts,
//! the Lab service inventory and Goal referrer instructions. Field pairs stay
//! ordered until Markdown is rendered, since JSONB sorts object keys.
use super::{INVALID, InferenceError, create, edit};
use crate::core::{http::ApiError, params};
use serde_json::{Value, json};
use std::sync::LazyLock;

static PROMPTS: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("executor.json")).expect("Lab executor sections")
});

pub(in crate::app::lab::datasets) async fn settings(
    db: &mut sqlx::PgConnection,
    key: &str,
    suffix: Option<String>,
) -> Result<(String, String), ApiError> {
    let kind = key.strip_suffix("_executor").ok_or_else(create::invalid)?;
    let suffix = match suffix {
        Some(value) => value.trim().to_owned(),
        None => create::suffixes(db)
            .await?
            .remove(kind)
            .ok_or_else(create::invalid)?,
    };
    let policy = if kind == "work" {
        String::new()
    } else {
        let name = "ai.conversation-action-policy";
        let stored = params::stored_value_in(&mut *db, name).await?;
        stored
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| params::prompt_default(name))
            .ok_or_else(ApiError::internal)?
            .trim()
            .to_owned()
    };
    Ok((suffix, policy))
}

pub(in crate::app::lab::datasets) fn resolve(
    key: &str,
    config: Value,
    raw: Value,
    item: &Value,
    suffix: &str,
    policy: &str,
) -> Result<Value, InferenceError> {
    let kind = key.strip_suffix("_executor").ok_or(INVALID)?;
    let parameters = edit::parameters(key, raw).map_err(|_| INVALID)?;
    let (input, native) = super::resolved_inputs(key, &parameters, item)?;
    let origins = super::origins(&parameters, &input["context"])?;
    let candidate = candidate(kind, &native)?;
    let (tree, system) = render(kind, &native, suffix, policy)?;
    Ok(
        json!({"candidate_prompt":candidate,"system_prompt":system,"system_tree":tree,
        "input":input,"native_input":native,
        "configuration":config,"parameters":parameters,"origins":origins}),
    )
}

fn text<'a>(v: &'a Value, fallback: &'a str) -> &'a str {
    v.as_str().filter(|s| !s.is_empty()).unwrap_or(fallback)
}

// json.dumps(..., ensure_ascii=False) uses spaces after separators, including
// inside lists of recorded evidence. Keep the candidate's top-level order.
pub(super) fn spaced(v: &Value) -> String {
    match v {
        Value::Array(values) => format!(
            "[{}]",
            values.iter().map(spaced).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(entries) => format!(
            "{{{}}}",
            entries
                .iter()
                .map(|(key, value)| format!("{}: {}", json!(key), spaced(value)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        _ => v.to_string(),
    }
}

pub(in crate::app::lab) fn candidate(kind: &str, native: &Value) -> Result<String, InferenceError> {
    let mut request = native["message"].as_str().ok_or(INVALID)?.trim().to_owned();
    if kind == "work"
        && let Some(goal) = native["goal_referrer_type"].as_str()
    {
        request.push_str("\n\n");
        request.push_str(PROMPTS["goals"][goal].as_str().ok_or(INVALID)?);
    }
    let mut fields = Vec::new();
    for key in [
        "history",
        "memories",
        "resources",
        "plan",
        "working_set",
        "interrupted_objective",
    ] {
        let v = &native[key];
        if v.as_array().is_some_and(|a| !a.is_empty())
            || v.as_object().is_some_and(|a| !a.is_empty())
            || v.as_str().is_some_and(|s| !s.is_empty())
        {
            fields.push(format!("{}: {}", json!(key), spaced(v)));
        }
    }
    Ok(format!(
        r#"{{"request": {}, "context": {{{}}}, "message_context": {{"language": {}}}}}"#,
        json!(request),
        fields.join(", "),
        native["language"]
    ))
}

fn advertisement(kind: &str, native: &Value) -> Result<String, InferenceError> {
    let names = native["available_tools"]
        .as_array()
        .ok_or(INVALID)?
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    let names = if names.is_empty() { "none" } else { &names };
    if kind == "work" {
        return Ok(
            if native["tool_catalog"]
                .as_array()
                .is_some_and(|a| !a.is_empty())
            {
                "These effect-free tools use the case's frozen public function contracts. Their responses are simulated; no business effect is performed.".into()
            } else {
                format!(
                    "The benchmark exposes the effect-free `executor_tool_call` recorder. The case declares these representative Work tools: {names}."
                )
            },
        );
    }
    let mut output = format!(
        "Functions available in this conversation: {names}.\n\n{}",
        PROMPTS["capabilities"].as_str().ok_or(INVALID)?
    );
    let services = native["work_only_services"].as_array().ok_or(INVALID)?;
    if !services.is_empty() {
        output.push_str(PROMPTS["connected"].as_str().ok_or(INVALID)?);
        output.push_str(
            &services
                .iter()
                .map(|s| format!("- {}", spaced(s)))
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    Ok(output)
}

// Expand only the packaged template, never placeholders in dataset strings.
fn expand(mut template: &str, values: &Value) -> Result<String, InferenceError> {
    let mut out = String::new();
    while let Some((head, rest)) = template.split_once("{{") {
        let (key, tail) = rest.split_once("}}").ok_or(INVALID)?;
        out.push_str(head);
        out.push_str(values[key].as_str().ok_or(INVALID)?);
        template = tail;
    }
    out.push_str(template);
    Ok(out)
}

pub(in crate::app::lab::datasets) fn render(
    kind: &str,
    native: &Value,
    suffix: &str,
    policy: &str,
) -> Result<(Value, String), InferenceError> {
    if kind != "work" && policy.trim().is_empty() {
        return Err(INVALID);
    }
    let agent = &native["agent"];
    let channel = if kind == "voice" { "voice:lab" } else { "lab" };
    let context = [
        (
            "datetime",
            text(&native["datetime"], "2026-01-01T12:00:00+00:00"),
        ),
        ("location", text(&native["location"], "")),
        ("language", text(&native["language"], "en")),
        ("channel", text(&native["channel"], channel)),
        ("room", text(&native["room_id"], "lab-benchmark")),
    ]
    .into_iter()
    .filter(|(_, value)| !value.trim().is_empty())
    .map(|(key, value)| format!("{key}={value}"))
    .collect::<Vec<_>>()
    .join("; ");
    let processes = &native["available_processes"];
    let processes = if processes.as_array().is_some_and(|a| !a.is_empty()) {
        serde_json::to_string_pretty(processes).map_err(|_| INVALID)?
    } else {
        String::new()
    };
    let values = json!({"agent_name":text(&agent["name"],"Galaris Test Agent"),"gender":text(&agent["gender"],"female"),
        "job_title":text(&agent["job_title"],"assistant"),"personality":text(&agent["personality"],"Direct and reliable"),
        "job_description":text(&agent["job_description"],"Help the user."),"turn_context":context,
        "tool_advertisement":advertisement(kind,native)?,"process_advertisement":processes,
        "linked_work":text(&native["linked_work"],"- none"),"context_projection":text(&native["context_projection"],"No unprocessed input was omitted."),
        "conversation_action_policy":policy.trim(),"suffix":suffix.trim()});
    let mut nodes = Vec::new();
    let mut markdown = Vec::new();
    for key in PROMPTS["orders"][kind].as_array().ok_or(INVALID)? {
        let key = key.as_str().ok_or(INVALID)?;
        if key == "galaris-processes" && processes.is_empty() {
            continue;
        }
        let mut node = PROMPTS["sections"][key].clone();
        if let Some(title) = node["title"].as_str() {
            markdown.push(format!("# {title}"));
        }
        if let Some(template) = node["text"].as_str() {
            let mut value = expand(template, &values)?;
            if node["content_format"] != "html" {
                value = value.trim().to_owned();
            }
            if !value.is_empty() {
                markdown.push(value.clone());
            }
            node["text"] = value.into();
        }
        if let Some(pairs) = node["fields"].as_array() {
            let mut fields = json!({});
            let mut lines = Vec::new();
            for pair in pairs {
                let label = pair[0].as_str().ok_or(INVALID)?;
                let value = expand(pair[1].as_str().ok_or(INVALID)?, &values)?;
                if !value.trim().is_empty() {
                    lines.push(format!("- **{label}:** {value}"));
                    fields[label] = value.into();
                }
            }
            node["fields"] = fields;
            markdown.push(lines.join("\n"));
        }
        nodes.push(node);
    }
    Ok((
        json!({"schema":"galaris.system-prompt/v1","executor":kind,"children":nodes}),
        markdown.join("\n\n"),
    ))
}
