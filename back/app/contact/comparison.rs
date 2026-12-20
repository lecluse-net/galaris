//! Stable Python-compatible observations, shared by capture and reconciliation.

use caseless::Caseless;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use unicode_normalization::{UnicodeNormalization, char::canonical_combining_class};

use super::{coordinates::clean_space, directory::Card};

pub(super) fn name_key(name: &str) -> String {
    clean_space(
        &name
            .chars()
            .default_case_fold()
            .nfkd()
            .filter(|&ch| canonical_combining_class(ch) == 0)
            .collect::<String>(),
    )
}

pub(super) fn snapshot(contact: &Card) -> Value {
    json!({
        "id": contact.memory_item_id, "name": contact.display_name,
        "identities": contact.identities.iter().map(|item| json!({
            "kind": item.kind, "platform": item.namespace, "value": item.external_id
        })).collect::<Vec<_>>(),
        "coordinates": contact.coordinates,
    })
}

pub(super) fn digest(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

// Preserve the historical json.dumps(sort_keys=True, ensure_ascii=False)
// separators even if another dependency enables serde_json/preserve_order.
pub(super) fn canonical(value: &Value) -> String {
    match value {
        Value::Array(values) => format!(
            "[{}]",
            values.iter().map(canonical).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(object) => {
            let mut keys = object.keys().collect::<Vec<_>>();
            keys.sort_unstable();
            let entries = keys
                .into_iter()
                .map(|key| format!("{}: {}", json!(key), canonical(&object[key])));
            format!("{{{}}}", entries.collect::<Vec<_>>().join(", "))
        }
        value => value.to_string(),
    }
}

pub(super) fn fingerprint(item: &Card) -> String {
    digest(&canonical(&snapshot(item)))
}

/// Keep only fixed-size digests while scanning the directory. Stream the
/// historical sorted, pipe-separated representation into the hash.
pub(super) fn directory_fingerprint(mut hashes: Vec<String>) -> String {
    hashes.sort_unstable();
    let mut state = Sha256::new();
    for (index, hash) in hashes.into_iter().enumerate() {
        if index != 0 {
            state.update(b"|");
        }
        state.update(hash.as_bytes());
    }
    hex::encode(state.finalize())
}

/// difflib.SequenceMatcher ratio over Unicode scalar values. Select the first
/// longest common contiguous run and independently match either side. Popular
/// characters may extend a run but cannot start one for long right operands.
pub(super) fn similarity(left: &str, right: &str) -> f64 {
    use std::collections::HashMap;
    if left == right {
        return 1.0;
    }
    let a: Vec<_> = left.chars().collect();
    let b: Vec<_> = right.chars().collect();
    let mut indexes = HashMap::<_, Vec<usize>>::new();
    for (j, &ch) in b.iter().enumerate() {
        indexes.entry(ch).or_default().push(j);
    }
    if b.len() >= 200 {
        indexes.retain(|_, items| items.len() <= b.len() / 100 + 1);
    }
    let mut pending = vec![(0, a.len(), 0, b.len())];
    let mut matches = 0;
    while let Some((lo, hi, start, end)) = pending.pop() {
        let (mut x, mut y, mut len) = (lo, start, 0);
        let mut lengths = vec![0; end - start + 1];
        for i in lo..hi {
            let mut next = vec![0; lengths.len()];
            for &j in indexes.get(&a[i]).into_iter().flatten() {
                if j < start || j >= end {
                    continue;
                }
                let n = lengths[j - start] + 1;
                next[j + 1 - start] = n;
                if n > len {
                    (x, y, len) = (i + 1 - n, j + 1 - n, n);
                }
            }
            lengths = next;
        }
        while x > lo && y > start && a[x - 1] == b[y - 1] {
            x -= 1;
            y -= 1;
            len += 1;
        }
        while x + len < hi && y + len < end && a[x + len] == b[y + len] {
            len += 1;
        }
        if len == 0 {
            continue;
        }
        matches += len;
        if x > lo && y > start {
            pending.push((lo, x, start, y));
        }
        if x + len < hi && y + len < end {
            pending.push((x + len, hi, y + len, end));
        }
    }
    2. * matches as f64 / (a.len() + b.len()) as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshots_and_matching_preserve_unicode_order_and_common_characters() {
        assert_eq!(name_key("  STRAẞE   Élise  "), "strasse elise");
        assert_eq!(
            canonical(&json!({"é": ["a,b"], "a": false})),
            r#"{"a": false, "é": ["a,b"]}"#
        );
        assert_eq!(similarity("tide", "diet"), 0.25);
        assert_eq!(similarity("diet", "tide"), 0.5);
        assert_eq!(
            similarity(&"aa".repeat(100), &format!("b{}", "a".repeat(200))),
            0.
        );
    }
}
