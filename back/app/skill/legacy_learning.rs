//! Transfer historical Dream procedures and their evidence without dropping their sources.

#[cfg(test)]
#[path = "legacy_learning_tests.rs"]
mod tests;

use std::{
    collections::BTreeSet,
    io::{BufRead, Write},
    path::Path,
};

use galaris_database::{
    Connection, PgRow, Postgres, Row, Settings, Transaction, query, query_scalar,
};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};
use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    dbadmin::{catalogue_lock, code, learning_lock, skills_root},
    learning_transfer_files::{MAX_MARKDOWN_BYTES, Publication, prove, prove_new_publication, publish_verified},
    legacy_learning_markdown::render,
};

const CONFLICT: &str = "Conflicting personal skill files; legacy sources preserved";
const EVIDENCE_CONFLICT: &str = "Conflicting personal Skill evidence identity; legacy sources preserved";
const FAILED_PROOF: &str = "Personal Skill transfer postcondition failed; legacy sources preserved";
const MAX_ROWS: usize = 512;
const MAX_COHORT_BYTES: usize = 16 * 1024 * 1024;
const APPLICATION_NAME: &str = "galaris-skill-learning-transfer";
pub(super) const KEY: &str = "app.skill.personal_learning";

pub(super) fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.skill", PersonalLearning)
}

struct PersonalLearning;

impl NativeAction for PersonalLearning {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: KEY, phase: "after_expand", checksum: "personal-files-evidence-and-suspension-v1",
            required: true, compatible_checksums: &[],
            requires_schema: &["skills.learning_key", "skills.learning_origin_code", "agent_skills", "skill_learning_evidences"],
            when_any: &[Trigger::TableRemoved("learned_skills"), Trigger::TableRemoved("learned_skill_evidences")],
        }
    }

    async fn satisfied(&self, tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
        if !lock_sources(tx, database).await? { return Ok(true); }
        prove_locked_migration(tx, database, &skills_root()?).await
    }

    async fn apply(&self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _: bool) -> Result<(), String> {
        if !lock_sources(tx, database).await? { return Ok(()); }
        require_compatible_evidence(tx, database).await?;
        // Validate every source before the first publication. Keep the
        // destination identities only, not the complete archive, in memory.
        // The lock freezes writers through publication and the postcondition.
        let root = skills_root()?;
        let mut after = None;
        let mut planned = BTreeSet::new();
        loop {
            let rows = page(tx, database, after.as_deref()).await?;
            if rows.is_empty() { break; }
            for old in rows {
                after = Some(old.id.clone());
                let plan = prepare_one(tx, database, old, &planned, false).await?
                    .ok_or("Historical personal Skill source or destination is invalid or cannot be proven; legacy sources preserved")?;
                admit_publication(&root, &plan)?;
                if !planned.insert((plan.candidate.owner, plan.candidate.code)) {
                    return Err("Personal Skills resolve to the same destination; legacy sources preserved".into());
                }
            }
        }
        drop(planned);

        // Read again in stable identity order. Existing targets and inserts
        // made in this transaction produce the same collision choices.
        let mut after = None;
        loop {
            let rows = page(tx, database, after.as_deref()).await?;
            if rows.is_empty() { break; }
            for old in rows {
                after = Some(old.id.clone());
                let plan = prepare_one(tx, database, old, &BTreeSet::new(), false).await?
                    .ok_or("Historical personal Skill source changed after review; legacy sources preserved")?;
                apply_row(tx, database, &root, plan).await?;
            }
        }
        // A false generic postcondition can keep staged SQL effects. This
        // archival action must instead roll them back if any proof is missing.
        if !prove_locked_migration(tx, database, &root).await? {
            return Err(FAILED_PROOF.into());
        }
        Ok(())
    }
}

