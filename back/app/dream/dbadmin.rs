//! Rebuild derived Dream state from the existing PostgreSQL journal.

use std::collections::BTreeMap;

use galaris_database::{Connection, Postgres, Row, Settings, Transaction, query};
use galaris_dbadmin::native_data::{Catalogue, ReconcileContext, ReconcileEvent};
use serde_json::Value;

const ASSIGNMENTS: &str = "app.dream.topic_assignments";
const APPROVAL_RECIPIENTS: &str = "app.dream.topic_approval_recipients";
const RETIRE_SKILLS: &str = "app.dream.retire_skill_learning_receipts";

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_reconciler("app.dream", ASSIGNMENTS, &[], true, reconcile_assignments)?;
    catalogue.register_reconciler("app.dream", APPROVAL_RECIPIENTS, &[], true, restore_approval_recipients)?;
    catalogue.register_reconciler("app.dream", RETIRE_SKILLS, &[], true, retire_skill_learning_receipts)
}

async fn reconcile_assignments(context: ReconcileContext<'_>) -> Result<(), String> {
    let ReconcileContext { database, report, .. } = context;
    transaction(database, "Dream Topic assignment reconciliation", async |tx| {
        restore_assignments(tx, database, report).await
    }).await
}

async fn transaction(
    database: &Settings,
    operation: &str,
    apply: impl AsyncFnOnce(&mut Transaction<'_, Postgres>) -> Result<(), String>,
) -> Result<(), String> {
    let diagnostic = |stage, error| format!("{stage} {operation}: {}", database.diagnostic(&error));
    let mut connection = database.connect_for_write("galaris-dbadmin").await?;
    let mut tx = connection
        .begin()
        .await
        .map_err(|error| diagnostic("begin", error))?;
    match apply(&mut tx).await {
        Ok(()) => tx.commit().await.map_err(|error| diagnostic("commit", error)),
        Err(primary) => match tx.rollback().await {
            Ok(()) => Err(primary),
            Err(error) => Err(format!("{primary}\n{}", diagnostic("rollback", error))),
        },
    }
}

// Only the exact recorded inbound source permits a pending approval recipient
// to change from the internal UUID to the provider's original user identifier.
// In particular, a missing expiry did not qualify in the historical repair.
const APPROVAL_RECIPIENT_UPDATE: &str = "
    UPDATE public.messenger_interactions AS choice SET user_id = recipient.external_id
    FROM public.messenger_messages AS source
    JOIN public.connections AS connection ON connection.id = source.connection_id
    JOIN public.messenger_users AS recipient ON recipient.id = source.messenger_user_id
    WHERE choice.kind = 'topic_creation_approval'
      AND choice.status = 'PENDING'
      AND choice.expires_at > pg_catalog.now()
      AND choice.metadata ->> 'subject_kind' = 'message'
      AND choice.metadata ->> 'subject_id' = source.id::text
      AND source.direction = 'inbound'
      AND source.deleted_at IS NULL
      AND choice.connection_id = source.connection_id
      AND connection.agent_id = choice.agent_id
      AND choice.service_id = source.service_id
      AND choice.room_id = source.messenger_room_id::text
      AND recipient.service_id = source.service_id
      AND recipient.external_id = source.user_id
      AND recipient.deleted_at IS NULL
      AND choice.user_id = recipient.id::text
      AND choice.user_id <> recipient.external_id";

async fn restore_approval_recipients(context: ReconcileContext<'_>) -> Result<(), String> {
    run_update(context.database, "Dream Topic approval recipient reconciliation", APPROVAL_RECIPIENT_UPDATE).await
}

const RETIRE_SKILL_UPDATE: &str = "
    UPDATE public.dream_receipts
    SET status = 'error', lease_token = NULL, lease_owner = NULL, lease_expires_at = NULL,
        last_error = 'Replaced by the weekly retrospective.', updated_at = pg_catalog.now()
    WHERE mechanism_key = 'skill.learn_task_outcome' AND status IN ('running', 'retry')";

async fn retire_skill_learning_receipts(context: ReconcileContext<'_>) -> Result<(), String> {
    run_update(context.database, "Dream skill learning receipt retirement", RETIRE_SKILL_UPDATE).await
}

async fn run_update(database: &Settings, operation: &str, sql: &str) -> Result<(), String> {
    transaction(database, operation, async |tx| {
        query(sql)
            .execute(&mut **tx)
            .await
            .map_err(|error| format!("apply {operation}: {}", database.diagnostic(&error)))?;
        Ok(())
    }).await
}

// The old reconciler sorted active Topics by canonical UUID. When alternate
// spellings of a historical subject ID coexist, the first valid active Topic
// wins. Ordering one cursor preserves this even across fetch pages.
const CANDIDATES: &str = "
    DECLARE dream_topic_repairs NO SCROLL CURSOR FOR
    WITH eligible AS (
        SELECT id, subject_kind, subject_id, prepared_payload -> 'decision' AS decision,
               prepared_payload #>> '{decision,topic_id}' AS raw_topic_id
        FROM public.dream_receipts
        WHERE mechanism_key IN ('topic.classify_message', 'topic.classify_task')
          AND subject_kind IN ('message', 'task') AND status = 'success'
          AND (prepared_payload #>> '{decision,action}' = 'reuse'
               OR (prepared_payload #>> '{decision,action}' = 'create'
                   AND prepared_payload ->> 'creation_mode' = 'auto'))
    ), normalized AS (
        SELECT id, subject_kind, subject_id, decision,
               CASE WHEN left(raw_topic_id, 9) = 'urn:uuid:' THEN substr(raw_topic_id, 10)
                    ELSE raw_topic_id END AS topic_ref
        FROM eligible
    )
    SELECT r.subject_kind, r.subject_id, r.decision::text AS decision, t.id::text AS topic_id
    FROM normalized AS r JOIN public.topics AS t ON
        t.id = CASE WHEN pg_catalog.pg_input_is_valid(r.topic_ref, 'uuid') THEN r.topic_ref::uuid END
    WHERE t.deleted_at IS NULL
    ORDER BY t.id, r.id";

async fn restore_assignments(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    report: &mut dyn FnMut(ReconcileEvent) -> Result<(), String>,
) -> Result<(), String> {
    let diagnostic = |stage, error| format!("{stage}: {}", database.diagnostic(&error));
    query(CANDIDATES)
        .execute(&mut **tx)
        .await
        .map_err(|error| diagnostic("open Dream Topic receipt cursor", error))?;
    loop {
        let rows = query("FETCH FORWARD 500 FROM dream_topic_repairs")
            .fetch_all(&mut **tx)
            .await
            .map_err(|error| diagnostic("read Dream Topic receipt page", error))?;
        if rows.is_empty() {
            return Ok(());
        }
        let mut messages = BTreeMap::new();
        let mut tasks = BTreeMap::new();
        for row in rows {
            let row_error = |error| diagnostic("decode Dream Topic receipt", error);
            let decision: String = row.try_get("decision").map_err(row_error)?;
            if !serde_json::from_str(&decision).is_ok_and(|value| valid_decision(&value)) {
                continue;
            }
            let subject: &str = row.try_get("subject_id").map_err(row_error)?;
            let Some(subject_id) = subject_uuid(subject) else {
                continue;
            };
            let candidates = match row.try_get::<&str, _>("subject_kind").map_err(row_error)? {
                "message" => &mut messages,
                "task" => &mut tasks,
                _ => continue,
            };
            let topic: String = row.try_get("topic_id").map_err(row_error)?;
            candidates.entry(subject_id).or_insert(topic);
        }
        write_repairs(tx, database, "messenger_messages", messages).await?;
        write_repairs(tx, database, "tasks", tasks).await?;
        // This is a liveness signal, not a commit. The whole contribution
        // rolls back if any receipt page or its writes fail.
        report(ReconcileEvent::Progress)?;
    }
}

async fn write_repairs(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    table: &'static str,
    candidates: BTreeMap<String, String>,
) -> Result<(), String> {
    if candidates.is_empty() {
        return Ok(());
    }
    let (subjects, topics): (Vec<_>, Vec<_>) = candidates.into_iter().unzip();
    // Both table names are domain constants above. Recheck the target and
    // its chosen Topic at write time. Do not refresh audit time on a replay.
    let sql = format!(
        "UPDATE public.{table} AS subject
         SET topic_id = source.id, updated_at = pg_catalog.now()
         FROM unnest($1::text[], $2::text[]) AS repairs(subject_id, topic_id)
         JOIN public.topics AS source ON source.id = repairs.topic_id::uuid
         WHERE subject.id = repairs.subject_id::uuid AND subject.topic_id IS NULL
           AND subject.deleted_at IS NULL AND source.deleted_at IS NULL"
    );
    query(&sql)
        .bind(subjects)
        .bind(topics)
        .execute(&mut **tx)
        .await
        .map_err(|error| format!("restore Dream Topic assignments for {table}: {}", database.diagnostic(&error)))?;
    Ok(())
}

fn valid_decision(value: &Value) -> bool {
    // Historical TopicClassification used extra="forbid", validated the
    // entire decision, and stripped strings only after checking raw lengths.
    let Some(decision) = value.as_object() else {
        return false;
    };
    for (field, value) in decision {
        let valid = match field.as_str() {
            "action" => matches!(value.as_str(), Some("reuse" | "create")),
            "topic_id" => value.as_str().is_some_and(decision_uuid),
            "title" | "reason" => value.as_str().is_some_and(|text| text.chars().count() <= 500),
            "description" => value.as_str().is_some_and(|text| text.chars().count() <= 4_000),
            "keywords" => value.as_array().is_some_and(|items| items.len() <= 20 && items.iter().all(Value::is_string)),
            "confidence" => valid_confidence(value),
            _ => false,
        };
        if !valid {
            return false;
        }
    }
    decision.contains_key("topic_id")
        && match decision.get("action").and_then(Value::as_str) {
            Some("reuse") => true,
            Some("create") => decision.get("title").and_then(Value::as_str)
                .is_some_and(|text| !text.trim_matches(python_whitespace).is_empty()),
            _ => false,
        }
}

fn python_whitespace(character: char) -> bool {
    character.is_whitespace() || matches!(character, '\u{1c}'..='\u{1f}')
}

fn decision_uuid(raw: &str) -> bool {
    if raw.len() == 32 {
        return raw.bytes().all(|byte| byte.is_ascii_hexdigit());
    }
    let value = raw.strip_prefix("urn:uuid:")
        .or_else(|| raw.strip_prefix('{').and_then(|inner| inner.strip_suffix('}')))
        .unwrap_or(raw);
    value.len() == 36 && value.bytes().enumerate().all(|(index, byte)| {
        if matches!(index, 8 | 13 | 18 | 23) { byte == b'-' } else { byte.is_ascii_hexdigit() }
    })
}

fn valid_confidence(value: &Value) -> bool {
    let number = match value {
        Value::Null | Value::Bool(_) => return true,
        Value::Number(number) => number.as_f64(),
        Value::String(value) => {
            let value = value.trim();
            if value.starts_with('_') || value.ends_with('_') || value.contains("__") {
                return false;
            }
            value.replace('_', "").parse().ok()
        }
        _ => None,
    };
    number.is_some_and(|confidence| (0.0..=1.0).contains(&confidence))
}

// Python 3.14's UUID(str) stripped known wrappers and delegated to int(hex,
// 16), including Unicode Decimal digits and single separators. The persisted
// subject column was never a UUID type, so retain accepted legacy spellings.
fn subject_uuid(raw: &str) -> Option<String> {
    let without_prefixes = raw.replace("urn:", "").replace("uuid:", "");
    let unwrapped = without_prefixes.trim_matches(['{', '}']).replace('-', "");
    if unwrapped.chars().count() != 32 {
        return None;
    }
    let ascii: String = unwrapped.chars()
        .map(|character| decimal_digit(character).unwrap_or(character))
        .collect();
    let ascii = ascii.trim();
    let ascii = ascii.strip_prefix('+').unwrap_or(ascii);
    if ascii.starts_with('+') {
        return None;
    }
    let radix = ascii.strip_prefix("0x").or_else(|| ascii.strip_prefix("0X"));
    let hex = radix.map(|rest| rest.strip_prefix('_').unwrap_or(rest)).unwrap_or(ascii);
    if hex.starts_with('_') || hex.ends_with('_') || hex.contains("__") {
        return None;
    }
    let value = u128::from_str_radix(&hex.replace('_', ""), 16).ok()?;
    let normalized = format!("{value:032x}");
    Some(format!(
        "{}-{}-{}-{}-{}", &normalized[..8], &normalized[8..12], &normalized[12..16],
        &normalized[16..20], &normalized[20..],
    ))
}

// Each run of Unicode 16.0 decimal digits starts at the corresponding zero.
const DECIMAL_ZEROES: &[u32] = &[
    0x30, 0x660, 0x6f0, 0x7c0, 0x966, 0x9e6, 0xa66, 0xae6, 0xb66, 0xbe6, 0xc66, 0xce6,
    0xd66, 0xde6, 0xe50, 0xed0, 0xf20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0,
    0x1a80, 0x1a90, 0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0,
    0xa9f0, 0xaa50, 0xabf0, 0xff10, 0x104a0, 0x10d30, 0x10d40, 0x11066, 0x110f0, 0x11136,
    0x111d0, 0x112f0, 0x11450, 0x114d0, 0x11650, 0x116c0, 0x116d0, 0x116da, 0x11730, 0x118e0,
    0x11950, 0x11bf0, 0x11c50, 0x11d50, 0x11da0, 0x11f50, 0x16130, 0x16a60, 0x16ac0, 0x16b50,
    0x16d70, 0x1ccf0, 0x1d7ce, 0x1d7d8, 0x1d7e2, 0x1d7ec, 0x1d7f6, 0x1e140, 0x1e2f0,
    0x1e4f0, 0x1e5f1, 0x1e950, 0x1fbf0,
];

fn decimal_digit(character: char) -> Option<char> {
    let value = u32::from(character);
    let index = DECIMAL_ZEROES.partition_point(|zero| *zero <= value).checked_sub(1)?;
    char::from_digit(value - DECIMAL_ZEROES[index], 10)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn legacy_subject_uuids_keep_their_python_identity() {
        assert_eq!(
            subject_uuid("urn:uuid:{ABCD1234-0000-0000-0000-000000000000}").as_deref(),
            Some("abcd1234-0000-0000-0000-000000000000")
        );
        assert_eq!(
            subject_uuid("a１cd1234000000000000000000000000").as_deref(),
            Some("a1cd1234-0000-0000-0000-000000000000")
        );
        assert_eq!(
            subject_uuid("a_cd1234000000000000000000000000").as_deref(),
            Some("0acd1234-0000-0000-0000-000000000000")
        );
        assert!(subject_uuid("not-a-uuid").is_none());
    }

    #[test]
    fn reject_invalid_decisions_even_when_their_topic_exists() {
        let topic = "abcd1234-0000-0000-0000-000000000000";
        assert!(valid_decision(&json!({"action": "reuse", "topic_id": topic})));
        assert!(valid_decision(&json!({
            "action": "create", "title": "Title", "topic_id": format!("urn:uuid:{topic}"),
            "confidence": "0.5",
        })));
        assert!(!valid_decision(&json!({"action": "create", "title": "  ", "topic_id": topic})));
        assert!(!valid_decision(&json!({"action": "reuse", "topic_id": topic, "keywords": [false]})));
        assert!(!valid_decision(&json!({"action": "reuse", "topic_id": topic, "confidence": 2})));
        assert!(!valid_decision(&json!({"action": "reuse", "topic_id": topic, "unknown": true})));
    }
}
