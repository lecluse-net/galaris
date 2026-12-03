//! Reconcile Data Document summary eligibility. Dream owns inference and publication.

use std::collections::HashMap;

use galaris_database::{Acquire, Postgres, Row, Transaction, query};
use galaris_dbadmin::{
    native_action::sql_diagnostic,
    native_data::{Catalogue, ReconcileContext, ReconcileEvent},
};
use serde_json::Value;
use sha2::{Digest, Sha256};

const KEY: &str = "app.dataset.current_summaries";
const MIN_CHARS: &str = "DREAM_RESOURCE_SUMMARY_MIN_CHARS";
const MIN_CHANGED: &str = "DREAM_RESOURCE_SUMMARY_MIN_CHANGED_CHARS";

pub(super) fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_reconciler(KEY, KEY, &[], true, reconcile)
}

pub(super) struct Policy {
    min_chars: usize,
    min_changed: usize,
}

pub(super) fn python_space(character: char) -> bool {
    character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
}

fn integer_parameter(value: &str) -> Option<usize> {
    let value = value.trim();
    let (negative, value) = match value.strip_prefix('-') {
        Some(value) => (true, value),
        None => (false, value.strip_prefix('+').unwrap_or(value)),
    };
    let digits = match value.split_once('.') {
        Some((digits, trailing)) if !trailing.is_empty() && trailing.bytes().all(|byte| byte == b'0') => digits,
        Some(_) => return None,
        None => value,
    };
    if !digits.split('_').all(|segment| !segment.is_empty() && segment.bytes().all(|byte| byte.is_ascii_digit())) {
        return None;
    }
    let parsed = digits.replace('_', "").parse().ok()?;
    (!negative || parsed == 0).then_some(parsed)
}

pub(super) async fn policy(tx: &mut Transaction<'_, Postgres>, context: &mut ReconcileContext<'_>) -> Result<Policy, String> {
    let database = context.database;
    let rows = query("SELECT name, value FROM public.params WHERE name IN ($1, $2) ORDER BY name FOR SHARE")
        .bind(MIN_CHARS).bind(MIN_CHANGED).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read current resource summary policy", &error))?;
    let mut policy = Policy { min_chars: 1000, min_changed: 100 };
    for row in rows {
        if let Some(raw) = row.get::<Option<&str>, _>("value") {
            let name: &str = row.get("name");
            let changed = name == MIN_CHANGED;
            if let Some(value) = integer_parameter(raw).filter(|&value| (usize::from(changed)..=2_000_000).contains(&value)) {
                if changed { policy.min_changed = value; } else { policy.min_chars = value; }
            } else {
                // The Python settings loader keeps its previous/default value
                // for a malformed stored parameter. A standalone invocation
                // has no previous runtime value, so retain the release default.
                (context.report)(ReconcileEvent::Notice {
                    object: name.to_owned(),
                    message: "Ignored an invalid persisted resource summary policy value".to_owned(),
                })?;
            }
        }
    }
    Ok(policy)
}

fn canonical_json(source: &str) -> Result<String, String> {
    const INVALID: &str = "The Data Document summary source is not valid JSON";
    fn write(value: &Value, out: &mut String) -> Result<(), String> {
        match value {
            Value::Null => out.push_str("null"),
            Value::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Value::String(value) => out.push_str(&serde_json::to_string(value).map_err(|_| INVALID)?),
            Value::Number(number) => {
                let raw = number.to_string();
                if raw.contains(['.', 'e', 'E']) {
                    // JSON's Python normalizer serializes binary64 with an
                    // explicit exponent sign and at least two exponent digits.
                    let value = raw.parse::<f64>().ok().filter(|value| value.is_finite()).ok_or(INVALID)?;
                    let display = format!("{value:?}");
                    if let Some((mantissa, exponent)) = display.split_once('e') {
                        let exponent: i32 = exponent.parse().map_err(|_| INVALID)?;
                        out.push_str(&format!("{mantissa}e{exponent:+03}"));
                    } else {
                        out.push_str(&display);
                    }
                } else {
                    // Keep the full exact integer, including Data values above u64.
                    out.push_str(if raw == "-0" { "0" } else { &raw });
                }
            }
            Value::Array(values) => {
                out.push('[');
                for (index, value) in values.iter().enumerate() {
                    if index != 0 { out.push(','); }
                    write(value, out)?;
                }
                out.push(']');
            }
            Value::Object(object) => {
                let mut fields: Vec<_> = object.iter().collect();
                fields.sort_unstable_by_key(|(name, _)| *name);
                out.push('{');
                for (index, (name, value)) in fields.into_iter().enumerate() {
                    if index != 0 { out.push(','); }
                    out.push_str(&serde_json::to_string(name).map_err(|_| INVALID)?);
                    out.push(':');
                    write(value, out)?;
                }
                out.push('}');
            }
        }
        Ok(())
    }
    let value = serde_json::from_str(source).map_err(|_| INVALID)?;
    let mut out = String::new();
    write(&value, &mut out)?;
    Ok(out)
}

