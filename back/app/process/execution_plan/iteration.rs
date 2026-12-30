//! Serial loops use the existing durable occurrence queue. The list belongs
//! to the loop frame and the current value is a read-only local binding. A
//! body cannot accidentally overwrite that value or leak it to the next step.
use super::{
    condition::{self, Condition},
    *,
};

enum Source {
    Field(String),
    Literal(Value),
    While(Condition),
}

pub(super) struct Iteration {
    source: Source,
    item: Option<String>,
    index: Option<String>,
    members: BTreeSet<String>,
}

fn source(kind: &str, config: &BTreeMap<String, Value>, inputs: &[String]) -> Option<Source> {
    if config.keys().any(|key| {
        !matches!(
            (kind, key.as_str()),
            ("for", "items" | "item_variable")
                | ("while", "condition")
                | ("foreach", "array_variable" | "item_variable")
        )
    }) {
        return None;
    }
    match kind {
        "while" => Some(Source::While(Condition::parse(
            config.get("condition")?.as_str()?,
            inputs,
            true,
        )?)),
        "for" => {
            let text = config.get("items")?.as_str()?.trim();
            if text.starts_with('[') {
                let plain: Value = serde_json::from_str(text).ok()?;
                let list = data::pack(Kind::Array, &plain)?;
                if !Kind::Array.accepts(&list["value"]) {
                    return None;
                }
                return Some(Source::Literal(list));
            }
            Some(Source::Field(condition::field(text, inputs)?.to_owned()))
        }
        "foreach" => Some(Source::Field(
            config.get("array_variable")?.as_str()?.to_owned(),
        )),
        _ => None,
    }
}

pub(in crate::app::process) fn valid_config(
    kind: &str,
    config: &BTreeMap<String, Value>,
    inputs: &[String],
) -> bool {
    source(kind, config, inputs).is_some()
        && config
            .get("item_variable")
            .is_none_or(|v| v.as_str().is_some_and(|s| !s.is_empty()))
}

fn internal_edge(source: &str, target: &str, back: bool) -> Flow {
    Flow {
        id: format!("{}:{source}", if back { "return" } else { "enter" }),
        source: source.to_owned(),
        target: target.to_owned(),
        condition: None,
        loop_return: LoopEdge::Plain(false),
        foreach_branch: (!back).then(|| "each".to_string()),
        iteration_return: back,
    }
}

fn flatten(graph: &mut Graph) -> Option<()> {
    let mut nested = vec![];
    for node in &mut graph.nodes {
        if !matches!(node.kind, NodeKind::For | NodeKind::While) {
            if node.body.is_some() {
                return None;
            }
            continue;
        }
        let mut body = node.body.take()?;
        if body.schema_version != graph.schema_version
            || body.execution_agent_id.is_some()
            || !body.actors.is_empty()
            || !body.variables.is_empty()
        {
            return None;
        }
        flatten(&mut body)?;
        let mut start = None;
        for child in &mut body.nodes {
            if child.kind == NodeKind::Start {
                if start.replace(child.id.clone()).is_some() {
                    return None;
                }
                child.kind = NodeKind::BodyStart;
            }
        }
        let mut continuation = graph.flows.iter_mut().filter(|f| f.source == node.id);
        let edge = continuation.next()?;
        if edge.foreach_branch.is_some() || continuation.next().is_some() {
            return None;
        }
        edge.foreach_branch = Some("done".into());
        graph.flows.push(internal_edge(&node.id, &start?, false));
        nested.append(&mut body.nodes);
        graph.flows.append(&mut body.flows);
    }
    graph.nodes.append(&mut nested);
    Some(())
}

