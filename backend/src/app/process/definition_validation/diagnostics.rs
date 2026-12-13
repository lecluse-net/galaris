//! For each consumed variable, walk paths on which it is still missing.
//! A synchronizing join may obtain it from another token.
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};

pub(super) fn missing(graph: &Value) -> Option<Vec<Value>> {
    if graph["schema_version"] != "galaris.bpmn/v2" {
        return Some(vec![]);
    }
    let defaults: HashSet<_> = graph["variables"]
        .as_array()?
        .iter()
        .filter(|v| !v["default"].is_null())
        .filter_map(|v| v["name"].as_str())
        .collect();
    let nodes = graph["nodes"].as_array()?;
    let count = nodes.len();
    let by_id: HashMap<_, _> = nodes
        .iter()
        .enumerate()
        .map(|(i, node)| (node["id"].as_str().unwrap(), i))
        .collect();
    let mut successors = vec![Vec::new(); count];
    let mut incoming = vec![0; count];
    for flow in graph["flows"].as_array()? {
        let source = *by_id.get(flow["source"].as_str()?)?;
        let target = *by_id.get(flow["target"].as_str()?)?;
        successors[source].push(target);
        incoming[target] += 1;
    }
    let start = nodes.iter().position(|node| node["kind"] == "start")?;
    let mut order = Vec::new();
    let mut consumers: HashMap<&str, HashSet<usize>> = HashMap::new();
    let mut produces = vec![HashSet::new(); count];
    for (i, node) in nodes.iter().enumerate() {
        if i == start {
            continue;
        }
        let end = node["kind"] == "end";
        if !end {
            for value in node["outputs"].as_array()? {
                produces[i].insert(value.as_str()?);
            }
        }
        let reads = if end {
            &node["outputs"]
        } else {
            &node["inputs"]
        };
        for value in reads.as_array()? {
            let name = value.as_str()?;
            if defaults.contains(name) || nodes[start]["inputs"].as_array()?.contains(value) {
                continue;
            }
            let readers = consumers.entry(name).or_default();
            if readers.is_empty() {
                order.push(name)
            }
            readers.insert(i);
        }
    }
    let title = |i: usize| {
        nodes[i]["title"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| nodes[i]["id"].as_str().unwrap())
    };
    let mut result = Vec::new();
    let mut bytes = 0;
    for name in order {
        let mut previous = vec![None; count];
        let mut pending = VecDeque::from([start]);
        previous[start] = Some(start);
        while let Some(key) = pending.pop_front() {
            if incoming[key] > 1 && nodes[key]["kind"] == "parallel" {
                continue;
            }
            if consumers[name].contains(&key) {
                let mut path = vec![title(key)];
                let mut cursor = key;
                while cursor != start {
                    cursor = previous[cursor]?;
                    path.push(title(cursor));
                }
                path.reverse();
                if path.len() > 18 {
                    let end = path.len() - 13;
                    path.splice(4..end, ["…"]);
                }
                let label = title(key);
                let message = format!("{label}: {name} may be missing along {}.", path.join(" → "));
                let item = json!({"code":"variable_missing_on_path","severity":"warning","node":nodes[key]["id"],
                    "body_path":[],"title":label,"variable":name,"path":path,"message":message});
                // Avoid unbounded amplification of long repeated path labels.
                bytes += item.to_string().len();
                if bytes > 2_000_000 {
                    return None;
                }
                result.push(item);
            }
            if produces[key].contains(name) {
                continue;
            }
            for &next in &successors[key] {
                if previous[next].is_none() {
                    previous[next] = Some(key);
                    pending.push_back(next);
                }
            }
        }
    }
    Some(result)
}