pub(super) async fn new_summary_pending(tx: &mut Transaction<'_, Postgres>, content: &str) -> Result<bool, galaris_database::Error> {
    let raw = galaris_database::query_scalar::<_, Option<String>>("SELECT value FROM public.params WHERE name=$1 FOR SHARE")
        .bind(MIN_CHARS).fetch_optional(&mut **tx).await?.flatten();
    let min_chars = raw.as_deref().and_then(integer_parameter).filter(|value| (0..=2_000_000).contains(value)).unwrap_or(1000);
    let content = canonical_json(content).map_err(galaris_database::Error::Protocol)?;
    Ok(content.chars().count() > min_chars)
}

pub(super) async fn live_thresholds(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<Policy, galaris_database::Error> {
    let rows = query("SELECT name,value FROM public.params WHERE name IN ($1,$2) ORDER BY name FOR SHARE")
        .bind(MIN_CHARS).bind(MIN_CHANGED).fetch_all(&mut **tx).await?;
    let mut result = Policy { min_chars: 1000, min_changed: 100 };
    for row in rows {
        let changed = row.try_get::<&str, _>("name")? == MIN_CHANGED;
        if let Some(value) = row.try_get::<Option<&str>, _>("value")?.and_then(integer_parameter)
            .filter(|value| (usize::from(changed)..=2_000_000).contains(value))
        {
            if changed { result.min_changed = value; } else { result.min_chars = value; }
        }
    }
    Ok(result)
}

// Match the existing difflib SequenceMatcher for strings: no user junk,
// autojunk on the new middle only, earliest old/start tie-breaking and
// extension through popular characters after locating an indexed match.
fn matching_characters(old: &[char], new: &[char]) -> usize {
    let mut positions = HashMap::<char, Vec<usize>>::new();
    for (index, &character) in new.iter().enumerate() {
        positions.entry(character).or_default().push(index);
    }
    if new.len() >= 200 {
        positions.retain(|_, indices| indices.len() <= new.len() / 100 + 1);
    }
    let mut pending = vec![(0, old.len(), 0, new.len())];
    let (mut lengths, mut next) = (HashMap::<usize, usize>::new(), HashMap::<usize, usize>::new());
    let mut sum = 0;
    while let Some((a_start, a_end, b_start, b_end)) = pending.pop() {
        lengths.clear();
        let (mut a, mut b, mut size) = (a_start, b_start, 0);
        for (i, character) in old.iter().enumerate().take(a_end).skip(a_start) {
            next.clear();
            if let Some(indices) = positions.get(character) {
                let start = indices.partition_point(|&j| j < b_start);
                for &j in &indices[start..] {
                    if j >= b_end { break; }
                    let length = j.checked_sub(1).and_then(|previous| lengths.get(&previous)).unwrap_or(&0) + 1;
                    next.insert(j, length);
                    if length > size {
                        (a, b, size) = (i + 1 - length, j + 1 - length, length);
                    }
                }
            }
            std::mem::swap(&mut lengths, &mut next);
        }
        while a > a_start && b > b_start && old[a - 1] == new[b - 1] {
            a -= 1;
            b -= 1;
            size += 1;
        }
        while a + size < a_end && b + size < b_end && old[a + size] == new[b + size] {
            size += 1;
        }
        if size == 0 { continue; }
        sum += size;
        if a_start < a && b_start < b { pending.push((a_start, a, b_start, b)); }
        if a + size < a_end && b + size < b_end { pending.push((a + size, a_end, b + size, b_end)); }
    }
    sum
}

fn nearby_matches(old: &[char], new: &[char]) -> usize {
    let (mut a, mut b, mut sum) = (0, 0, 0);
    while a < old.len() && b < new.len() {
        let block = 256.min(old.len() - a).min(new.len() - b);
        if old[a..a + block] == new[b..b + block] {
            a += block;
            b += block;
            sum += block;
            continue;
        }
        if old[a] == new[b] {
            (a, b, sum) = (a + 1, b + 1, sum + 1);
            continue;
        }
        let anchor = 8.min(old.len() - a).min(new.len() - b);
        let inserted = new[b + 1..new.len().min(b + 257)].windows(anchor)
            .position(|window| window == &old[a..a + anchor]);
        let deleted = old[a + 1..old.len().min(a + 257)].windows(anchor)
            .position(|window| window == &new[b..b + anchor]);
        match (inserted, deleted) {
            (Some(i), Some(j)) if i <= j => b += i + 1,
            (Some(i), None) => b += i + 1,
            (_, Some(j)) => a += j + 1,
            (None, None) => { a += 1; b += 1; }
        }
    }
    sum
}

fn changed_characters(previous: &str, current: &str) -> usize {
    if previous == current { return 0; }
    // Count Unicode scalar values, not UTF-8 bytes or display clusters, just
    // like the legacy threshold. Strip unchanged prefix and suffix first.
    let old: Vec<char> = previous.chars().collect();
    let new: Vec<char> = current.chars().collect();
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..].iter().rev().zip(new[prefix..].iter().rev()).take_while(|(a, b)| a == b).count();
    let old_middle = &old[prefix..old.len() - suffix];
    let new_middle = &new[prefix..new.len() - suffix];
    let edges = prefix + suffix;
    let matched = matching_characters(old_middle, new_middle) + edges;
    let aligned = if old.len() == new.len() {
        old_middle.iter().zip(new_middle).filter(|(a, b)| a == b).count()
    } else {
        nearby_matches(old_middle, new_middle)
    } + edges;
    old.len().max(new.len()) - matched.max(aligned)
}

