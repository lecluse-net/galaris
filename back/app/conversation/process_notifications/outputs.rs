use super::*;
use serde_json::json;
use sqlx::Acquire;
use std::collections::BTreeMap;

struct Row {
    label: String,
    text: String,
    resource: bool,
}

fn resource_candidate(text: &str) -> bool {
    let Some((scheme, path)) = text.split_once("://") else {
        return false;
    };
    if path.is_empty() || path.ends_with('/') || path.chars().any(char::is_whitespace) {
        return false;
    }
    let canonical = |id: &str| Uuid::parse_str(id).is_ok_and(|value| value.to_string() == id);
    match scheme {
        "workspace" | "processus" => false,
        "file" | "memory" => canonical(path),
        "document" | "data" => match path.split_once("/attachments/") {
            Some((document, file)) => canonical(document) && canonical(file),
            None => canonical(path),
        },
        _ => {
            scheme.starts_with(|c: char| c.is_ascii_lowercase())
                && scheme.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'+' | b'.' | b'-')
                })
        }
    }
}

fn visit(rows: &mut Vec<Row>, label: String, value: &Value, envelope: bool, typed: bool) {
    let (value, resource) = if envelope && value.is_object() {
        (
            &value["value"],
            matches!(
                value["type"].as_str(),
                Some("File" | "Dataset" | "Document")
            ),
        )
    } else {
        (value, false)
    };
    match value {
        Value::Object(object) if !object.is_empty() => {
            for (name, item) in object {
                let key = if label.is_empty() {
                    name.clone()
                } else {
                    format!("{label}.{name}")
                };
                visit(rows, key, item, envelope, typed);
            }
        }
        Value::Array(items) if !items.is_empty() => {
            for (index, item) in items.iter().enumerate() {
                visit(
                    rows,
                    format!("{label}[{}]", index + 1),
                    item,
                    envelope,
                    typed,
                );
            }
        }
        _ => {
            let text = value
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| value.to_string());
            rows.push(Row {
                label,
                resource: (resource || !typed) && resource_candidate(&text),
                text,
            });
        }
    }
}

fn flatten(output: &Value, typed: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    if let Some(fields) = output.as_object() {
        for (name, item) in fields {
            visit(&mut rows, name.clone(), item, typed, typed);
        }
    } else if !output.is_null() {
        visit(&mut rows, String::new(), output, false, typed);
    }
    rows
}

fn heading(run: &Terminal) -> String {
    let fr = run.language == "fr";
    let label = &run.label;
    if run.status != "success" {
        let mut text = if fr {
            format!("{label} — arrêté avec l’état {}.", run.status)
        } else {
            format!("{label} — stopped with status {}.", run.status)
        };
        if let Some(error) = run.error.as_ref().filter(|e| !e.is_empty()) {
            text.push_str("\n\n");
            text.push_str(error);
        }
        return text;
    }
    let mut text = if fr {
        format!("{label} — terminé.")
    } else {
        format!("{label} — completed.")
    };
    let summary = match run.summary.as_ref() {
        Some(Value::String(s)) => s.trim().to_owned(),
        Some(v @ Value::Object(o)) if !o.is_empty() => {
            serde_json::to_string_pretty(v).unwrap_or_default()
        }
        Some(v @ Value::Array(a)) if !a.is_empty() => {
            serde_json::to_string_pretty(v).unwrap_or_default()
        }
        Some(Value::Bool(true)) => "True".to_owned(),
        Some(Value::Number(n)) if n.as_f64() != Some(0.0) => n.to_string(),
        _ => String::new(),
    };
    if !summary.is_empty() {
        text.push_str("\n\n");
        text.push_str(&summary);
    }
    text
}

