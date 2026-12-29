//! Apply a structured Goal judgement to a private package. The package guard,
//! evidence, score and Work receipt all follow the caller's transaction.
use super::{
    archives::Files, change::files::Pending, lock_agent_assignment_catalogue, metadata, runtime,
    storage,
};
use crate::app::{harness::contracts::InferenceError, services::native_capabilities as caps};
use crate::core::editorial::{redact_secrets, safe_text};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: InferenceError = InferenceError::Forbidden;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid review evidence");
fn db(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

#[derive(Deserialize)]
struct Operation {
    action: String,
    #[serde(default)]
    target_skill_id: Value,
    expected_revision: Option<i32>,
    code: Option<String>,
    label: Option<String>,
    markdown: Option<String>,
    evidence_refs: Vec<String>,
    rationale: Option<String>,
    confidence: f64,
}

#[derive(sqlx::FromRow)]
struct Target {
    id: i32,
    code: String,
    owner_agent_id: Option<i32>,
    deleted: bool,
    revision: i32,
    positive: f64,
    negative: f64,
}

impl Operation {
    fn references(&mut self, evidence: &Value) -> Result<String, InferenceError> {
        let uri = evidence["work_uri"].as_str().ok_or(DENIED)?;
        let refs = &evidence["learning_evidence_refs"];
        let required = refs[&self.action].as_array().ok_or(INVALID)?;
        let observations = refs["REVISE"].as_array().ok_or(INVALID)?;
        self.evidence_refs.sort_unstable();
        self.evidence_refs.dedup();
        // One supporting observation is necessary. Further citations from
        // the same Work can supply context, never a second independent vote.
        if !(0.0..=1.0).contains(&self.confidence)
            || evidence["learning_eligible"] != true
            || self
                .evidence_refs
                .iter()
                .any(|r| !observations.iter().any(|v| v == r))
            || !self
                .evidence_refs
                .iter()
                .any(|r| required.iter().any(|v| v == r))
        {
            return Err(INVALID);
        }
        // Derive identity from the decision, independent of the model's
        // choice or ordering of citations. Preserve the existing single-ref hash.
        let signal = if refs["REINFORCE"].as_array().is_some_and(|r| !r.is_empty()) {
            &refs["REINFORCE"]
        } else {
            &refs["WEAKEN"]
        };
        Ok(format!(
            "{:x}",
            Sha256::digest(json!([uri, signal, evidence["signal"]]).to_string())
        ))
    }

    async fn target(
        &self,
        tx: &mut Tx<'_>,
        agent: i32,
        prefix: &str,
    ) -> Result<Option<Target>, InferenceError> {
        let code = if self.action == "CREATE" {
            let code = self.code.as_deref().ok_or(INVALID)?;
            if !self.target_skill_id.is_null()
                || !code.starts_with(prefix)
                || !storage::valid_code(code)
                || storage::system(code)
            {
                return Err(INVALID);
            }
            Some(code)
        } else {
            None
        };
        let key = self
            .target_skill_id
            .as_str()
            .and_then(|s| Uuid::parse_str(s).ok());
        let id = self
            .target_skill_id
            .as_i64()
            .and_then(|n| i32::try_from(n).ok());
        if code.is_none() && id.is_none() && key.is_none() {
            return Err(INVALID);
        }
        // A renamed or transferred original must not be recreated by a
        // late proposal. Foreign packages never become mutation targets.
        sqlx::query_as(
            "SELECT id,code,owner_agent_id,deleted_at IS NOT NULL AS deleted,revision,
                    learning_positive_weight AS positive,learning_negative_weight AS negative
               FROM public.skills
              WHERE NOT system AND (
                (owner_agent_id=$1 AND (id=$2 OR learning_key=$3 OR code=$4 OR learning_origin_code=$4))
                 OR (creator_agent_id=$1 AND learning_origin_code=$4))
              ORDER BY (learning_origin_code=$4) DESC NULLS LAST, id LIMIT 1 FOR UPDATE"
        ).bind(agent).bind(id).bind(key).bind(code)
         .fetch_optional(&mut **tx).await.map_err(db)
    }

    async fn require_scope(&self, tx: &mut Tx<'_>, agent: i32) -> Result<(), InferenceError> {
        if matches!(self.action.as_str(), "CREATE" | "REVISE") {
            let account = caps::lock_skill_account(tx, agent)
                .await
                .map_err(db)?
                .ok_or(DENIED)?;
            let scope = caps::local_management_scope(tx, account).await?;
            if !matches!(scope.as_deref(), None | Some("personal" | "team" | "all")) {
                return Err(DENIED);
            }
        }
        Ok(())
    }
}

/// The Work journal has already authenticated the exact arguments and result.
/// Recheck access, never the current content, revision or last judgement.
pub(crate) async fn authorize_receipt(
    tx: &mut Tx<'_>,
    agent: i32,
    prefix: &str,
    proposal: &Value,
    receipt: &Value,
) -> Result<(), InferenceError> {
    let op: Operation = serde_json::from_value(proposal.clone()).map_err(|_| INVALID)?;
    op.require_scope(tx, agent).await?;
    if receipt["changed"] == 1
        && !op
            .target(tx, agent, prefix)
            .await?
            .is_some_and(|t| t.owner_agent_id == Some(agent) && !t.deleted)
    {
        return Err(DENIED);
    }
    Ok(())
}

async fn instructions(
    agent: i32,
    code: String,
    action: &str,
    markdown: Option<String>,
) -> Result<Option<(String, Option<Pending>)>, InferenceError> {
    let library = runtime::runtime_library();
    let revise = action == "REVISE";
    let write = revise || action == "CREATE";
    tokio::task::spawn_blocking(move || {
        let owner = Some(agent);
        if !write {
            let text = library
                .package(&code, owner)
                .and_then(|p| p.read_text("SKILL.md"))
                .map_err(|_| InferenceError::Storage)?
                .content;
            return Ok(Some((
                format!("{:x}", Sha256::digest(text.as_bytes())),
                None,
            )));
        }
        let text = markdown.ok_or(INVALID)?;
        if text.contains('\0') || !safe_text(&text) {
            return Err(INVALID);
        }
        metadata::from_markdown(&text, Some(&code)).map_err(|_| INVALID)?;
        let mut files = if revise {
            library
                .package(&code, owner)
                .and_then(|p| p.snapshot())
                .map_err(|_| InferenceError::Storage)?
        } else {
            Files::new()
        };
        let digest = format!("{:x}", Sha256::digest(text.as_bytes()));
        files.insert("SKILL.md".to_owned(), text.into_bytes());
        match library.publish(&code, owner, files, revise) {
            Ok(change) => Ok(Some((digest, Some(Pending::package(change))))),
            Err(storage::Error::Conflict(_)) => Ok(None),
            Err(storage::Error::Invalid(_)) => Err(INVALID),
            Err(_) => Err(InferenceError::Storage),
        }
    })
    .await
    .map_err(|_| InferenceError::Storage)?
}

pub(crate) async fn apply_judgement(
    tx: &mut Tx<'_>,
    agent: i32,
    prefix: &str,
    evidence: &Value,
    proposal: &Value,
    with_files: bool,
) -> Result<(Value, Option<Pending>), InferenceError> {
    let mut op: Operation = serde_json::from_value(proposal.clone()).map_err(|_| INVALID)?;
    let fingerprint = op.references(evidence)?;
    let uri = evidence["work_uri"].as_str().ok_or(DENIED)?;
    let unchanged = || (json!({"changed":0,"source_work_uri":uri}), None);
    if !with_files && matches!(op.action.as_str(), "CREATE" | "REVISE") {
        return Err(INVALID);
    }
    lock_agent_assignment_catalogue(tx).await.map_err(db)?;
    op.require_scope(tx, agent).await?;
    let target = op.target(tx, agent, prefix).await?;
    let action = match (&target, op.action.as_str()) {
        (None, "CREATE") => "CREATE",
        (None, _) => return Ok(unchanged()),
        (Some(t), _) if t.deleted || t.owner_agent_id != Some(agent) => return Ok(unchanged()),
        (Some(_), "CREATE") => "REINFORCE",
        (Some(t), "REVISE") if op.expected_revision != Some(t.revision) => return Ok(unchanged()),
        (_, action) => action,
    };
    let code = target
        .as_ref()
        .map(|t| t.code.clone())
        .or(op.code)
        .ok_or(INVALID)?;
    let label = op.label.filter(|s| !s.trim().is_empty());
    if matches!(action, "CREATE" | "REVISE")
        && label
            .as_ref()
            .is_some_and(|s| s.chars().count() > 255 || s.contains('\0') || !safe_text(s))
    {
        return Err(INVALID);
    }

    let independent = if let Some(t) = &target {
        let (repeated, confirmed): (bool, bool) = sqlx::query_as(
            "SELECT EXISTS(SELECT FROM public.skill_learning_evidences WHERE skill_id=$1 AND source_fingerprint=$2),
                    EXISTS(SELECT FROM public.skill_learning_evidences WHERE skill_id=$1 AND source_ref=$3 AND polarity='positive')"
        ).bind(t.id).bind(&fingerprint).bind(uri).fetch_one(&mut **tx).await.map_err(db)?;
        if repeated {
            return Ok(unchanged());
        }
        !confirmed
    } else {
        true
    };
    let Some((digest, pending)) = instructions(agent, code.clone(), action, op.markdown).await?
    else {
        return Ok(unchanged());
    };
    let (id, mut positive, mut negative) = if let Some(t) = target {
        if action == "REVISE" {
            sqlx::query(
                "UPDATE public.skills SET revision=revision+1,label=coalesce($2,label),updated_at=clock_timestamp()
                 WHERE id=$1"
            ).bind(t.id).bind(label).execute(&mut **tx).await.map_err(db)?;
        }
        (t.id, t.positive, t.negative)
    } else {
        let id: i32 = sqlx::query_scalar(
            "INSERT INTO public.skills(code,label,owner_agent_id,creator_agent_id,learning_origin_code,learning_key)
             VALUES($1,$2,$3,$3,$1,gen_random_uuid()) RETURNING id"
        ).bind(&code).bind(label.as_deref().unwrap_or(&code)).bind(agent)
         .fetch_one(&mut **tx).await.map_err(db)?;
        sqlx::query("INSERT INTO public.agent_skills(agent_id,skill_id,active) VALUES($1,$2,true)")
            .bind(agent)
            .bind(id)
            .execute(&mut **tx)
            .await
            .map_err(db)?;
        (id, 0., 0.)
    };
    let increment = i32::from(independent && action != "WEAKEN");
    positive += f64::from(increment);
    let polarity = if action == "WEAKEN" {
        negative += 1.;
        "negative"
    } else {
        "positive"
    };
    let score = ((positive + 1.) / (positive + negative + 2.) * 1e6).round_ties_even() / 1e6;
    let rationale = redact_secrets(&op.rationale.unwrap_or_default().replace('\0', "�"))
        .unwrap_or_else(|| "[redacted]".to_string());
    sqlx::query(
        "INSERT INTO public.skill_learning_evidences(id,skill_id,source_ref,source_fingerprint,operation,polarity,weight,
                                                     confidence,evidence_refs,rationale,instruction_digest)
         VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,1.0,$6,$7,$8,$9)"
    ).bind(id).bind(uri).bind(fingerprint).bind(action).bind(polarity).bind(op.confidence)
     .bind(json!(op.evidence_refs)).bind(rationale).bind(digest).execute(&mut **tx).await.map_err(db)?;
    sqlx::query(
        "UPDATE public.skills SET learning_positive_weight=$2,learning_negative_weight=$3,
                learning_evidence_count=learning_evidence_count+$4,learning_score=$5,
                learning_last_evidence_at=clock_timestamp() WHERE id=$1",
    )
    .bind(id)
    .bind(positive)
    .bind(negative)
    .bind(increment)
    .bind(score)
    .execute(&mut **tx)
    .await
    .map_err(db)?;
    crate::core::store::stage(tx, &["skills"]).await.map_err(db)?;
    Ok((json!({"changed":1,"source_work_uri":uri}), pending))
}
