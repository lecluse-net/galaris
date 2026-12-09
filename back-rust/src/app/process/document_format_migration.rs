use std::ops::Range;

use serde_json::Value;
use sqlx::PgConnection;

use crate::core::dbadmin::{
    DbAdminError,
    ddl::Kind,
    module_actions::{Contraction, ModuleAction, Phase, Requirement},
};

const WORKFLOW_NAMESPACE: &str = "https://galaris.ai/bpmn/v1";
const LEGACY_KEY: &str = "document_type";
const FORMAT_KEY: &str = "document_format";

pub(super) const TRANSFER: ModuleAction = ModuleAction {
    key: "app.process.document_format_constraints",
    phase: Phase::AfterDataset,
    checksum: "rename-only-document-format-constraints-v1",
    compatible_checksums: &[],
    once_per_checksum: false,
    required: true,
    contractions: &[
        Contraction::Column {
            table: "documents",
            column: "document_type",
        },
        Contraction::Object {
            table: "documents",
            kind: Kind::CheckConstraint,
            name: "ck_documents_type",
        },
    ],
    requires_schema: &[
        Requirement {
            table: "process_definitions",
            column: Some("bpmn_xml"),
        },
        Requirement {
            table: "process_definition_revisions",
            column: Some("bpmn_xml"),
        },
        Requirement {
            table: "process_runs",
            column: Some("launch_snapshot"),
        },
    ],
    predicate: |delta| {
        delta.column_removed("documents", "document_type") || delta.table_added("documents")
    },
    apply: |connection, _| Box::pin(async move { migrate(connection, true).await.map(|_| ()) }),
    postcondition: |connection, _| Box::pin(migrate(connection, false)),
};

async fn migrate(connection: &mut PgConnection, write: bool) -> Result<bool, DbAdminError> {
    // Keep saved definitions, revisions and launches stable through both the
    // migration and the postcondition immediately before contraction.
    sqlx::query(
        "LOCK TABLE public.process_definition_revisions, public.process_definitions, public.process_runs
         IN SHARE ROW EXCLUSIVE MODE",
    )
    .execute(&mut *connection)
    .await?;
    for (table, key_type, column, json) in [
        ("process_definitions", "integer", "bpmn_xml", false),
        ("process_definition_revisions", "uuid", "bpmn_xml", false),
        ("process_runs", "uuid", "launch_snapshot", true),
    ] {
        let select = format!(
            "SELECT id::text, {column}::text FROM public.{table}
             WHERE ($1::text IS NULL OR id > $1::text::{key_type})
               AND strpos({column}::text, 'document_type') > 0
             ORDER BY id LIMIT 100",
        );
        let cast = if json { "::jsonb" } else { "" };
        let update = format!(
            "UPDATE public.{table} SET {column}=$1::text{cast} WHERE id=$2::text::{key_type}",
        );
        let mut cursor: Option<String> = None;
        loop {
            let rows: Vec<(String, String)> = sqlx::query_as(&select)
                .bind(cursor.as_deref())
                .fetch_all(&mut *connection)
                .await?;
            if rows.is_empty() {
                break;
            }
            for (id, original) in rows {
                let changed = if json {
                    rename_snapshot(&original)?
                } else {
                    rename_bpmn(&original)?
                };
                if let Some(changed) = changed {
                    if !write {
                        return Ok(false);
                    }
                    sqlx::query(&update)
                        .bind(changed)
                        .bind(&id)
                        .execute(&mut *connection)
                        .await?;
                }
                cursor = Some(id);
            }
        }
    }
    Ok(true)
}

fn rename_graph(value: &mut Value) -> Result<bool, DbAdminError> {
    let mut changed = false;
    if let Some(variables) = value.get_mut("variables").and_then(Value::as_array_mut) {
        for variable in variables.iter_mut().filter_map(Value::as_object_mut) {
            if let Some(old) = variable.remove(LEGACY_KEY) {
                if variable.get(FORMAT_KEY).is_some_and(|new| *new != old) {
                    return Err(DbAdminError::Message(
                        "Conflicting persisted document format constraints",
                    ));
                }
                variable.insert(FORMAT_KEY.into(), old);
                changed = true;
            }
        }
    }
    if let Some(nodes) = value.get_mut("nodes").and_then(Value::as_array_mut) {
        for body in nodes.iter_mut().filter_map(|node| node.get_mut("body")) {
            changed |= rename_graph(body)?;
        }
    }
    Ok(changed)
}

