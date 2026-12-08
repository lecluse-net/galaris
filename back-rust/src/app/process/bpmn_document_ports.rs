//! Project the original Document editor's per-activity v2 declarations into
//! the registry used by Process. This changes only the compilation tree.

use std::collections::{BTreeMap, HashSet};

use serde_json::{Map, Value, json};

use super::{BPMN, Element, GALARIS};

#[derive(Default)]
struct Declarations {
    positions: BTreeMap<String, usize>,
    values: Vec<Value>,
}

impl Declarations {
    fn select(&mut self, values: Value) -> Option<Vec<String>> {
        let Value::Array(values) = values else {
            return None;
        };
        let mut selected = HashSet::new();
        let mut names = Vec::new();
        for value in values {
            let name = value.get("name")?.as_str()?.to_owned();
            if !selected.insert(name.clone()) {
                return None;
            }
            if let Some(position) = self.positions.get(&name) {
                // Two local declarations can legally have the same legacy
                // name but incompatible contracts. Do not select one.
                if self.values[*position] != value {
                    return None;
                }
            } else {
                self.positions.insert(name.clone(), self.values.len());
                self.values.push(value);
            }
            names.push(name);
        }
        Some(names)
    }
}

fn extension(element: &mut Element) -> Option<&mut Element> {
    element
        .items
        .iter_mut()
        .find(|child| child.is(BPMN, "extensionElements"))
}

fn workflow(process: &mut Element) -> Option<&mut Element> {
    extension(process)?
        .items
        .iter_mut()
        .find(|child| child.is(GALARIS, "workflow"))
}

fn restore(process: &mut Element) -> Option<()> {
    let Some(settings) = workflow(process) else {
        return Some(());
    };
    let mut properties: Map<String, Value> = serde_json::from_str(&settings.text).ok()?;
    if !properties.contains_key("inputs") && !properties.contains_key("outputs") {
        return Some(());
    }
    if properties.get("schema_version")?.as_str()? != "galaris.bpmn/v2"
        || properties.contains_key("variables")
        || process
            .items
            .iter()
            .any(|child| child.is(BPMN, "subProcess"))
    {
        return None;
    }
    let mut registry = Declarations::default();
    let inputs = registry.select(properties.remove("inputs")?)?;
    let outputs = registry.select(properties.remove("outputs")?)?;
    for node in &mut process.items {
        if node.ns != BPMN {
            continue;
        }
        let kind = match node.name.as_str() {
            "startEvent" => 0,
            "endEvent" => 1,
            "task" | "userTask" | "serviceTask" | "scriptTask" | "callActivity" => 2,
            _ => continue,
        };
        let extension = extension(node)?;
        let [config] = extension.items.as_mut_slice() else {
            return None;
        };
        if !config.is(GALARIS, "config") {
            return None;
        }
        let mut payload: Map<String, Value> = serde_json::from_str(&config.text).ok()?;
        let selections = match kind {
            2 => json!({
                "inputs": registry.select(payload.remove("inputs")?)?,
                "outputs": registry.select(payload.remove("outputs")?)?,
            }),
            side => {
                if payload.contains_key("inputs") || payload.contains_key("outputs") {
                    return None;
                }
                // Emit the complete projection consumed by the strict
                // Process compiler without widening its canonical parser.
                if side == 0 {
                    json!({"inputs": &inputs, "outputs": []})
                } else {
                    json!({"inputs": [], "outputs": &outputs})
                }
            }
        };
        config.text = serde_json::to_string(&payload).ok()?;
        extension.items.insert(
            0,
            Element {
                ns: GALARIS.to_owned(),
                name: "variables".into(),
                attrs: BTreeMap::new(),
                called_namespace: None,
                text: serde_json::to_string(&selections).ok()?,
                items: vec![],
            },
        );
    }
    properties.insert("variables".into(), Value::Array(registry.values));
    workflow(process)?.text = serde_json::to_string(&properties).ok()?;
    Some(())
}

pub(super) fn restore_standalone(root: &mut Element) -> Option<()> {
    let mut processes = root
        .items
        .iter_mut()
        .filter(|child| child.is(BPMN, "process"));
    let Some(process) = processes.next() else {
        return Some(());
    };
    if processes.next().is_some() {
        return Some(());
    }
    restore(process)
}