async fn prove_locked_migration(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    root: &Path,
) -> Result<bool, String> {
    let mut after = None;
    loop {
        let rows = page(tx, database, after.as_deref()).await?;
        if rows.is_empty() {
            break;
        }
        for old in rows {
            if !old.target_proven {
                return Ok(false);
            }
            after = Some(old.id.clone());
            let Some(plan) = prepare_one(tx, database, old, &BTreeSet::new(), false).await? else {
                return Ok(false);
            };
            if !prove_package(root, &plan)? {
                return Ok(false);
            }
        }
    }
    prove_evidence(tx, database).await
}

struct Legacy {
    id: String,
    owner: i32,
    code: String,
    markdown: Option<String>,
    target: Option<i32>,
    target_code: Option<String>,
    target_proven: bool,
}

fn decode(row: PgRow, database: &Settings) -> Result<Legacy, String> {
    let decode = |error| sql_diagnostic(database, "decode historical personal Skill", &error);
    Ok(Legacy {
        id: row.try_get("uuid").map_err(decode)?,
        owner: row.try_get("agent_id").map_err(decode)?,
        code: row.try_get("code").map_err(decode)?,
        markdown: row.try_get("markdown").map_err(decode)?,
        target: row.try_get("target_id").map_err(decode)?,
        target_code: row.try_get("target_code").map_err(decode)?,
        target_proven: row.try_get("target_proven").map_err(decode)?,
    })
}

async fn lock(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<(), String> {
    catalogue_lock(database, tx, learning_lock()?).await?;
    // The historical FK and evidence tables remain the sole source until the
    // exact package and relational proof. No source data is ever modified here.
    query("LOCK TABLE public.learned_skills, public.learned_skill_evidences IN SHARE MODE")
        .execute(&mut **tx)
        .await
        .map_err(|error| {
            sql_diagnostic(database, "lock personal Skill migration sources", &error)
        })?;
    Ok(())
}

async fn lock_sources(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
    let row = query("SELECT to_regclass('public.learned_skills') IS NOT NULL AS packages,
                            to_regclass('public.learned_skill_evidences') IS NOT NULL AS evidence")
        .fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "inspect historical Skill sources", &error))?;
    let packages: bool = row.get("packages");
    let evidence: bool = row.get("evidence");
    match (packages, evidence) {
        (false, false) => Ok(false),
        (true, true) => { lock(tx, database).await?; Ok(true) }
        _ => Err("Historical personal Skill packages and evidence are not both present; legacy sources preserved".into()),
    }
}

async fn page(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    after: Option<&str>,
) -> Result<Vec<Legacy>, String> {
    query(
        "SELECT l.id::text AS uuid, l.agent_id, l.code,
                CASE WHEN octet_length(l.markdown) <= $2 THEN l.markdown END AS markdown,
                s.id AS target_id, s.code AS target_code,
                (s.id IS NOT NULL AND
                 ROW(s.owner_agent_id, s.creator_agent_id, s.label, s.revision, s.learning_origin_code,
                     s.learning_positive_weight, s.learning_negative_weight, s.learning_evidence_count,
                     s.learning_score, s.learning_last_evidence_at, s.created_at, s.created_by,
                     s.updated_at, s.updated_by, s.deleted_at, s.deleted_by)
                 IS NOT DISTINCT FROM
                 ROW(l.agent_id, l.agent_id, l.label, l.revision, l.code, l.positive_weight,
                     l.negative_weight, l.evidence_count, l.score, l.last_evidence_at, l.created_at,
                     l.created_by, l.updated_at, l.updated_by, l.deleted_at, l.deleted_by)
                 AND EXISTS (
                     SELECT 1 FROM public.agent_skills a
                     WHERE a.skill_id = s.id AND a.agent_id = l.agent_id
                         AND a.active IS NOT DISTINCT FROM (NOT l.suspended)
                 )) AS target_proven
         FROM public.learned_skills l LEFT JOIN public.skills s ON s.learning_key = l.id
         WHERE $1::text IS NULL OR l.id > $1::text::uuid
         ORDER BY l.id LIMIT 16",
    ).bind(after).bind(MAX_MARKDOWN_BYTES as i32).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read historical personal Skills", &error))?
        .into_iter().map(|row| decode(row, database)).collect()
}

