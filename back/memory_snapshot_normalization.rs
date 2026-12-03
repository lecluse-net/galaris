//! Remove retired Memory classifiers from machine snapshots, leaving authored data opaque.

use std::collections::BTreeMap;

use galaris_database::{Postgres, Row, Settings, Transaction, query};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};
use serde_json::value::{RawValue, to_raw_value};

const KEY: &str = "app.memory.normalize_snapshots";
const FIELDS: &[&str] = &["memory_type", "memory_types", "memoryType", "memoryTypes", "by_memory_type"];
const LABELS: &[&str] = &["core", "working", "episodic", "semantic", "procedural", "social"];
const PATTERN: &str = "memory_type|memoryType|by_memory_type|type";
const PAGE_SIZE: i64 = 128;
const MAX_DEPTH: usize = 128;
type Object = BTreeMap<String, Box<RawValue>>;

#[derive(Clone, Copy)]
enum Scope {
    Metadata,
    Schema,
    Required,
    Envelope { record: bool, serialized_results: bool },
}

fn envelope(record: bool, serialized_results: bool) -> Scope {
    Scope::Envelope { record, serialized_results }
}

fn parse<T: serde::de::DeserializeOwned>(value: &str) -> Result<T, &'static str> {
    serde_json::from_str(value).map_err(|_| "invalid Memory snapshot JSON")
}

fn raw(value: &impl serde::Serialize) -> Result<Box<RawValue>, &'static str> {
    to_raw_value(value).map_err(|_| "cannot encode normalized Memory snapshot")
}

fn string_in(value: &RawValue, candidates: &[&str]) -> Result<bool, &'static str> {
    Ok(value.get().starts_with('"') && candidates.contains(&parse::<String>(value.get())?.as_str()))
}

fn clean(value: &RawValue, scope: Scope, depth: usize) -> Result<Option<Box<RawValue>>, &'static str> {
    if depth >= MAX_DEPTH {
        return Err("Memory snapshot exceeds the supported nesting depth");
    }
    let walk = |item: &RawValue, child_scope| clean(item, child_scope, depth + 1);
    match value.get().as_bytes().first() {
        Some(b'{') => {
            let mut object: Object = parse(value.get())?;
            let mut changed = false;
            match scope {
                Scope::Metadata => {
                    let size = object.len();
                    object.retain(|key, _| !FIELDS.contains(&key.as_str()));
                    changed = size != object.len();
                }
                Scope::Schema | Scope::Required | Scope::Envelope { .. } => {
                    let schema = matches!(scope, Scope::Schema | Scope::Required);
                    let record = matches!(scope, Scope::Envelope { record: true, .. });
                    let serialized = matches!(scope, Scope::Envelope { serialized_results: true, .. });
                    let hit = record && ["memory_id", "memory_item_id", "excerpt"]
                        .iter().any(|key| object.contains_key(*key));
                    let mut edited = Object::new();
                    for (key, mut item) in object {
                        if ((record || schema) && FIELDS.contains(&key.as_str()))
                            || (hit && key == "type" && string_in(&item, LABELS)?)
                        {
                            changed = true;
                            continue;
                        }
                        let normalized = if schema {
                            match key.as_str() {
                                "default" | "const" | "enum" | "examples" => None,
                                "required" if item.get().starts_with('[') => walk(&item, Scope::Required)?,
                                _ => walk(&item, Scope::Schema)?,
                            }
                        } else {
                            match key.as_str() {
                                "schema" => walk(&item, Scope::Schema)?,
                                "operations" | "memories" | "existing_memories" => walk(&item, envelope(true, serialized))?,
                                "decision" | "context" | "input_data" | "expected_output" | "configuration" | "parameters" => {
                                    walk(&item, envelope(false, serialized))?
                                }
                                "result" if serialized && item.get().starts_with('"') => serialized_result(&item, depth + 1)?,
                                _ => None,
                            }
                        };
                        if let Some(replacement) = normalized {
                            item = replacement;
                            changed = true;
                        }
                        edited.insert(key, item);
                    }
                    object = edited;
                }
            }
            changed.then(|| raw(&object)).transpose()
        }
        Some(b'[') => {
            let elements: Vec<Box<RawValue>> = parse(value.get())?;
            let mut changed = false;
            let mut edited = Vec::with_capacity(elements.len());
            for mut item in elements {
                let child_scope = match scope {
                    Scope::Required => {
                        if string_in(&item, FIELDS)? {
                            changed = true;
                            continue;
                        }
                        Scope::Schema
                    }
                    Scope::Metadata => envelope(false, false),
                    scope => scope,
                };
                if let Some(replacement) = walk(&item, child_scope)? {
                    item = replacement;
                    changed = true;
                }
                edited.push(item);
            }
            changed.then(|| raw(&edited)).transpose()
        }
        _ => Ok(None),
    }
}

fn serialized_result(value: &RawValue, depth: usize) -> Result<Option<Box<RawValue>>, &'static str> {
    let decoded: String = parse(value.get())?;
    // Unknown or malformed result strings are authored data, not machine snapshots.
    let Ok(object) = serde_json::from_str::<Object>(&decoded) else { return Ok(None) };
    if !object.contains_key("memories") && !object.contains_key("operations") {
        return Ok(None);
    }
    let payload: Box<RawValue> = parse(&decoded)?;
    clean(&payload, envelope(false, false), depth)?
        .map(|replacement| raw(&replacement.get())).transpose()
}

