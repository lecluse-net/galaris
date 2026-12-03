//! Retire the obsolete briefing protocol without rewriting adjacent work.

use galaris_database::{Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};
use serde_json::Value;

const KEY: &str = "app.agent.retire_execution_preparation";
const RETIRED_KEYS: &[&str] = &[
    "briefing", "briefing_result", "briefing_text", "briefing_used",
    "use_briefing", "briefing_efforts", "require_briefing",
];
const OLD_INFERENCE: &str =
    "request::text LIKE '%galaris.briefing/%'
     OR request::text LIKE '%galaris.dispatcher.active/v3%'
     OR request->'context'->>'purpose' = 'agent.briefing'
     OR request->>'purpose' = 'agent.briefing'";
const PAGE_SIZE: i64 = 64;

struct Retirement;

impl NativeAction for Retirement {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: KEY,
            phase: "before_expand",
            checksum: "v1-purge-archives-and-normalize-routing",
            required: true,
            compatible_checksums: &[],
            requires_schema: &[],
            when_any: &[Trigger::ColumnRemoved("tasks.briefing_result")],
        }
    }

    async fn satisfied(&self, tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
        let statement = format!(
            "SELECT EXISTS(SELECT 1 FROM public.tasks WHERE forced_route = 'BRIEFING')
               OR EXISTS(SELECT 1 FROM public.task_attempts WHERE phase = 'BRIEFING')
               OR EXISTS(SELECT 1 FROM public.lab_evaluation_datasets WHERE mechanism = 'briefing')
               OR EXISTS(SELECT 1 FROM public.llm_calls WHERE purpose = 'agent.briefing'
                         OR system_prompt ILIKE '%you prepare a concise execution briefing%')
               OR EXISTS(SELECT 1 FROM public.llm_inferences WHERE {OLD_INFERENCE})
               OR EXISTS(SELECT 1 FROM public.llm_calls WHERE prompt LIKE '%<execution_briefing>%')",
        );
        let remains: bool = query_scalar(&statement).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify obsolete execution evidence", &error))?;
        if remains {
            return Ok(false);
        }
        snapshot_scan(tx, database, false).await
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        let materialize = format!(
            "CREATE TEMP TABLE retired_execution_inferences ON COMMIT DROP AS
             SELECT id FROM public.llm_inferences WHERE {OLD_INFERENCE}",
        );
        // Keep the original transition scope and dependency order. Only
        // retired request/contract identities lose their replay evidence.
        for (stage, statement) in [
            ("normalize retired Task routes", "UPDATE public.tasks SET forced_route = 'EXEC' WHERE forced_route = 'BRIEFING'"),
            ("normalize retired Task attempt phases", "UPDATE public.task_attempts SET phase = 'DISPATCH' WHERE phase = 'BRIEFING'"),
            ("remove retired Lab evaluations", "DELETE FROM public.lab_evaluation_datasets WHERE mechanism = 'briefing'"),
            ("select retired inference identities", materialize.as_str()),
            ("remove retired inference calls",
                "DELETE FROM public.llm_calls WHERE purpose = 'agent.briefing'
                 OR system_prompt ILIKE '%you prepare a concise execution briefing%'
                 OR inference_attempt_id IN (SELECT id FROM public.llm_inference_attempts
                    WHERE inference_id IN (SELECT id FROM pg_temp.retired_execution_inferences))"),
            ("remove retired inference call events",
                "DELETE FROM public.llm_call_events WHERE inference_id IN (SELECT id FROM pg_temp.retired_execution_inferences)"),
            ("remove commands owned by retired inferences",
                "DELETE FROM public.llm_inference_commands WHERE inference_id IN (SELECT id FROM pg_temp.retired_execution_inferences)"),
            ("clear command references to retired replays",
                "UPDATE public.llm_inference_commands SET replay_id = NULL WHERE replay_id IN (SELECT id FROM pg_temp.retired_execution_inferences)"),
            ("remove retired inference attempts",
                "DELETE FROM public.llm_inference_attempts WHERE inference_id IN (SELECT id FROM pg_temp.retired_execution_inferences)"),
            ("clear inference references to retired replays",
                "UPDATE public.llm_inferences SET replay_of_id = NULL WHERE replay_of_id IN (SELECT id FROM pg_temp.retired_execution_inferences)"),
            ("remove retired inferences",
                "DELETE FROM public.llm_inferences WHERE id IN (SELECT id FROM pg_temp.retired_execution_inferences)"),
            ("release retired inference selection", "DROP TABLE pg_temp.retired_execution_inferences"),
            ("remove injected briefing blocks from retained call prompts",
                r"UPDATE public.llm_calls SET prompt = regexp_replace(
                    prompt, '<execution_briefing>.*?</execution_briefing>\s*', '', 'gs')
                  WHERE prompt LIKE '%<execution_briefing>%'"),
        ] {
            query(statement).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, stage, &error))?;
        }
        snapshot_scan(tx, database, true).await?;
        Ok(())
    }
}

