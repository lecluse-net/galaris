//! Encode in deterministic key order without recursion. Database snapshots
//! remain raw JSON between levels, including when a diagnostic itself embeds
//! stringified JSON. Redact at the leaf before computing the stored digest.
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, value::RawValue};

use super::{clean_text, hash, secret_key};

pub(crate) type Fields = BTreeMap<String, Box<RawValue>>;

pub(in crate::app::incident) struct Trace {
    pub payload: Box<RawValue>,
    pub redacted: BTreeSet<String>,
    pub hash: String,
    pub bytes: i32,
}

enum Node {
    Parsed(Value),
    Wire(Box<RawValue>),
}

enum Step {
    Emit(Node),
    Enter(String, Node, bool),
    Path(usize),
    Separator(char),
    Embedded {
        original: String,
        start: usize,
        edits: usize,
    },
}

fn discard(value: Node) {
    // A masked subtree can itself contain a long chain of arrays.
    if let Node::Parsed(value) = value {
        let mut pending = vec![value];
        while let Some(value) = pending.pop() {
            match value {
                Value::Array(values) => pending.extend(values),
                Value::Object(object) => pending.extend(object.into_iter().map(|(_, value)| value)),
                _ => {}
            }
        }
    }
}

fn object(stack: &mut Vec<Step>, values: impl IntoIterator<Item = (String, Node)>) {
    let values: BTreeMap<_, _> = values.into_iter().collect();
    stack.push(Step::Separator('}'));
    for (index, (key, value)) in values.into_iter().enumerate().rev() {
        stack.push(Step::Enter(key, value, true));
        if index != 0 {
            stack.push(Step::Separator(','));
        }
    }
}

fn array(stack: &mut Vec<Step>, values: impl DoubleEndedIterator<Item = Node> + ExactSizeIterator) {
    stack.push(Step::Separator(']'));
    for (index, value) in values.enumerate().rev() {
        stack.push(Step::Enter(index.to_string(), value, false));
        if index != 0 {
            stack.push(Step::Separator(','));
        }
    }
}

fn encode(
    payload: Map<String, Value>,
    fields: Fields,
) -> serde_json::Result<(String, BTreeSet<String>)> {
    let mut redacted = BTreeSet::new();
    let mut edits = 0;
    let mut path = String::from("$");
    let mut output = String::from("{");
    let mut stack = Vec::new();
    object(
        &mut stack,
        payload
            .into_iter()
            .map(|(k, v)| (k, Node::Parsed(v)))
            .chain(fields.into_iter().map(|(k, v)| (k, Node::Wire(v)))),
    );
    while let Some(step) = stack.pop() {
        let value = match step {
            Step::Separator(ch) => {
                output.push(ch);
                continue;
            }
            Step::Path(length) => {
                path.truncate(length);
                continue;
            }
            Step::Embedded {
                original,
                start,
                edits: before,
            } => {
                let wire = if edits == before {
                    original
                } else {
                    output.split_off(start)
                };
                output.truncate(start);
                output.push_str(&serde_json::to_string(&wire)?);
                continue;
            }
            Step::Enter(key, node, field) => {
                stack.push(Step::Path(path.len()));
                if field {
                    let clean = clean_text(&key);
                    path.push('.');
                    path.push_str(&clean);
                    output.push_str(&serde_json::to_string(&clean)?);
                    output.push(':');
                    if clean != key {
                        redacted.insert(path.clone());
                        edits += 1;
                    }
                    if secret_key(&clean) {
                        redacted.insert(path.clone());
                        edits += 1;
                        output.push_str("\"[REDACTED]\"");
                        discard(node);
                        continue;
                    }
                } else {
                    path.push('[');
                    path.push_str(&key);
                    path.push(']');
                }
                stack.push(Step::Emit(node));
                continue;
            }
            Step::Emit(Node::Parsed(Value::Object(map))) => {
                output.push('{');
                object(
                    &mut stack,
                    map.into_iter().map(|(k, v)| (k, Node::Parsed(v))),
                );
                continue;
            }
            Step::Emit(Node::Parsed(Value::Array(values))) => {
                output.push('[');
                array(&mut stack, values.into_iter().map(Node::Parsed));
                continue;
            }
            Step::Emit(Node::Parsed(Value::String(value))) => value,
            Step::Emit(Node::Parsed(scalar)) => {
                output.push_str(&scalar.to_string());
                continue;
            }
            Step::Emit(Node::Wire(raw)) => match raw.get().as_bytes().first() {
                Some(b'{') => {
                    let map: Fields = serde_json::from_str(raw.get())?;
                    output.push('{');
                    object(&mut stack, map.into_iter().map(|(k, v)| (k, Node::Wire(v))));
                    continue;
                }
                Some(b'[') => {
                    let values: Vec<Box<RawValue>> = serde_json::from_str(raw.get())?;
                    output.push('[');
                    array(&mut stack, values.into_iter().map(Node::Wire));
                    continue;
                }
                Some(b'"') => serde_json::from_str::<String>(raw.get())?,
                _ => {
                    output.push_str(raw.get());
                    continue;
                }
            },
        };
        if value.trim_start().starts_with(['{', '['])
            && let Ok(raw) = serde_json::from_str::<Box<RawValue>>(&value)
        {
            stack.push(Step::Embedded {
                original: value,
                start: output.len(),
                edits,
            });
            stack.push(Step::Emit(Node::Wire(raw)));
        } else {
            let clean = clean_text(&value);
            if clean != value {
                edits += 1;
                redacted.insert(path.clone());
            }
            output.push_str(&serde_json::to_string(&clean)?);
        }
    }
    Ok((output, redacted))
}

pub(in crate::app::incident) fn trace(
    payload: Map<String, Value>,
    fields: Fields,
) -> Result<Trace, sqlx::Error> {
    let codec = |e| sqlx::Error::Encode(Box::new(e));
    let (encoded, redacted) = encode(payload, fields).map_err(codec)?;
    let bytes = i32::try_from(encoded.len()).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
    Ok(Trace {
        hash: hash(encoded.as_bytes()),
        bytes,
        redacted,
        payload: RawValue::from_string(encoded).map_err(codec)?,
    })
}
