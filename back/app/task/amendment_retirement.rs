//! Task-owned application of pending instructions before a retired wait resumes.

use std::{cell::RefCell, collections::BTreeSet, sync::LazyLock};

use chrono::{SecondsFormat, Utc};
use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use galaris_editorial::{Profile, normalize_html};
use html5ever::tokenizer::{
    BufferQueue, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
};
use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::scheduler_outcome::clock;

const HEADING: &str = "Additional instructions received after this Task was created:";
const SCOPE: &str = "execution_scope";
const CHECKPOINT: &str = "_agent_run_checkpoint";
const IDENTITY: &str = "_agent_run_identity";
const SCOPE_VERSION: &str = "galaris.execution-scope/v1";
const INVALID: &str = "A pending Task instruction has invalid persisted scope or objective";

static URI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"[a-z][a-z0-9+.-]*://[^\s\x{1c}-\x{1f}<>"']{1,1900}"#)
        .expect("canonical Agent scope URI")
});
static ENTITY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"&(?:#[0-9]+;?|#[xX][0-9a-fA-F]+;?|[^\t\n\x0c <&#;]{1,32};?)")
        .expect("canonical Agent scope character reference")
});

pub(super) enum Amendments {
    None,
    Blocked(&'static str),
    Applied { objective: String },
}

fn blocker(data: &Map<String, Value>) -> Option<&'static str> {
    let identity = data.get(IDENTITY).filter(|value| !value.is_null());
    let Some(checkpoint) = data.get(CHECKPOINT).filter(|value| !value.is_null()) else {
        return identity
            .map(|_| "Execution has no checkpoint that can safely accept an objective amendment.");
    };
    const UNSAFE: &str = "The driver cannot safely amend the current execution checkpoint.";
    if !checkpoint.is_object()
        || checkpoint["driver_code"]
            .as_str()
            .is_none_or(|value| value.trim().is_empty())
        || checkpoint["runtime_run_id"]
            .as_str()
            .is_none_or(|value| value.trim().is_empty())
        || checkpoint["status"]
            .as_str()
            .is_none_or(|value| value.trim().is_empty())
        || checkpoint
            .get("schema_version")
            .is_some_and(|version| version.as_i64() != Some(1))
    {
        return Some(UNSAFE);
    }
    if let Some(identity) = identity.filter(|value| value.is_object())
        && identity["driver_code"].as_str() != checkpoint["driver_code"].as_str().map(str::trim)
    {
        return Some("The execution identity and checkpoint belong to different drivers.");
    }
    // The guard negotiates against a copy, never replaces the existing
    // checkpoint. The eventual driver still owns the resume/rebase.
    (!can_rebase(checkpoint)).then_some(UNSAFE)
}