fn clean(value: &mut Value) -> bool {
    match value {
        Value::Object(object) => {
            let count = object.len();
            object.retain(|key, _| !RETIRED_KEYS.contains(&key.as_str()));
            let mut changed = object.len() != count;
            for item in object.values_mut() {
                changed |= clean(item);
            }
            changed
        }
        Value::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= clean(item);
            }
            changed
        }
        Value::String(text) if text == "BRIEFING" => {
            *text = "EXEC".into();
            true
        }
        Value::String(text) => {
            if let Some(cleaned) = strip_blocks(text) {
                *text = cleaned;
                true
            } else {
                false
            }
        }
        _ => false,
    }
}

fn strip_blocks(mut remainder: &str) -> Option<String> {
    const OPEN: &str = "<execution_briefing>";
    const CLOSE: &str = "</execution_briefing>";
    let mut output = None::<String>;
    while let Some((before, body)) = remainder.split_once(OPEN) {
        let Some((_, after)) = body.split_once(CLOSE) else { break };
        output.get_or_insert_with(|| String::with_capacity(remainder.len())).push_str(before);
        // Python's Unicode whitespace includes these four C0 separators.
        remainder = after.trim_start_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c));
    }
    output.map(|mut text| {
        text.push_str(remainder);
        text
    })
}

struct Snapshot {
    table: String,
    column: String,
    id_type: Option<String>,
}

fn identifier(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

fn identity_type(typ: Option<&str>) -> Option<&'static str> {
    Some(match typ? {
        "uuid" => "pg_catalog.uuid",
        "int2" => "pg_catalog.int2",
        "int4" => "pg_catalog.int4",
        "int8" => "pg_catalog.int8",
        "text" => "pg_catalog.text",
        "varchar" => "pg_catalog.varchar",
        _ => return None,
    })
}

async fn snapshot_columns(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<Vec<Snapshot>, String> {
    let rows = query(
        "SELECT snapshot.table_name::text AS relation, snapshot.column_name::text AS field, identity.udt_name::text AS id_type
         FROM information_schema.columns snapshot
         LEFT JOIN information_schema.columns identity
           ON (identity.table_catalog, identity.table_schema, identity.table_name) =
              (snapshot.table_catalog, snapshot.table_schema, snapshot.table_name) AND identity.column_name = 'id'
         WHERE snapshot.table_schema = 'public' AND snapshot.data_type = 'jsonb'
           AND snapshot.column_name <> 'briefing_result'
           AND (snapshot.table_name IN ('tasks', 'task_attempts', 'harnesses', 'agent_harnesses', 'harness_execution_configurations')
                OR left(snapshot.table_name, 4) IN ('lab_', 'llm_'))
         ORDER BY snapshot.table_name, snapshot.column_name",
    ).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "inspect execution-owned snapshots", &error))?;
    rows.iter().map(|row| Ok(Snapshot {
        table: row.try_get("relation")?,
        column: row.try_get("field")?,
        id_type: row.try_get("id_type")?,
    })).collect::<Result<_, _>>()
        .map_err(|error| sql_diagnostic(database, "decode execution-owned snapshot names", &error))
}