pub(super) fn expand(graph: &mut Graph) -> Option<BTreeMap<String, Iteration>> {
    let mut result = BTreeMap::new();
    if graph
        .nodes
        .iter()
        .all(|n| !n.iterates() && n.body.is_none())
        && graph.flows.iter().all(|e| e.foreach_branch.is_none())
    {
        return Some(result);
    }
    flatten(graph)?;
    let vars: BTreeMap<_, _> = graph
        .variables
        .iter()
        .map(|v| (v.name.as_str(), v.kind))
        .collect();
    let mut forward = BTreeMap::<_, Vec<_>>::new();
    for edge in &graph.flows {
        forward.entry(edge.source.as_str()).or_default().push(edge);
    }
    for node in &graph.nodes {
        let edges = forward
            .get(node.id.as_str())
            .map_or(&[] as &[&Flow], Vec::as_slice);
        if !node.iterates() {
            if edges.iter().any(|edge| edge.foreach_branch.is_some()) {
                return None;
            }
            continue;
        }
        let kind = match node.kind {
            NodeKind::For => "for",
            NodeKind::While => "while",
            NodeKind::Foreach => "foreach",
            _ => return None,
        };
        let source = source(kind, &node.config, &node.inputs)?;
        let item = match node.config.get("item_variable") {
            Some(name) => Some(name.as_str()?.to_owned()),
            None if node.kind == NodeKind::Foreach => return None,
            None if node.kind == NodeKind::For && vars.contains_key("item") => Some("item".into()),
            _ => None,
        };
        let index = (node.kind != NodeKind::Foreach && vars.get("index") == Some(&Kind::Integer))
            .then(|| "index".to_string());
        if let Source::Field(name) = &source
            && (vars.get(name.as_str()) != Some(&Kind::Array) || item.as_ref() == Some(name))
        {
            return None;
        }
        if let Some(name) = item.as_deref()
            && (matches!(vars.get(name)?, Kind::File | Kind::Document)
                || index.as_deref() == Some(name))
        {
            return None;
        }
        if edges.len() != 2
            || edges.iter().any(|edge| {
                edge.condition.is_some() || !matches!(edge.loop_return, LoopEdge::Plain(false))
            })
        {
            return None;
        }
        let arm = |which| {
            edges
                .iter()
                .find(|f| f.foreach_branch.as_deref() == Some(which))
                .copied()
        };
        let each = arm("each")?;
        let done = arm("done")?;
        let mut members = BTreeSet::new();
        let mut pending = vec![each.target.as_str()];
        while let Some(key) = pending.pop() {
            if key == done.target || key == node.id {
                return None;
            }
            if members.insert(key.to_string())
                && let Some(next) = forward.get(key)
            {
                pending.extend(next.iter().map(|f| f.target.as_str()));
            }
        }
        if graph
            .flows
            .iter()
            .any(|e| e.id != each.id && members.contains(&e.source) != members.contains(&e.target))
            || graph
                .nodes
                .iter()
                .filter(|n| members.contains(&n.id))
                .any(|n| {
                    n.outputs
                        .iter()
                        .any(|k| item.as_ref() == Some(k) || index.as_ref() == Some(k))
                })
        {
            return None;
        }
        result.insert(
            node.id.clone(),
            Iteration {
                source,
                item,
                index,
                members,
            },
        );
    }
    let mut returns = Vec::new();
    for node in &mut graph.nodes {
        if forward.contains_key(node.id.as_str()) {
            continue;
        }
        let Some((parent, _)) = result
            .iter()
            .filter(|(_, r)| r.members.contains(&node.id))
            .min_by_key(|(_, r)| r.members.len())
        else {
            continue;
        };
        if node.kind == NodeKind::End {
            node.kind = NodeKind::BodyEnd;
        } else if !matches!(
            node.kind,
            NodeKind::Task
                | NodeKind::HumanTask
                | NodeKind::Code
                | NodeKind::Python
                | NodeKind::Rest
        ) {
            return None;
        }
        returns.push(internal_edge(&node.id, parent, true));
    }
    graph.flows.extend(returns);
    Some(result)
}

impl Node {
    pub(super) fn iterates(&self) -> bool {
        matches!(
            self.kind,
            NodeKind::For | NodeKind::While | NodeKind::Foreach
        )
    }
}