fn can_rebase(checkpoint: &Value) -> bool {
    let mut probe = checkpoint.clone();
    let driver = probe["driver_code"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    probe["driver_code"] = json!(driver);
    if !probe["result"].is_object() {
        probe["result"] = Value::Null;
    }
    if !galaris_checkpoint::policy::valid_recovery_envelope(&probe) {
        return false;
    }
    match driver.as_str() {
        "internal" => {
            // Objective amendment discards history. Reject a recovery verdict
            // that is proved only by that old history, as Python rebase does.
            if let Some(data) = probe["data"].as_object_mut() {
                data.remove("message_history");
            }
            galaris_checkpoint::policy::assess(&probe)
                .is_some_and(|assessment| assessment.resumable())
        }
        "claude_embedded" => {
            probe["data"]["format"] == "galaris.claude-effects/v1"
                && probe["data"]["effects"].as_array().is_some_and(|effects| {
                    effects.iter().all(|effect| effect["status"] == "rejected")
                })
        }
        // The current Rust, managed, and Hermes driver policies never rebase
        // their retained checkpoint. Unknown drivers cannot establish safety.
        _ => false,
    }
}

fn version() -> String {
    SCOPE_VERSION.into()
}
fn first_revision() -> u64 {
    1
}
fn broad_capability() -> String {
    "*".into()
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ExecutionScope {
    #[serde(default = "version")]
    schema_version: String,
    #[serde(default = "first_revision")]
    revision: u64,
    source_task_id: String,
    delivery_owner_task_id: String,
    requirements: Vec<Requirement>,
    #[serde(default)]
    grants: Vec<Grant>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Requirement {
    key: String,
    instruction: String,
    source_reference: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    target: String,
    #[serde(default = "broad_capability")]
    capability: String,
    requirement_key: String,
    source_reference: String,
}

fn sized(value: &str, max: usize) -> bool {
    !value.is_empty() && value.chars().count() <= max
}

fn canonical_uuid(value: &str) -> Option<String> {
    let value = value.replace("urn:", "").replace("uuid:", "");
    let compact = value
        .trim_matches(['{', '}'])
        .replace('-', "")
        .to_ascii_lowercase();
    if compact.len() != 32 || !compact.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!(
        "{}-{}-{}-{}-{}",
        &compact[..8],
        &compact[8..12],
        &compact[12..16],
        &compact[16..20],
        &compact[20..]
    ))
}

#[derive(Default)]
struct Characters(RefCell<String>);

impl TokenSink for Characters {
    type Handle = ();
    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        if let Token::CharacterTokens(text) = token {
            self.0.borrow_mut().push_str(&text);
        }
        TokenSinkResult::Continue
    }
}

fn decode_reference(reference: &str) -> String {
    if let Some(number) = reference.strip_prefix("&#") {
        let literal = number.trim_end_matches(';');
        let (digits, radix) = match literal.strip_prefix(['x', 'X']) {
            Some(digits) => (digits, 16),
            None => (literal, 10),
        };
        let point =
            u32::from_str_radix(digits.trim_start_matches('0'), radix).unwrap_or_else(|_| {
                if digits.bytes().all(|digit| digit == b'0') {
                    0
                } else {
                    u32::MAX
                }
            });
        // Python's character reference contract removes disallowed controls and
        // noncharacters rather than including them in the authority target.
        if matches!(point, 1..=8 | 11 | 14..=31 | 127 | 0xfdd0..=0xfdef)
            || (point <= 0x10ffff && (point & 0xffff) >= 0xfffe)
        {
            return String::new();
        }
        if point > 0x10ffff {
            return "\u{fffd}".into();
        }
    }
    let tokenizer = Tokenizer::new(Characters::default(), TokenizerOpts::default());
    let input = BufferQueue::default();
    input.push_back(reference.into());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    tokenizer.sink.0.into_inner()
}

fn amended_scope(raw: &Value, instruction: &str, reference: &str) -> Option<Value> {
    let mut scope: ExecutionScope = serde_json::from_value(raw.clone()).ok()?;
    if scope.schema_version != SCOPE_VERSION
        || scope.revision == 0
        || !(1..=100).contains(&scope.requirements.len())
        || scope.grants.len() > 1000
        || scope.requirements.iter().any(|entry| {
            !sized(&entry.key, 100)
                || !sized(&entry.source_reference, 2000)
                || !sized(&entry.instruction, 100_000)
        })
        || scope.grants.iter().any(|entry| {
            !sized(&entry.target, 2000)
                || !sized(&entry.capability, 100)
                || !sized(&entry.requirement_key, 100)
                || !sized(&entry.source_reference, 2000)
        })
        || !sized(instruction, 100_000)
        || !sized(reference, 2000)
    {
        return None;
    }
    scope.source_task_id = canonical_uuid(&scope.source_task_id)?;
    scope.delivery_owner_task_id = canonical_uuid(&scope.delivery_owner_task_id)?;
    scope.revision = scope.revision.checked_add(1)?;
    let key = format!("amendment-{}", scope.revision);
    scope.requirements.push(Requirement {
        key: key.clone(),
        instruction: instruction.into(),
        source_reference: reference.into(),
    });
    let decoded = ENTITY.replace_all(instruction, |capture: &Captures<'_>| {
        decode_reference(&capture[0])
    });
    let targets: BTreeSet<_> = URI
        .find_iter(&decoded)
        .map(|target| target.as_str())
        .collect();
    for target in targets {
        if !sized(target, 2000) {
            return None;
        }
        scope.grants.push(Grant {
            target: target.into(),
            capability: broad_capability(),
            requirement_key: key.clone(),
            source_reference: reference.into(),
        });
    }
    serde_json::to_value(scope).ok()
}