async fn describe(tx: &mut Tx<'_>, agent: i32, user: i32, uri: &str) -> Option<String> {
    if uri.starts_with("document://") || uri.starts_with("data://") {
        let item = crate::app::document::work_files::read(
            tx,
            user,
            agent,
            None,
            "file_info",
            json!({"uri":uri}),
            false,
        )
        .await
        .ok()?;
        if item["is_collection"] != false || item["uri"] != uri {
            return None;
        }
        return item["name"].as_str().map(str::to_owned);
    }
    #[cfg(target_os = "linux")]
    if let Some(file) = crate::app::file_share::managed::file_id(uri) {
        let mut entries = crate::app::file_share::managed_metadata(tx, agent, &[file])
            .await
            .ok()?;
        return entries.remove(&file).map(|(name, _, _)| name);
    }
    None
}

pub(super) async fn present(
    tx: &mut Tx<'_>,
    run: &Terminal,
    room: Uuid,
    agent: i32,
    user: i32,
) -> Result<(String, Vec<String>), InferenceError> {
    let mut text = heading(run);
    let mut resources = Vec::new();
    let Some(output) = run.output.as_ref().filter(|_| run.status == "success") else {
        return Ok((text, resources));
    };
    let unavailable = if run.language == "fr" {
        "Pièce jointe indisponible"
    } else {
        "Attachment unavailable"
    };
    let rows = flatten(output, run.typed);
    let references: Vec<_> = rows.iter().filter(|row| row.resource).map(|row| row.text.clone())
        .collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    let mut uploads = if references.is_empty() {
        BTreeMap::new()
    } else {
        let mut probe = tx.begin().await.map_err(storage)?;
        match crate::app::file_share::process_reply_names(&mut probe, room, run.run_id, agent, user, &references).await {
            Ok(names) => { probe.commit().await.map_err(storage)?; names }
            Err(_) => { probe.rollback().await.map_err(storage)?; BTreeMap::new() }
        }
    };
    let mut labels = BTreeMap::new();
    for (index, row) in rows.into_iter().enumerate() {
        text.push_str(if index == 0 { "\n\n" } else { "\n" });
        if !row.label.is_empty() {
            text.push_str(&row.label);
            text.push_str(" : ");
        }
        if !row.resource {
            text.push_str(&row.text);
            continue;
        }
        if let Some(name) = uploads.remove(&row.text) {
            resources.push(row.text.clone());
            labels.insert(row.text.clone(), Some(name));
        } else if !labels.contains_key(&row.text) {
            // Preserve the text when one provider refuses the attachment or
            // fails its SQL lookup. No provider receives a network call here.
            let mut probe = tx.begin().await.map_err(storage)?;
            let name = describe(&mut probe, agent, user, &row.text).await;
            if name.is_some() {
                probe.commit().await.map_err(storage)?;
                resources.push(row.text.clone());
            } else {
                probe.rollback().await.map_err(storage)?;
            }
            labels.insert(row.text.clone(), name);
        }
        text.push_str(labels[&row.text].as_deref().unwrap_or(unavailable));
    }
    Ok((text, resources))
}

#[test]
fn process_outputs_only_unwrap_frozen_typed_envelopes() {
    let prose = flatten(
        &json!({"note":"See file://example","invalid":"file://example","folder":"console://docs/"}),
        false,
    );
    assert!(prose.iter().all(|r| !r.resource));
    let plain = flatten(&json!({"event":{"type":"invoice","value":0}}), false);
    assert!(
        plain
            .iter()
            .any(|r| r.label == "event.type" && r.text == "invoice")
    );
    assert!(
        plain
            .iter()
            .any(|r| r.label == "event.value" && r.text == "0")
    );
    let typed = flatten(
        &json!({"result":{"type":"array","value":[{"type":"File","value":null},{"type":"array","value":[]},{"type":"string","value":""}]}}),
        true,
    );
    assert_eq!(
        typed
            .iter()
            .map(|r| (r.label.as_str(), r.text.as_str()))
            .collect::<Vec<_>>(),
        [
            ("result[1]", "null"),
            ("result[2]", "[]"),
            ("result[3]", "")
        ]
    );
}
