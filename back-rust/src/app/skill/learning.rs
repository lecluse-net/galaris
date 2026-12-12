//! Apply a structured Goal judgement to an existing, privately owned package.
//! Source proof, score, and the calling Work receipt commit together.
use super::{runtime, try_lock_agent_assignment_catalogue};
use crate::app::harness::contracts::InferenceError;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

const DENIED: InferenceError = InferenceError::Forbidden;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid review evidence");
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Operation {
    action: String,
    target_skill_id: Value,
    expected_revision: Option<i32>,
    #[serde(default)]
    code: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    markdown: String,
    evidence_refs: Vec<String>,
    rationale: String,
    confidence: f64,
}

pub(crate) async fn apply_judgement(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    evidence: &Value,
    proposal: &Value,
    receipt: Option<&Value>,
) -> Result<Value, InferenceError> {
    let op: Operation = serde_json::from_value(proposal.clone()).map_err(|_| INVALID)?;
    if !op.markdown.is_empty()
        || !op.code.is_empty()
        || !op.label.is_empty()
        || !matches!(op.action.as_str(), "REINFORCE" | "WEAKEN")
        || !(0.0..=1.0).contains(&op.confidence)
        || op.rationale.trim().is_empty()
        || op.rationale.chars().count() > 1200
        || !crate::core::editorial::safe_text(&op.rationale)
        || op.evidence_refs.len() != 1
        || evidence["learning_eligible"] != true
        || evidence["learning_evidence_refs"][op.action.as_str()] != json!(op.evidence_refs)
    {
        return Err(INVALID);
    }
    let uri = evidence["work_uri"].as_str().ok_or(DENIED)?;
    let key = op
        .target_skill_id
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok());
    let id = op
        .target_skill_id
        .as_i64()
        .and_then(|v| i32::try_from(v).ok())
        .filter(|id| *id > 0);
    if id.is_none() && key.is_none() {
        return Err(INVALID);
    }
    if !try_lock_agent_assignment_catalogue(tx)
        .await
        .map_err(storage)?
    {
        return Err(DENIED);
    }
    let (id,code,revision,positive,negative):(i32,String,i32,f64,f64)=sqlx::query_as(
    "SELECT id,code,revision,learning_positive_weight,learning_negative_weight FROM public.skills
    WHERE owner_agent_id=$1 AND (id=$2 OR learning_key=$3) AND deleted_at IS NULL AND NOT system FOR UPDATE")
    .bind(agent).bind(id).bind(key).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    if op.expected_revision.is_some_and(|v| v != revision) {
        return Err(INVALID);
    }
    let library = runtime::runtime_library();
    let digest = tokio::task::spawn_blocking(move || {
        library
            .package(&code, Some(agent))
            .and_then(|p| p.read_text("SKILL.md"))
            .map(|file| format!("{:x}", Sha256::digest(file.content.as_bytes())))
    })
    .await
    .map_err(|_| InferenceError::Storage)?
    .map_err(|_| DENIED)?;
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(json!([uri, op.evidence_refs, evidence["signal"]]).to_string())
    );
    let previous:Option<(String,String,Value,String)>=sqlx::query_as(
    "SELECT operation,instruction_digest,evidence_refs,source_fingerprint FROM public.skill_learning_evidences
        WHERE skill_id=$1 AND source_ref=$2 ORDER BY created_at DESC,id LIMIT 1 FOR SHARE")
    .bind(id).bind(uri).fetch_optional(&mut **tx).await.map_err(storage)?;
    let changed = if let Some((action, prior, refs, hash)) = previous {
        if receipt.is_some_and(|r| r["changed"] == 1) {
            if action != op.action
                || prior != digest
                || refs != json!(op.evidence_refs)
                || hash != fingerprint
            {
                return Err(DENIED);
            }
            1
        } else {
            0
        }
    } else {
        if receipt.is_some() {
            return Err(DENIED);
        }
        let (polarity, positive, negative, increment) = if op.action == "REINFORCE" {
            ("positive", positive + 1., negative, 1i32)
        } else {
            ("negative", positive, negative + 1., 0i32)
        };
        let score = ((positive + 1.) / (positive + negative + 2.) * 1e6).round_ties_even() / 1e6;
        sqlx::query("INSERT INTO public.skill_learning_evidences(id,skill_id,source_ref,source_fingerprint,operation,polarity,weight,confidence,evidence_refs,rationale,instruction_digest)
        VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,1.0,$6,$7,$8,$9)").bind(id).bind(uri).bind(fingerprint).bind(op.action)
        .bind(polarity).bind(op.confidence).bind(json!(op.evidence_refs)).bind(op.rationale).bind(digest).execute(&mut **tx).await.map_err(storage)?;
        sqlx::query("UPDATE public.skills SET learning_positive_weight=$2,learning_negative_weight=$3,learning_evidence_count=learning_evidence_count+$4,
        learning_score=$5,learning_last_evidence_at=clock_timestamp() WHERE id=$1")
        .bind(id).bind(positive).bind(negative).bind(increment).bind(score).execute(&mut **tx).await.map_err(storage)?;
        1
    };
    Ok(json!({"changed":changed,"source_work_uri":uri}))
}