async fn snapshot_scan(tx: &mut Transaction<'_, Postgres>, database: &Settings, write: bool) -> Result<bool, String> {
    for snapshot in snapshot_columns(tx, database).await? {
        let table = identifier(&snapshot.table);
        let column = identifier(&snapshot.column);
        if write {
            let typ = identity_type(snapshot.id_type.as_deref())
                .ok_or("unsupported identity type in historical execution snapshot")?;
            rewrite_snapshots(tx, database, &table, &column, typ).await?;
        } else if !verify_snapshots(tx, database, &table, &column).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

async fn rewrite_snapshots(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, table: &str, column: &str, identity: &str,
) -> Result<(), String> {
    let first = format!(
        "SELECT id::text AS identity, {column} AS snapshot FROM public.{table}
         WHERE {column}::text ILIKE '%briefing%' ORDER BY id LIMIT $1 FOR UPDATE",
    );
    let next = format!(
        "SELECT id::text AS identity, {column} AS snapshot FROM public.{table}
         WHERE id > $2::text::{identity} AND {column}::text ILIKE '%briefing%' ORDER BY id LIMIT $1 FOR UPDATE",
    );
    let update = format!("UPDATE public.{table} SET {column} = $1 WHERE id = $2::text::{identity}");
    let mut after = None::<String>;
    loop {
        let rows = if let Some(last) = &after {
            query(&next).bind(PAGE_SIZE).bind(last).persistent(false).fetch_all(&mut **tx).await
        } else {
            query(&first).bind(PAGE_SIZE).persistent(false).fetch_all(&mut **tx).await
        }.map_err(|error| sql_diagnostic(database, "read a page of legacy execution snapshots", &error))?;
        if rows.is_empty() {
            return Ok(());
        }
        for row in rows {
            let decode = |error| sql_diagnostic(database, "decode legacy execution snapshot", &error);
            let id: String = row.try_get("identity").map_err(decode)?;
            let mut value: Value = row.try_get("snapshot").map_err(decode)?;
            if clean(&mut value) {
                query(&update).bind(value).bind(&id).persistent(false).execute(&mut **tx).await
                    .map_err(|error| sql_diagnostic(database, "normalize historical execution snapshot", &error))?;
            }
            after = Some(id);
        }
    }
}

async fn verify_snapshots(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, table: &str, column: &str,
) -> Result<bool, String> {
    const CURSOR: &str = "retired_execution_snapshot_check";
    let declare = format!(
        "DECLARE {CURSOR} NO SCROLL CURSOR FOR SELECT {column} FROM public.{table}
         WHERE {column}::text ILIKE '%briefing%'",
    );
    query(&declare).persistent(false).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "start bounded execution snapshot verification", &error))?;
    let fetch = format!("FETCH FORWARD {PAGE_SIZE} FROM {CURSOR}");
    let clean_all = 'scan: loop {
        let values = query_scalar::<_, Value>(&fetch).persistent(false).fetch_all(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify a page of execution snapshots", &error))?;
        if values.is_empty() {
            break true;
        }
        for mut value in values {
            if clean(&mut value) {
                break 'scan false;
            }
        }
    };
    query(&format!("CLOSE {CURSOR}")).persistent(false).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "release execution snapshot verifier", &error))?;
    Ok(clean_all)
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.agent.execution_retirement", Retirement)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn removes_only_retired_machine_keys_values_and_complete_blocks() {
        let mut value = json!({
            "briefing_result": {"synthetic": true},
            "route": "BRIEFING",
            "untouched": ["ordinary briefing text", {"require_briefing": true, "existing": 1}],
            "history": "before<execution_briefing>one\ntwo</execution_briefing> \n\t;after",
            "unterminated": "<execution_briefing>not a complete block",
            "literal": "<EXECUTION_BRIEFING>not an injected block</EXECUTION_BRIEFING>",
        });
        assert!(clean(&mut value));
        assert_eq!(value, json!({
            "route": "EXEC", "untouched": ["ordinary briefing text", {"existing": 1}],
            "history": "before;after",
            "unterminated": "<execution_briefing>not a complete block",
            "literal": "<EXECUTION_BRIEFING>not an injected block</EXECUTION_BRIEFING>",
        }));
        assert!(!clean(&mut value));
    }

    #[test]
    fn uses_non_greedy_blocks_and_legacy_unicode_whitespace() {
        assert_eq!(
            strip_blocks("keep<execution_briefing>old<execution_briefing>nested</execution_briefing>\u{1f}\u{a0}middle\n<execution_briefing>second</execution_briefing>  tail"),
            Some("keepmiddle\ntail".into()),
        );
        assert_eq!(strip_blocks("ordinary briefing text"), None);
    }
}