fn integer(value: Option<&Value>) -> Option<i64> {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => Some(0),
        Some(Value::Bool(true)) => Some(1),
        Some(Value::String(text)) if text.is_empty() => Some(0),
        Some(Value::String(text)) => text.trim().parse().ok(),
        Some(Value::Number(number)) => number.as_i64().or_else(|| {
            let value = number.as_f64()?;
            (value >= i64::MIN as f64 && value < i64::MAX as f64).then_some(value as i64)
        }),
        Some(Value::Array(values)) if values.is_empty() => Some(0),
        Some(Value::Object(values)) if values.is_empty() => Some(0),
        _ => None,
    }
}

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    task: &str,
    data: &mut Map<String, Value>,
) -> Result<Amendments, Error> {
    let rows = query(
        "SELECT id::text, idempotency_key, instruction FROM public.task_amendments
         WHERE task_id=$1::text::uuid AND applied_at IS NULL ORDER BY created_at,id FOR UPDATE",
    )
    .bind(task)
    .fetch_all(&mut **tx)
    .await?;
    if rows.is_empty() {
        return Ok(Amendments::None);
    }
    if let Some(reason) = blocker(data) {
        return Ok(Amendments::Blocked(reason));
    }
    let mut objective = query_scalar::<_, Option<String>>(
        "SELECT objective FROM public.tasks WHERE id=$1::text::uuid",
    )
    .bind(task)
    .fetch_one(&mut **tx)
    .await?
    .unwrap_or_default();
    for row in rows {
        let id: &str = row.try_get("id")?;
        let key: &str = row.try_get("idempotency_key")?;
        let instruction: &str = row.try_get("instruction")?;
        let existing = objective
            .trim_end_matches(|ch: char| ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch));
        let revised = if existing.contains(HEADING) {
            format!("{existing}\n- {instruction}")
        } else if existing.is_empty() {
            instruction.to_owned()
        } else {
            format!("{existing}\n\n{HEADING}\n- {instruction}")
        };
        // The ORM's objective setter normalizes on every assignment, not
        // once after all pending amendments have been folded.
        objective = normalize_html(&revised, Profile::RichText, true)
            .map_err(|_| Error::Protocol(INVALID.into()))?;
        if let Some(scope) = data.get(SCOPE).filter(|value| !value.is_null()) {
            let reference = format!("galaris://task/{task}/amendment/{key}");
            let amended = amended_scope(scope, instruction, &reference)
                .ok_or_else(|| Error::Protocol(INVALID.into()))?;
            data.insert(SCOPE.into(), amended);
        }
        let count = integer(data.get("amendment_count"))
            .and_then(|value| value.checked_add(1))
            .ok_or_else(|| Error::Protocol(INVALID.into()))?;
        let now = clock(tx).await?;
        data.insert("amendment_count".into(), json!(count));
        data.insert(
            "last_amended_at".into(),
            json!(
                now.with_timezone(&Utc)
                    .to_rfc3339_opts(SecondsFormat::Micros, false)
            ),
        );
        query("UPDATE public.task_amendments SET applied_at=clock_timestamp() WHERE id=$1::text::uuid AND applied_at IS NULL")
            .bind(id).execute(&mut **tx).await?;
    }
    Ok(Amendments::Applied { objective })
}