async fn choose(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    old: &Legacy,
    planned: &BTreeSet<(i32, String)>,
) -> Result<String, String> {
    if let Some(target) = &old.target_code {
        return Ok(target.clone());
    }
    let occupied: bool = planned.contains(&(old.owner, old.code.clone()))
        || query_scalar(
            "SELECT EXISTS(SELECT 1 FROM public.skills WHERE owner_agent_id = $1 AND code = $2)",
        )
        .bind(old.owner)
        .bind(&old.code)
        .fetch_one(&mut **tx)
        .await
        .map_err(|error| {
            sql_diagnostic(database, "check historical personal Skill code", &error)
        })?;
    if !occupied {
        return Ok(old.code.clone());
    }
    let prefix = old
        .code
        .get(..old.code.len().min(62))
        .ok_or("Invalid historical Skill code; legacy sources preserved")?
        .trim_end_matches('-');
    let suffix = old.id.replace('-', "");
    Ok(format!("{prefix}-{suffix}"))
}

fn checked_markdown(old: &Legacy, chosen: &str, source: &str, compatibility: bool) -> Option<String> {
    if old.owner <= 0 || code(&old.code) != Some(old.code.as_str()) || code(chosen) != Some(chosen)
    {
        return None;
    }
    let markdown = render(source, &old.code, chosen).ok()?;
    // The historical proof reads text with universal-newline translation.
    (markdown.len() <= MAX_MARKDOWN_BYTES && (!compatibility || !markdown.contains('\r'))).then_some(markdown)
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Candidate {
    id: String,
    owner: i32,
    code: String,
    source_sha256: String,
    rendered_sha256: String,
}

struct Prepared {
    candidate: Candidate,
    markdown: String,
    target: Option<i32>,
    target_proven: bool,
    unordered: bool,
}

async fn prepare_one(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, old: Legacy,
    planned: &BTreeSet<(i32, String)>, compatibility: bool,
) -> Result<Option<Prepared>, String> {
    let Some(source) = old.markdown.as_deref() else { return Ok(None); };
    if old.owner <= 0 || code(&old.code) != Some(old.code.as_str())
        || old.target.is_some() && !old.target_proven
    {
        return Ok(None);
    }
    let chosen = choose(tx, database, &old, planned).await?;
    let unordered = !compatibility && old.code != chosen;
    let Some(markdown) = checked_markdown(&old, &chosen, source, compatibility) else { return Ok(None); };
    Ok(Some(Prepared {
        candidate: Candidate {
            id: old.id,
            owner: old.owner,
            code: chosen,
            source_sha256: hex::encode(Sha256::digest(source.as_bytes())),
            rendered_sha256: hex::encode(Sha256::digest(markdown.as_bytes())),
        },
        markdown,
        target: old.target,
        target_proven: old.target_proven,
        unordered,
    }))
}

async fn prepare(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
) -> Result<Option<Vec<Prepared>>, String> {
    if !lock_sources(tx, database).await? {
        return Ok(None);
    }
    let mut cohort = Vec::new();
    let mut planned = BTreeSet::new();
    let mut bytes = 0;
    loop {
        let rows = page(
            tx,
            database,
            cohort
                .last()
                .map(|plan: &Prepared| plan.candidate.id.as_str()),
        )
        .await?;
        if rows.is_empty() {
            break;
        }
        for old in rows {
            let Some(plan) = prepare_one(tx, database, old, &planned, true).await? else {
                return Ok(None);
            };
            bytes += plan.markdown.len();
            if cohort.len() >= MAX_ROWS || bytes > MAX_COHORT_BYTES {
                return Ok(None);
            }
            if !planned.insert((plan.candidate.owner, plan.candidate.code.clone())) {
                return Ok(None);
            }
            cohort.push(plan);
        }
    }
    Ok(Some(cohort))
}

fn prove_package(root: &Path, plan: &Prepared) -> Result<bool, String> {
    prove(root, plan.candidate.owner, &plan.candidate.code, &plan.markdown, plan.unordered)
}

fn admit_publication(root: &Path, plan: &Prepared) -> Result<(), String> {
    let allowed = if plan.target.is_some() {
        prove_package(root, plan)?
    } else {
        prove_new_publication(
            root, plan.candidate.owner, &plan.candidate.code, &plan.markdown, plan.unordered,
        )?
    };
    if !allowed {
        return Err(CONFLICT.into());
    }
    Ok(())
}

async fn apply_row(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    root: &Path,
    plan: Prepared,
) -> Result<(), String> {
    let Candidate {
        id,
        owner,
        code: chosen,
        ..
    } = plan.candidate;
    let target: i32 = if let Some(target) = plan.target {
        // Never repair or overwrite a committed package or assignment. A
        // historical receipt with a changed filesystem needs operator review.
        if !plan.target_proven || !prove(root, owner, &chosen, &plan.markdown, plan.unordered)? {
            return Err(CONFLICT.into());
        }
        target
    } else {
        let target = query_scalar(
            "INSERT INTO public.skills(
                 code, label, owner_agent_id, creator_agent_id, revision, learning_key, learning_origin_code,
                 learning_positive_weight, learning_negative_weight, learning_evidence_count, learning_score,
                 learning_last_evidence_at, created_at, created_by, updated_at, updated_by, deleted_at, deleted_by
             )
             SELECT $2, label, agent_id, agent_id, revision, id, code, positive_weight, negative_weight,
                    evidence_count, score, last_evidence_at, created_at, created_by, updated_at,
                    updated_by, deleted_at, deleted_by
             FROM public.learned_skills WHERE id = $1::text::uuid RETURNING id",
        ).bind(&id).bind(&chosen).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "copy historical personal Skill and provenance", &error))?;
        let nonce: String = query_scalar("SELECT replace(gen_random_uuid()::text, '-', '')")
            .fetch_one(&mut **tx)
            .await
            .map_err(|error| {
                sql_diagnostic(
                    database,
                    "reserve private historical Skill staging identity",
                    &error,
                )
            })?;
        publish_verified(
            root,
            &Publication {
                owner,
                code: chosen,
                nonce,
                markdown: plan.markdown,
            },
            plan.unordered,
        )?;
        query(
            "INSERT INTO public.agent_skills(skill_id, agent_id, active)
             SELECT $2, agent_id, NOT suspended FROM public.learned_skills WHERE id = $1::text::uuid",
        ).bind(&id).bind(target).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "preserve historical personal Skill suspension", &error))?;
        target
    };
    query(
        "INSERT INTO public.skill_learning_evidences (
             id, skill_id, source_ref, source_fingerprint, operation, polarity, weight,
             confidence, evidence_refs, rationale, instruction_digest, created_at
         )
         SELECT e.id, $2, e.source_ref, e.source_fingerprint, e.operation, e.polarity, e.weight,
                e.confidence, e.evidence_refs, e.rationale, e.instruction_digest, e.created_at
         FROM public.learned_skill_evidences e WHERE e.learned_skill_id = $1::text::uuid
           AND NOT EXISTS (SELECT 1 FROM public.skill_learning_evidences n WHERE n.id = e.id)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(&id)
    .bind(target)
    .execute(&mut **tx)
    .await
    .map_err(|error| sql_diagnostic(database, "copy historical personal Skill evidence", &error))?;
    Ok(())
}