fn rename_snapshot(input: &str) -> Result<Option<String>, DbAdminError> {
    let mut snapshot: Value = serde_json::from_str(input)
        .map_err(|_| DbAdminError::Message("Invalid persisted Process launch snapshot"))?;
    let snapshot_object = snapshot.as_object_mut().ok_or(DbAdminError::Message(
        "A persisted Process launch snapshot must be an object",
    ))?;
    let Some(definition) = snapshot_object
        .get_mut("definition")
        .and_then(Value::as_object_mut)
    else {
        return Ok(None);
    };
    let mut changed = false;
    if let Some(graph) = definition.get_mut("graph") {
        changed |= rename_graph(graph)?;
    }
    if let Some(xml) = definition.get_mut("xml")
        && let Some(migrated) = xml.as_str().map(rename_bpmn).transpose()?.flatten()
    {
        *xml = Value::String(migrated);
        changed = true;
    }
    Ok(changed.then(|| snapshot.to_string()))
}

fn rename_bpmn(source: &str) -> Result<Option<String>, DbAdminError> {
    if !source.contains(LEGACY_KEY) {
        return Ok(None);
    }
    let document = roxmltree::Document::parse(source)
        .map_err(|_| DbAdminError::Message("Invalid persisted BPMN XML or unsupported DOCTYPE"))?;
    // The parser rejects DTD entities by default but admits an empty declaration.
    // In a valid XML document, a DOCTYPE token can only occur in the prolog.
    if has_doctype(&source[..document.root_element().range().start]) {
        return Err(DbAdminError::Message(
            "DOCTYPE is forbidden in persisted BPMN",
        ));
    }
    let mut edits = Vec::new();
    for workflow in document.descendants().filter(|node| {
        node.is_element()
            && node.tag_name().name() == "workflow"
            && node.tag_name().namespace() == Some(WORKFLOW_NAMESPACE)
    }) {
        let content: String = workflow
            .descendants()
            .filter(roxmltree::Node::is_text)
            .filter_map(|node| node.text())
            .collect();
        if !content.contains(LEGACY_KEY) {
            continue;
        }
        let mut graph: Value = serde_json::from_str(&content)
            .map_err(|_| DbAdminError::Message("Invalid persisted Process workflow JSON"))?;
        if rename_graph(&mut graph)? {
            if workflow.children().any(|node| node.is_element()) {
                return Err(DbAdminError::Message(
                    "A persisted workflow JSON extension contains XML markup",
                ));
            }
            edits.push((
                inner_range(source, workflow.range())?,
                xml_text(&graph.to_string()),
            ));
        }
    }
    if edits.is_empty() {
        return Ok(None);
    }
    let mut migrated = source.to_owned();
    for (range, value) in edits.into_iter().rev() {
        migrated.replace_range(range, &value);
    }
    Ok(Some(migrated))
}

fn has_doctype(mut prolog: &str) -> bool {
    prolog = prolog.trim_start_matches('\u{feff}').trim_start();
    while !prolog.is_empty() {
        if prolog.starts_with("<!DOCTYPE") {
            return true;
        }
        let delimiter = if prolog.starts_with("<!--") {
            "-->"
        } else if prolog.starts_with("<?") {
            "?>"
        } else {
            return false;
        };
        let Some((_, rest)) = prolog.split_once(delimiter) else {
            return false;
        };
        prolog = rest.trim_start();
    }
    false
}

fn inner_range(source: &str, element: Range<usize>) -> Result<Range<usize>, DbAdminError> {
    let markup = &source[element.clone()];
    let invalid = || DbAdminError::Message("Invalid persisted workflow extension");
    let closing = markup.rfind("</").ok_or_else(invalid)?;
    let mut quote = None;
    for (offset, byte) in markup[..closing].bytes().enumerate() {
        match (quote, byte) {
            (None, b'\'' | b'"') => quote = Some(byte),
            (Some(current), next) if current == next => quote = None,
            (None, b'>') => return Ok(element.start + offset + 1..element.start + closing),
            _ => {}
        }
    }
    Err(invalid())
}

fn xml_text(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            _ => escaped.push(character),
        }
    }
    escaped
}