pub(super) fn needs_summary(current: &str, present: bool, generated: bool, baseline: Option<&str>, policy: &Policy) -> bool {
    current.chars().count() > policy.min_chars && (!present || generated
        && baseline.is_none_or(|old| changed_characters(old, current) >= policy.min_changed))
}

async fn reconcile(context: ReconcileContext<'_>) -> Result<(), String> {
    let database = context.database;
    let mut connection = database.connect_for_write("galaris-dbadmin-dataset-current-summaries").await?;
    let mut tx = connection.begin().await
        .map_err(|error| sql_diagnostic(database, "begin Data Document summary reconciliation", &error))?;
    match apply(&mut tx, context).await {
        Ok(()) => tx.commit().await
            .map_err(|error| sql_diagnostic(database, "commit Data Document summary reconciliation", &error)),
        Err(cause) => match tx.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(format!("{cause}\n{}", sql_diagnostic(database, "roll back Data Document summary reconciliation", &error))),
        },
    }
}

async fn apply(tx: &mut Transaction<'_, Postgres>, mut context: ReconcileContext<'_>) -> Result<(), String> {
    let database = context.database;
    let policy = policy(tx, &mut context).await?;
    let mut cursor: Option<String> = None;
    loop {
        let rows = query(
            "SELECT id::text, content, summary_content, summary_media_type, summary_content_hash,
                    summary_resource_id, summary_size_bytes, summary_pending, summary_generated, summary_source_text
             FROM public.documents WHERE document_format='data' AND deleted_at IS NULL
               AND ($1::text IS NULL OR id > $1::text::uuid) ORDER BY id LIMIT 100 FOR UPDATE",
        ).bind(cursor.as_deref()).fetch_all(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "lock the next current Data Document summary batch", &error))?;
        if rows.is_empty() { return Ok(()); }
        for row in rows {
            let id: String = row.get("id");
            let current = canonical_json(row.get::<Option<&str>, _>("content").ok_or("The Data Document summary source is missing")?)?;
            let content = row.get::<Option<&str>, _>("summary_content");
            let old_hash: &str = row.get("summary_content_hash");
            let old_size: i64 = row.get("summary_size_bytes");
            let resource: &str = row.get("summary_resource_id");
            let pending: bool = row.get("summary_pending");
            let (present, digest, size, replace_pointer) = if let Some(content) = content {
                let present = if row.get::<&str, _>("summary_media_type") == "text/plain" {
                    !content.trim_matches(python_space).is_empty()
                } else {
                    !galaris_editorial::visible_text(content, false)
                        .map_err(|_| "Cannot extract visible text from the retained Data Document summary")?
                        .trim_matches(python_space).is_empty()
                };
                let digest = format!("{:x}", Sha256::digest(content.as_bytes()));
                let replace_pointer = digest != old_hash || !content.is_empty() && resource.is_empty();
                (present, digest, content.len() as i64, replace_pointer)
            } else {
                (old_size != 0, old_hash.to_owned(), old_size, false)
            };
            let needed = needs_summary(&current, present, row.get("summary_generated"), row.get("summary_source_text"), &policy);
            if pending != needed || digest != old_hash || size != old_size || replace_pointer {
                let create_pointer = replace_pointer && size != 0;
                query(
                    "UPDATE public.documents SET summary_pending=$2, summary_content_hash=$3, summary_size_bytes=$4,
                        summary_resource_id=CASE WHEN $5 THEN pg_catalog.gen_random_uuid()::text
                            WHEN $6 THEN '' ELSE summary_resource_id END,
                        lock_version=lock_version+1, updated_at=pg_catalog.now()
                     WHERE id=$1::text::uuid",
                ).bind(&id).bind(needed).bind(&digest).bind(size).bind(create_pointer).bind(replace_pointer)
                    .execute(&mut **tx).await
                    .map_err(|error| sql_diagnostic(database, "publish Data Document summary eligibility", &error))?;
            }
            cursor = Some(id);
        }
        (context.report)(ReconcileEvent::Progress)?;
    }
}
