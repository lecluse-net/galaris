//! Rebuild a request from the frozen activity ports before sending it.
use super::{Activity, Value};
use serde_json::Map;

type Ports = Map<String, Value>;

pub(in crate::app::process) fn intent(task: &Value, data: &Ports) -> Option<(Ports, Value)> {
    let mut ports = Ports::new();
    if let Some(inputs) = task.get("inputs") {
        for name in inputs.as_array()? {
            let name = name.as_str()?;
            if ports
                .insert(name.to_owned(), data.get(name)?.clone())
                .is_some()
            {
                return None;
            }
        }
    }
    let mut request = task["config"]["request"].clone();
    request.as_object()?;
    // The same large variable can occur in many leaves. Bound expansion
    // before copying each value into the durable receipt.
    let mut remaining = 18_000_000usize.checked_sub(serde_json::to_vec(&request).ok()?.len())?;
    resolve(&mut request, &ports, &mut remaining)?;
    Some((ports, request))
}

fn resolve(value: &mut Value, ports: &Ports, remaining: &mut usize) -> Option<()> {
    match value {
        Value::Object(fields) if fields.len() == 1 && fields.contains_key("$expr") => {
            let name = fields["$expr"].as_str()?.strip_prefix("input.")?;
            if !name.as_bytes().first()?.is_ascii_alphabetic()
                || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                return None;
            }
            let scalar = ports.get(name)?.get("value")?;
            if scalar.is_object() || scalar.is_array() {
                return None;
            }
            *remaining = remaining.checked_sub(serde_json::to_vec(scalar).ok()?.len())?;
            *value = scalar.clone();
        }
        Value::Object(fields) => {
            for (key, child) in fields {
                if key.starts_with('$') {
                    return None;
                }
                resolve(child, ports, remaining)?;
            }
        }
        Value::Array(items) => {
            for child in items {
                resolve(child, ports, remaining)?;
            }
        }
        _ => (),
    }
    Some(())
}

pub(super) fn matches(row: &Activity, node: &Value) -> bool {
    let Some(data) = row.context["integration_baseline"].as_object() else {
        return false;
    };
    let Some((ports, request)) = intent(node, data) else {
        return false;
    };
    row.input.as_object() == Some(&ports) && row.receipt["request"] == request
}