async fn prove_transfer(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    root: &Path,
    candidates: &[Candidate],
) -> Result<bool, String> {
    let Some(cohort) = prepare(tx, database).await? else {
        return Ok(false);
    };
    if !cohort.iter().map(|plan| &plan.candidate).eq(candidates) {
        return Ok(false);
    }
    for plan in cohort {
        if !plan.target_proven || !prove_package(root, &plan)? {
            return Ok(false);
        }
    }
    prove_evidence(tx, database).await
}

async fn prove_evidence(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
    evidence_matches(tx, database, true).await
}

async fn require_compatible_evidence(
    tx: &mut Transaction<'_, Postgres>, database: &Settings,
) -> Result<(), String> {
    if !evidence_matches(tx, database, false).await? {
        return Err(EVIDENCE_CONFLICT.into());
    }
    Ok(())
}

async fn evidence_matches(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, require_all: bool,
) -> Result<bool, String> {
    query_scalar(
            "SELECT NOT EXISTS (
                SELECT 1 FROM public.learned_skill_evidences old
                LEFT JOIN public.skills s ON s.learning_key = old.learned_skill_id
                LEFT JOIN public.skill_learning_evidences new ON new.id = old.id
                WHERE ($1 OR new.id IS NOT NULL) AND (new.id IS NULL OR s.id IS NULL OR
                    ROW(new.skill_id, new.source_ref, new.source_fingerprint, new.operation, new.polarity,
                        new.weight, new.confidence, new.evidence_refs, new.rationale,
                        new.instruction_digest, new.created_at)
                    IS DISTINCT FROM
                    ROW(s.id, old.source_ref, old.source_fingerprint, old.operation, old.polarity,
                        old.weight, old.confidence, old.evidence_refs, old.rationale,
                        old.instruction_digest, old.created_at))
             )",
        ).bind(require_all).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify historical personal Skill evidence", &error))
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Plan {
        database: Settings,
    },
    Transfer {
        database: Settings,
        candidates: Vec<Candidate>,
    },
}