struct Normalization;

impl NativeAction for Normalization {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: KEY,
            phase: "before_expand",
            checksum: "content-and-provenance-v1",
            required: true,
            compatible_checksums: &[],
            requires_schema: &[],
            when_any: &[Trigger::ColumnRemoved("memory_items.memory_type")],
        }
    }

    async fn satisfied(&self, tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
        scan(tx, database, false).await
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        scan(tx, database, true).await.map(|_| ())
    }
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn cast(name: Option<&str>) -> Result<&'static str, String> {
    Ok(match name {
        Some("uuid") => "pg_catalog.uuid",
        Some("int2") => "pg_catalog.int2",
        Some("int4") => "pg_catalog.int4",
        Some("int8") => "pg_catalog.int8",
        Some("text") => "pg_catalog.text",
        Some("varchar") => "pg_catalog.varchar",
        _ => return Err("unsupported identity type in historical Memory snapshots".into()),
    })
}

const SNAPSHOTS: &str = "SELECT s.table_name::text, s.column_name::text, i.udt_name::text AS identity_type
    FROM information_schema.columns s LEFT JOIN information_schema.columns i
        ON i.table_schema = s.table_schema AND i.table_name = s.table_name AND i.column_name = 'id'
    WHERE s.table_schema = 'public' AND s.data_type = 'jsonb'
        AND ((left(s.table_name, 7) = 'memory_' AND s.column_name = 'metadata')
            OR (s.table_name = 'memory_automation_jobs' AND s.column_name = 'payload')
            OR (s.table_name = 'dream_receipts' AND s.column_name = 'prepared_payload')
            OR (s.table_name = 'lab_evaluation_datasets' AND s.column_name IN ('parameters', 'configuration'))
            OR (s.table_name = 'lab_evaluation_cases' AND s.column_name IN ('input_data', 'expected_output'))
            OR (s.table_name = 'lab_evaluation_runs' AND s.column_name IN ('configuration_snapshot', 'case_snapshots')))
    ORDER BY s.table_name, s.column_name";

async fn scan(tx: &mut Transaction<'_, Postgres>, database: &Settings, write: bool) -> Result<bool, String> {
    let diagnose = |stage, error| sql_diagnostic(database, stage, &error);
    let columns = query(SNAPSHOTS).fetch_all(&mut **tx).await
        .map_err(|error| diagnose("discover historical Memory snapshots", error))?;
    for row in columns {
        let decode = |error| diagnose("read Memory snapshot column", error);
        let table: &str = row.try_get(0).map_err(decode)?;
        let column: &str = row.try_get(1).map_err(decode)?;
        let identity = cast(row.try_get(2).map_err(decode)?)?;
        let filter = match table {
            "dream_receipts" => "mechanism_key IN ('memory.extract_task', 'memory.extract_conversation_round', 'memory.reflect_task_outcome')",
            "lab_evaluation_datasets" => "mechanism = 'memory_extraction'",
            "lab_evaluation_cases" | "lab_evaluation_runs" => {
                "dataset_id IN (SELECT id FROM public.lab_evaluation_datasets WHERE mechanism = 'memory_extraction')"
            }
            _ => "true",
        };
        let scope = match column {
            "metadata" => Scope::Metadata,
            "payload" => envelope(true, false),
            "prepared_payload" => envelope(false, true),
            _ => envelope(false, false),
        };
        // Catalog-derived identifiers are quoted. All values, including the
        // exact PostgreSQL JSON text, are bound rather than interpolated.
        let (table_sql, column_sql) = (quote(table), quote(column));
        let select = format!(
            "SELECT id::text AS identity, {column_sql}::text AS snapshot FROM public.{table_sql}
             WHERE ({filter}) AND {column_sql}::text ~ $1
               AND ($2::text IS NULL OR id > $2::text::{identity})
             ORDER BY id LIMIT $3 {}", if write { "FOR UPDATE" } else { "" },
        );
        let update = format!(
            "UPDATE public.{table_sql} SET {column_sql} = $1::text::jsonb
             WHERE id = $2::text::{identity} AND ({filter})",
        );
        let mut after: Option<String> = None;
        loop {
            let rows = query(&select).bind(PATTERN).bind(after.as_deref()).bind(PAGE_SIZE)
                .persistent(false).fetch_all(&mut **tx).await
                .map_err(|error| diagnose("read a page of historical Memory snapshots", error))?;
            if rows.is_empty() {
                break;
            }
            for row in rows {
                let decode = |error| diagnose("decode historical Memory snapshot", error);
                let id: String = row.try_get("identity").map_err(decode)?;
                let input: &str = row.try_get("snapshot").map_err(decode)?;
                let edit = || clean(&parse::<Box<RawValue>>(input)?, scope, 0);
                if let Some(normalized) = edit().map_err(|cause| {
                    format!("normalize Memory snapshot {table_sql}.{column_sql}: {cause}")
                })? {
                    if !write {
                        return Ok(false);
                    }
                    query(&update).bind(normalized.get()).bind(id.as_str()).persistent(false).execute(&mut **tx).await
                        .map_err(|error| diagnose("write normalized Memory snapshot", error))?;
                }
                after = Some(id);
            }
        }
    }
    Ok(true)
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.memory.snapshots", Normalization)
}