impl Plan {
    pub(in crate::app::process) fn iterates(&self, key: &str) -> bool {
        self.iterations.contains_key(key)
    }

    /// The caller commits the updated frame, occurrence receipt and successor
    /// together. A lost worker resumes at the same durable boundary.
    pub(in crate::app::process) fn step_iteration<'a>(
        &'a self,
        key: &str,
        data: &Value,
        native: &mut Value,
    ) -> Option<(Transition<'a>, Value)> {
        let spec = self.iterations.get(key)?;
        let mut frames = native
            .as_object_mut()?
            .remove("iterations")
            .unwrap_or_else(|| json!([]));
        let stack = frames.as_array_mut()?;
        let mut frame = if stack.last().is_some_and(|f| f["node"] == key) {
            stack.pop()?
        } else {
            if stack.iter().any(|f| f["node"] == key) {
                return None;
            }
            let mut start = json!({"node":key,"next":0});
            let collection = match &spec.source {
                Source::Field(name) => Some(data.get(name)?),
                Source::Literal(value) => Some(value),
                Source::While(_) => None,
            };
            if let Some(value) = collection {
                let items = value["value"].as_array()?;
                if value["type"] != "array" {
                    return None;
                }
                if let Some(name) = &spec.item {
                    let var = self.variables.get(name)?;
                    // Validate the entire list before admitting the first side effect.
                    if !items.iter().all(|v| var.accepts(v)) {
                        return None;
                    }
                }
                start["items"] = Value::Array(items.clone());
            }
            start
        };
        let index = frame["next"].as_u64()?;
        let proceed = match &spec.source {
            Source::While(test) => test.decide(data, index)?,
            _ => index < frame["items"].as_array()?.len() as u64,
        };
        let outcome = if proceed {
            let mut binding = Map::new();
            if let Some(name) = &spec.item {
                let value = frame["items"]
                    .as_array()?
                    .get(usize::try_from(index).ok()?)?;
                if !self.variables.get(name)?.accepts(value) {
                    return None;
                }
                binding.insert(name.clone(), value.clone());
            }
            if let Some(name) = &spec.index {
                let value = json!({"type":"int","value":index});
                if !self.variables.get(name)?.accepts(&value) {
                    return None;
                }
                binding.insert(name.clone(), value);
            }
            frame["bindings"] = Value::Object(binding);
            frame["next"] = json!(index.checked_add(1)?);
            stack.push(frame);
            json!({"index":index})
        } else {
            json!({"iterations":index})
        };
        let mut values = Map::new();
        for entry in stack.iter() {
            values.extend(entry["bindings"].as_object()?.clone());
        }
        if stack.is_empty() {
            native.as_object_mut()?.remove("iteration_inputs");
        } else {
            native["iterations"] = frames;
            native["iteration_inputs"] = Value::Object(values);
        }
        let next = if proceed { "each" } else { "done" };
        let flow = self
            .exits
            .get(key)?
            .iter()
            .find(|f| f.foreach_branch.as_deref() == Some(next))?;
        Some((
            Transition::Follow {
                target: &flow.target,
                flow: &flow.id,
                decision: None,
            },
            outcome,
        ))
    }
}

pub(in crate::app::process) fn activity<'a>(graph: &'a Value, key: &str) -> Option<&'a Value> {
    let mut found = None;
    let mut pending = vec![graph];
    while let Some(scope) = pending.pop() {
        for node in scope["nodes"].as_array()? {
            if node["id"] == key && found.replace(node).is_some() {
                return None;
            }
            if matches!(node["kind"].as_str(), Some("for" | "while"))
                && node.get("multi_instance").is_none()
                && node.get("standard_loop").is_none()
            {
                pending.push(&node["body"]);
            }
        }
    }
    found
}

#[cfg(test)]
#[path = "../tests/execution_plan/iteration/mod.rs"]
mod tests;
