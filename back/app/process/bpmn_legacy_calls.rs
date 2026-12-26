//! Admission of registered calls and closed same-document Process references.
//!
//! Runtime lookup, the launcher's permissions and the chosen revision belong
//! to the existing Process engine. A migration is neither admission of a
//! child run nor permission to inspect its definition.

use std::collections::{BTreeMap, HashSet};

use serde::Serialize;
use serde_json::Value;

use super::{
    BPMN, Element, GALARIS, Node, Workflow, actors, documentation, human, trim_legacy, valid_id,
};

#[derive(Serialize)]
pub(super) struct CalledElement {
    name: String,
    namespace: Option<String>,
}

#[derive(Clone, Serialize)]
pub(super) struct GlobalTask {
    id: String,
    namespace: String,
    kind: &'static str,
    name: Option<String>,
    local: bool,
    specification: (),
    script_language: (),
    script: (),
    #[serde(skip_serializing_if = "Option::is_none")]
    instructions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    implementation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    performer: Option<human::HumanPerformer>,
}

pub(super) fn is_local_atomic_task(element: &Element) -> bool {
    element.ns == BPMN
        && matches!(
            element.name.as_str(),
            "globalTask" | "globalManualTask" | "globalUserTask"
        )
}

pub(super) fn local_atomic_task(element: &Element, namespace: &str) -> Option<GlobalTask> {
    let kind = match (element.ns.as_str(), element.name.as_str()) {
        (BPMN, "globalTask") => "globalTask",
        (BPMN, "globalManualTask") => "globalManualTask",
        (BPMN, "globalUserTask") => "globalUserTask",
        _ => return None,
    };
    if !element.quiet() {
        return None;
    }
    let (instructions, implementation, performer) = if kind == "globalUserTask" {
        let implementation = element.attr("implementation");
        if !element.only(&["id", "name", "implementation"])
            || !matches!(implementation, None | Some("##unspecified"))
        {
            return None;
        }
        let mut notes = Vec::new();
        let mut performer = None;
        for child in &element.items {
            if documentation(child) {
                let note = trim_legacy(&child.text);
                if !note.is_empty() {
                    notes.push(note);
                }
            } else if child.is(BPMN, "humanPerformer") && performer.is_none() {
                performer = Some(human::performer(child)?);
            } else {
                // In particular, never infer an empty protocol from a BPMN
                // I/O specification or accept another performer class.
                return None;
            }
        }
        (
            (!notes.is_empty()).then(|| notes.join("\n\n")),
            implementation.map(str::to_owned),
            performer,
        )
    } else {
        // Abstract and manual declarations retain their non-operational
        // meaning; they do not select a person or execute a script.
        if !element.only(&["id", "name"]) || !element.leaf() {
            return None;
        }
        (None, None, None)
    };
    Some(GlobalTask {
        id: element.id()?.into(),
        namespace: namespace.into(),
        kind,
        name: element.attr("name").map(str::to_owned),
        local: true,
        specification: (),
        script_language: (),
        script: (),
        instructions,
        implementation,
        performer,
    })
}

fn validate_global_binding(
    node: &Node,
    task: &GlobalTask,
    roles: &actors::Roles,
    typed: bool,
) -> Option<()> {
    if task.kind != "globalUserTask" {
        return (node.config.is_empty() && node.human_performer.is_none()).then_some(());
    }
    let configured = node.config.get("actor").and_then(Value::as_str);
    if !typed || configured.is_some_and(|actor| roles.get(actor) != Some(&actors::Kind::Human)) {
        return None;
    }
    let selected = node
        .human_performer
        .as_ref()
        .map(|role| role.actor.as_str())
        .or(configured)
        .or_else(|| task.performer.as_ref().map(|role| role.actor.as_str()))?;
    (roles.get(selected) == Some(&actors::Kind::Human)).then_some(())
}

fn code(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 2048
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

pub(super) fn reference(
    element: &Element,
    config: &BTreeMap<String, Value>,
    typed: bool,
) -> Option<Option<CalledElement>> {
    if let Some(raw) = element.attr("calledElement") {
        // Resolve the namespace at the element but do not assume that a bare
        // name is a registered code. The document validates targets separately.
        let value = trim_legacy(raw);
        let name = value.split_once(':').map_or(value, |(_, local)| local);
        if !code(name)
            || !name
                .bytes()
                .next()
                .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
            || (!config.is_empty()
                && !(typed
                    && config.len() == 1
                    && config.get("actor").is_some_and(Value::is_string)))
        {
            return None;
        }
        return Some(Some(CalledElement {
            name: name.into(),
            namespace: element.called_namespace.clone(),
        }));
    }
    if !code(trim_legacy(config.get("process_code")?.as_str()?)) {
        return None;
    }
    match (config.len(), config.get("direct_call")) {
        (1, None) => Some(None),
        (2, Some(Value::Bool(true))) if typed => Some(None),
        // The previous editor persisted this literal identity mapping.
        // Preserve it for editing only. Never interpret an expression.
        (2, None)
            if typed
                && config.get("input_mapping") == Some(&serde_json::json!({"$expr":"data"})) =>
        {
            Some(None)
        }
        _ => None,
    }
}

struct Package<'a> {
    namespace: &'a str,
    process_ids: &'a BTreeMap<&'a str, usize>,
    global_tasks: &'a BTreeMap<String, GlobalTask>,
}

