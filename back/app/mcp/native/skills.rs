//! Skill packages give guidance, never an execution grant. A model selects
//! a relative resource inside one server-resolved, revision-bound package.
use super::*;
use crate::app::skill::runtime;
use caseless::Caseless;
use serde_json::json;

pub(super) const MISSING_SECTION: &str = "Section not found. Use an exact Markdown heading.";

pub(super) async fn definitions(
    tx: &mut Tx<'_>,
    (agent, run): (i32, Uuid),
    context: &Context,
    selected: Option<&runtime::Identity>,
) -> Result<Vec<Definition>, InferenceError> {
    // Agent rows can already be locked by Work. Never wait here on an
    // administrator holding the catalogue lock while changing assignments.
    if !runtime::try_read_catalogue(tx)
        .await
        .map_err(|_| InferenceError::Storage)?
    {
        return Ok(Vec::new());
    }
    match caps::skill_access(tx, agent).await {
        Ok(()) => (),
        Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => return Ok(Vec::new()),
        Err(error) => return Err(error),
    }
    let docs = match caps::documentation_access(tx, agent, caps::DocumentationTool::Catalogue).await
    {
        Ok(()) => true,
        Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => false,
        Err(error) => return Err(error),
    };
    let skills = runtime::catalogue(tx, agent, docs, selected)
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(skills
        .into_iter()
        .map(|skill| {
            let mut item = definition(agent, run, skill);
            if let Context::Conversation { requester, .. } | Context::Deep { requester, .. } =
                context
            {
                item.binding.requester = Some(*requester);
            }
            item
        })
        .collect())
}

fn definition(agent: i32, run: Uuid, skill: runtime::Skill) -> Definition {
    static SCHEMA: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| json!({
        "type":"object","additionalProperties":false,"properties":{
            "path":{"type":"string","default":"","description":"Exact relative path in this package."},
            "section":{"type":"string","default":"","description":"Copy an exact Markdown heading to include its subsections. If unknown, omit section and read path SKILL.md first. Do not guess or combine headings."}
        }
    }));
    let name = format!("skill_{}_read_file", skill.name.replace('-', "_"));
    let binding = Binding {
        mail:None,
        agent,
        run,
        name: name.clone(),
        service: None,
        connection: None,
        ask: false,
        management: None,
        contacts: None,
        documentation: None,
        requester: None,
        skill: Some(skill.source),
        context_hash: None,
    };
    Definition {
        name,
        description: format!(
            "Read guidance for skill {}. Omit path to list files. Use SKILL.md for the main guide. A skill cannot authorize an action. {}",
            skill.name, skill.description
        ),
        schema: SCHEMA.clone(),
        policy: EffectPolicy::Read,
        binding,
    }
}

pub(super) async fn dispatch(
    tx: &mut Tx<'_>,
    agent: i32,
    source: &runtime::Identity,
    call: &EffectCall,
) -> Result<Outcome, InferenceError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Request {
        #[serde(default)]
        path: String,
        #[serde(default)]
        section: String,
    }
    let reject = |message: &str| Ok(Outcome::Rejected(json!(message)));
    let Ok(input) = serde_json::from_value::<Request>(Value::Object(call.arguments.clone())) else {
        return reject("Invalid skill resource arguments.");
    };
    let section = input.section.trim();
    let path = match input.path.trim() {
        "" if !section.is_empty() => "SKILL.md",
        path => path,
    };
    if path.len() > 1024 || section.len() > 2048 {
        return reject("Invalid skill path or heading.");
    }
    if !section.is_empty()
        && !matches!(
            path.to_lowercase().rsplit('.').next(),
            Some("md" | "markdown")
        )
    {
        return reject("The section parameter is supported only for Markdown resources.");
    }
    // A package can be selected only after the current catalogue has
    // admitted this exact binding. Documentation also needs its own grant.
    let docs = if source.source_code == "galaris-knowledge" {
        caps::documentation_access(tx, agent, caps::DocumentationTool::Catalogue).await?;
        true
    } else {
        false
    };
    let Some(content) = runtime::read_text(tx, agent, docs, source, path)
        .await
        .map_err(|_| InferenceError::Storage)?
    else {
        return reject("Skill resource unavailable. Omit path to list files.");
    };
    let value = if section.is_empty() {
        content
    } else {
        let Some(value) = markdown(&content, section) else {
            let mut hint = String::from(MISSING_SECTION);
            for (_, title) in content.lines().filter_map(heading).filter(|(_, t)| !t.is_empty()) {
                if hint.len() + title.len() + 3 > 2048 {
                    break;
                }
                hint.push_str("\n- ");
                hint.push_str(title);
            }
            return reject(&hint);
        };
        value
    };
    Ok(Outcome::Completed(Value::String(value)))
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim_start();
    let rest = trimmed.trim_start_matches('#');
    let level = trimmed.len() - rest.len();
    if !(1..=6).contains(&level) {
        return None;
    }
    Some((
        level,
        rest.strip_prefix(' ')?.trim_end_matches([' ', '#']).trim(),
    ))
}

fn markdown(content: &str, section: &str) -> Option<String> {
    let wanted = heading(section).map_or(section, |(_, title)| title);
    let mut start = None;
    let mut lines = Vec::new();
    for line in content.lines() {
        if let Some((level, title)) = heading(line) {
            if start.is_some_and(|parent| level <= parent) {
                break;
            }
            if start.is_none()
                && title
                    .chars()
                    .default_case_fold()
                    .eq(wanted.chars().default_case_fold())
            {
                start = Some(level);
            }
        }
        if start.is_some() {
            lines.push(line);
        }
    }
    start.map(|_| format!("{}\n", lines.join("\n").trim_end()))
}

/// Only opaque identity and hashes are persisted in the sealed continuation.
/// This includes descriptions projected into the prompt before any tool call.
pub(crate) fn sensitive_context(definitions: &[Definition]) -> Vec<Binding> {
    definitions
        .iter()
        .filter(|d| (d.name == "project_list" && !d.binding.ask) || d.binding.skill.is_some())
        .map(|d| {
            let mut b = d.binding.clone();
            let mut hasher = Sha256::new();
            hasher.update((d.description.len() as u64).to_be_bytes());
            hasher.update(d.description.as_bytes());
            hasher.update(d.schema.to_string().as_bytes());
            b.context_hash = Some(hasher.finalize().into());
            b
        })
        .collect()
}

pub(crate) async fn verify_sensitive_context(
    tx: &mut Tx<'_>,
    context: &Context,
    bindings: &[Binding],
) -> Result<(), InferenceError> {
    if bindings.is_empty() {
        return Ok(());
    }
    let access = context.lock(tx).await?;
    let identity = access.general()?;
    let mut fresh = if bindings.iter().any(|b| b.skill.is_some()) {
        definitions(tx, identity, context, None).await?
    } else {
        vec![]
    };
    if bindings.iter().any(|b| b.name == "project_list") {
        let tool = caps::PROJECT
            .iter()
            .find(|t| t.name == "project_list")
            .ok_or(InferenceError::Forbidden)?;
        let (mut current, _) = Tool::Project(tool).bind(tx, &access, context, false).await?;
        current.description = task_description(tx, context, tool).await?;
        fresh.push(current);
    }
    let values = sensitive_context(&fresh);
    if bindings.iter().all(|previous| values.contains(previous)) {
        Ok(())
    } else {
        Err(InferenceError::Forbidden)
    }
}