async fn cohort(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    candidates: Option<Vec<Candidate>>,
) -> Result<(Value, bool), String> {
    let prepared = prepare(tx, database).await?;
    let Some(candidates) = candidates else {
        return Ok((
            json!({"candidates": prepared.map(|cohort| {
                cohort.into_iter().map(|plan| plan.candidate).collect::<Vec<_>>()
            })}),
            false,
        ));
    };
    let Some(prepared) = prepared else {
        return Ok((json!({"transferred": false}), false));
    };
    // Both the legacy renderer and the now-locked Rust plan must agree about
    // every source identity, target code and output digest before any effect.
    if !prepared.iter().map(|plan| &plan.candidate).eq(&candidates) {
        return Ok((json!({"transferred": false}), false));
    }
    let root = skills_root()?;
    require_compatible_evidence(tx, database).await?;
    for plan in &prepared {
        admit_publication(&root, plan)?;
    }
    for plan in prepared {
        apply_row(tx, database, &root, plan).await?;
    }
    if !prove_transfer(tx, database, &root, &candidates).await? {
        return Err(FAILED_PROOF.into());
    }
    Ok((json!({"transferred": true}), true))
}

async fn execute(request: Request) -> Result<Value, String> {
    let (database, candidates) = match request {
        Request::Plan { database } => (database, None),
        Request::Transfer {
            database,
            candidates,
        } => {
            if candidates.len() > MAX_ROWS {
                return Err("Invalid personal Skill cohort size".into());
            }
            (database, Some(candidates))
        }
    };
    let mut connection = database.connect_for_write(APPLICATION_NAME).await?;
    let mut tx = connection
        .begin()
        .await
        .map_err(|error| sql_diagnostic(&database, "begin personal Skill transfer", &error))?;
    match cohort(&mut tx, &database, candidates).await {
        Ok((result, true)) => {
            tx.commit().await.map_err(|error| {
                sql_diagnostic(&database, "commit personal Skill transfer", &error)
            })?;
            Ok(result)
        }
        outcome => match (outcome, tx.rollback().await) {
            (Ok((result, _)), Ok(())) => Ok(result),
            (Err(cause), Ok(())) => Err(cause),
            (Ok(_), Err(error)) => Err(sql_diagnostic(
                &database,
                "roll back personal Skill cohort",
                &error,
            )),
            (Err(cause), Err(error)) => Err(format!(
                "{cause}\n{}",
                sql_diagnostic(&database, "roll back personal Skill cohort", &error)
            )),
        },
    }
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request = serde_json::from_value(receive(input)?)
        .map_err(|_| "Invalid historical personal Skill cohort request")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "Could not start historical personal Skill transfer")?;
    send(output, runtime.block_on(execute(request))?).map_err(str::to_owned)
}