fn targets(
    workflow: &mut Workflow,
    package: Option<&Package<'_>>,
    local: &mut Vec<usize>,
    inherited: Option<&actors::Roles>,
) -> Option<()> {
    let roles = actors::validated(&workflow.actors, inherited)?;
    let typed = workflow.schema_version == "galaris.bpmn/v2";
    let named_entries: HashSet<_> = workflow
        .flows
        .iter()
        .filter(|flow| flow.called_start_event_id.is_some())
        .map(|flow| flow.target.as_str())
        .collect();
    for node in &mut workflow.nodes {
        if let Some(called) = &node.called_element {
            let namespace = called.namespace.as_deref();
            // The executable owner gives these exact registered QNames
            // precedence even over same-document declarations.
            let registered = namespace == Some(GALARIS)
                && called.name.strip_prefix("Process_").is_some_and(code);
            if !registered {
                let package = package?;
                if namespace.is_some_and(|namespace| namespace != package.namespace) {
                    return None;
                }
                if let Some(task) = package.global_tasks.get(&called.name) {
                    // A Global Task is not a called Process and has no
                    // start entry. Data associations require a separate
                    // I/O contract, never an inferred copy of the caller.
                    if named_entries.contains(node.id.as_str())
                        || node.repetition.is_some()
                        || !node.selections.inputs.is_empty()
                        || !node.selections.outputs.is_empty()
                    {
                        return None;
                    }
                    validate_global_binding(node, task, &roles, typed)?;
                    node.global_task = Some(task.clone());
                } else {
                    if !node.config.is_empty() || node.human_performer.is_some() {
                        return None;
                    }
                    local.push(*package.process_ids.get(called.name.as_str())?);
                }
            } else if !node.config.is_empty() || node.human_performer.is_some() {
                return None;
            }
        } else if node.human_performer.is_some() {
            return None;
        }
        if let Some(body) = &mut node.body {
            targets(body, package, local, Some(&roles))?;
        }
    }
    Some(())
}

pub(super) fn registered_targets(workflow: &mut Workflow) -> Option<()> {
    targets(workflow, None, &mut Vec::new(), None)
}

pub(super) fn package_targets(
    namespace: &str,
    processes: &mut [(&str, Workflow)],
    global_tasks: &[GlobalTask],
) -> Option<()> {
    let ids: BTreeMap<_, _> = processes
        .iter()
        .enumerate()
        .map(|(index, (id, _))| (*id, index))
        .collect();
    let mut incoming = vec![0; ids.len()];
    let mut outgoing = Vec::with_capacity(ids.len());
    let global_tasks = global_tasks
        .iter()
        .map(|task| (task.id.clone(), task.clone()))
        .collect();
    let package = Package {
        namespace,
        process_ids: &ids,
        global_tasks: &global_tasks,
    };
    for (_, workflow) in processes {
        let mut local = Vec::new();
        targets(workflow, Some(&package), &mut local, None)?;
        for &target in &local {
            incoming[target] += 1;
        }
        outgoing.push(local);
    }
    // Only closed, finite same-document call graphs are admitted. A cyclic
    // or unresolved model remains the responsibility of the owner compiler.
    let mut ready: Vec<_> = incoming
        .iter()
        .enumerate()
        .filter_map(|(index, count)| (*count == 0).then_some(index))
        .collect();
    let mut checked = 0;
    while let Some(index) = ready.pop() {
        checked += 1;
        for &target in &outgoing[index] {
            incoming[target] -= 1;
            if incoming[target] == 0 {
                ready.push(target);
            }
        }
    }
    (checked == ids.len()).then_some(())
}

pub(super) fn named_entry(extension: &Element) -> Option<String> {
    if !extension.is(BPMN, "extensionElements") || !extension.only(&[]) || !extension.quiet() {
        return None;
    }
    let [reference] = extension.items.as_slice() else {
        return None;
    };
    let id = trim_legacy(&reference.text);
    (reference.is(GALARIS, "calledStartEvent")
        && reference.only(&[])
        && reference.leaf()
        && valid_id(id))
    .then(|| id.into())
}
