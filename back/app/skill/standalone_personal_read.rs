//! Personal Skill reads preserve the boundary between Agent management and dialogue.

use galaris_database::{
    Error, PgConnection, PgRow, Postgres, Row, Transaction, query, query_scalar,
};
use serde::Serialize;

use super::{
    Bundled, ReadFault, SkillContent, SkillFile, bundled, filesystem, inspect, package,
    package_files, preview, space,
};

const MISSING: &str = "Compétence introuvable";
const SCOPE: &str = "
    FROM public.skills AS skill JOIN public.agents AS owner ON owner.id=skill.owner_agent_id
    WHERE skill.deleted_at IS NULL AND owner.deleted_at IS NULL AND (owner.user_id=$1 OR $2)";
const FILTER: &str = "
    AND ($3::integer IS NULL OR owner.id=$3)
    AND ($4::text = '' OR strpos(lower(skill.code || ' ' || skill.label), $4)>0)";
const PROJECTION: &str = r#"
    SELECT skill.id, skill.code, skill.label, skill.owner_agent_id, skill.revision,
         owner.first_name, owner.last_name,
         EXISTS (SELECT FROM public.agent_skills AS assignment
                 WHERE assignment.skill_id=skill.id AND assignment.agent_id=owner.id AND assignment.active IS TRUE) AS enabled,
         replace(to_char(coalesce(skill.updated_at,skill.created_at) AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z','Z') AS updated_at,
         (skill.learning_key IS NOT NULL) AS has_key, skill.learning_score, skill.learning_evidence_count,
         replace(to_char(skill.learning_last_evidence_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z','Z') AS last_evidence_at"#;

#[derive(Clone, Copy)]
pub struct Manager {
    user: i32,
    global: bool,
}

impl Manager {
    pub fn from_live_role(user: i32, codes: &[String]) -> Self {
        Self {
            user,
            global: codes.iter().any(|code| code == "AGENT_MANAGE_ALL"),
        }
    }

    async fn accepts_filter(
        self,
        connection: &mut PgConnection,
        owner: i32,
    ) -> Result<bool, Error> {
        if self.global {
            return Ok(true);
        }
        // A dialogue-visible Agent is a valid filter, but their private
        // packages still never enter the strict management projection.
        query_scalar(
            "SELECT EXISTS(SELECT FROM public.agents AS owner
            WHERE owner.id=$1 AND owner.deleted_at IS NULL AND (owner.user_id=$2 OR EXISTS (
                SELECT FROM public.agent_teams AS link JOIN public.agent_groups AS team
                    ON team.id=link.team_id AND team.deleted_at IS NULL
                JOIN public.team_users AS member ON member.team_id=team.id AND member.user_id=$2
                WHERE link.agent_id=owner.id
            )))",
        )
        .bind(owner)
        .bind(self.user)
        .fetch_one(connection)
        .await
    }
}

pub struct Page {
    pub owner: Option<i32>,
    pub search: String,
    pub offset: i64,
    pub limit: i64,
}

#[derive(Serialize)]
pub struct List {
    items: Vec<PersonalSkill>,
    total: i64,
}

#[derive(Serialize)]
pub struct Detail {
    skill: PersonalSkill,
    files: Vec<SkillFile>,
    learning_evidences: Vec<Evidence>,
}

#[derive(Serialize)]
struct PersonalSkill {
    id: i32,
    code: String,
    label: String,
    owner_agent_id: i32,
    owner_label: String,
    revision: i32,
    enabled: bool,
    available: bool,
    valid: bool,
    description: Option<String>,
    file_count: usize,
    updated_at: String,
    learning: Option<Learning>,
}

#[derive(Serialize)]
struct Learning {
    score: f64,
    evidence_count: i32,
    qualified: bool,
    last_evidence_at: Option<String>,
}

#[derive(Serialize)]
struct Evidence {
    id: String,
    source_ref: String,
    operation: String,
    polarity: String,
    weight: f64,
    confidence: f64,
    evidence_refs: Vec<String>,
    rationale: String,
    created_at: String,
}

#[derive(Serialize)]
pub struct Content {
    #[serde(flatten)]
    file: SkillContent,
    revision: i32,
}

struct RowMetadata {
    id: i32,
    code: String,
    label: String,
    owner: i32,
    owner_label: String,
    revision: i32,
    enabled: bool,
    updated_at: String,
    has_key: bool,
    score: f64,
    evidence_count: i32,
    last_evidence_at: Option<String>,
}

fn code(row: &PgRow) -> Result<String, Error> {
    let raw: String = row.try_get("code")?;
    crate::dbadmin::code(&raw)
        .map(str::to_owned)
        .ok_or_else(|| Error::Protocol("invalid personal Skill code".to_owned()))
}

fn metadata(row: PgRow) -> Result<RowMetadata, Error> {
    let label: &str = row.try_get("label")?;
    let first: &str = row.try_get("first_name")?;
    let last: &str = row.try_get("last_name")?;
    Ok(RowMetadata {
        id: row.try_get("id")?,
        code: code(&row)?,
        label: label.trim_matches(space).into(),
        owner: row.try_get("owner_agent_id")?,
        owner_label: format!("{first} {last}").trim_matches(space).into(),
        revision: row.try_get("revision")?,
        enabled: row.try_get("enabled")?,
        updated_at: row.try_get("updated_at")?,
        has_key: row.try_get("has_key")?,
        score: row.try_get("learning_score")?,
        evidence_count: row.try_get("learning_evidence_count")?,
        last_evidence_at: row.try_get("last_evidence_at")?,
    })
}

struct Policy {
    count: i32,
    score: f64,
}

impl Policy {
    async fn read(connection: &mut PgConnection) -> Result<Self, Error> {
        let rows = query(
            "SELECT name,value FROM public.params WHERE name IN
            ('SKILL_LEARNING_MIN_EVIDENCE','SKILL_LEARNING_ACTIVATION_SCORE')",
        )
        .fetch_all(connection)
        .await?;
        let mut policy = Self {
            count: 3,
            score: 0.75,
        };
        for row in rows {
            let Some(value) = row.try_get::<Option<&str>, _>("value")? else {
                continue;
            };
            let value = value
                .trim_matches(space)
                .replace('_', "")
                .parse::<f64>()
                .ok();
            match row.try_get::<&str, _>("name")? {
                "SKILL_LEARNING_MIN_EVIDENCE" => {
                    if let Some(value) =
                        value.filter(|value| (2.0..=100.0).contains(value) && value.fract() == 0.0)
                    {
                        policy.count = value as i32;
                    }
                }
                "SKILL_LEARNING_ACTIVATION_SCORE" => {
                    if let Some(value) = value.filter(|value| (0.5..=0.99).contains(value)) {
                        policy.score = value;
                    }
                }
                _ => {}
            }
        }
        Ok(policy)
    }
}

fn public(seed: &Bundled, row: RowMetadata, policy: &Policy) -> PersonalSkill {
    let inspection = inspect(seed, &row.code, Some(row.owner));
    PersonalSkill {
        id: row.id,
        code: row.code,
        label: row.label,
        owner_agent_id: row.owner,
        owner_label: row.owner_label,
        revision: row.revision,
        enabled: row.enabled,
        available: inspection.available,
        valid: inspection.valid,
        description: inspection.description,
        file_count: inspection.file_count,
        updated_at: row.updated_at,
        learning: (row.has_key || row.last_evidence_at.is_some()).then_some(Learning {
            score: row.score,
            evidence_count: row.evidence_count,
            last_evidence_at: row.last_evidence_at,
            qualified: !row.has_key
                || (row.evidence_count >= policy.count && row.score >= policy.score),
        }),
    }
}

pub async fn list(
    connection: &mut PgConnection,
    manager: Manager,
    page: Page,
) -> Result<Option<List>, Error> {
    if let Some(owner) = page.owner
        && !manager.accepts_filter(connection, owner).await?
    {
        return Ok(None);
    }
    let term = page.search.trim_matches(space).to_lowercase();
    let total: i64 = query_scalar(&format!("SELECT count(*) {SCOPE} {FILTER}"))
        .bind(manager.user)
        .bind(manager.global)
        .bind(page.owner)
        .bind(&term)
        .fetch_one(&mut *connection)
        .await?;
    if total == 0 || page.offset >= total {
        return Ok(Some(List {
            total,
            items: Vec::new(),
        }));
    }
    let rows = query::<Postgres>(&format!(
        "{PROJECTION} {SCOPE} {FILTER} ORDER BY skill.label,skill.id OFFSET $5 LIMIT $6"
    ))
    .bind(manager.user)
    .bind(manager.global)
    .bind(page.owner)
    .bind(term)
    .bind(page.offset)
    .bind(page.limit)
    .try_map(metadata)
    .fetch_all(&mut *connection)
    .await?;
    let seed = bundled()?;
    let policy = Policy::read(connection).await?;
    filesystem(move || {
        Some(List {
            total,
            items: rows
                .into_iter()
                .map(|row| public(seed, row, &policy))
                .collect(),
        })
    })
    .await
}

async fn evidences(connection: &mut PgConnection, skill: i32) -> Result<Vec<Evidence>, Error> {
    query::<Postgres>(r#"
        SELECT id::text, source_ref, operation, polarity, weight, confidence, evidence_refs::text, rationale,
            replace(to_char(created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z','Z') AS created_at
        FROM public.skill_learning_evidences WHERE skill_id=$1 ORDER BY created_at"#)
        .bind(skill)
        .try_map(|row| {
            let evidence_refs = serde_json::from_str(row.try_get("evidence_refs")?)
                .map_err(|_| Error::Protocol("invalid stored personal Skill evidence references".into()))?;
            Ok(Evidence { id: row.try_get("id")?, source_ref: row.try_get("source_ref")?, operation: row.try_get("operation")?,
                polarity: row.try_get("polarity")?, weight: row.try_get("weight")?, confidence: row.try_get("confidence")?,
                evidence_refs, rationale: row.try_get("rationale")?, created_at: row.try_get("created_at")? })
        }).fetch_all(connection).await
}

pub async fn detail(
    connection: &mut PgConnection,
    manager: Manager,
    id: i32,
) -> Result<Option<Detail>, Error> {
    let row = query::<Postgres>(&format!("{PROJECTION} {SCOPE} AND skill.id=$3"))
        .bind(manager.user)
        .bind(manager.global)
        .bind(id)
        .try_map(metadata)
        .fetch_optional(&mut *connection)
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let seed = bundled()?;
    let policy = Policy::read(connection).await?;
    let projected = filesystem(move || {
        let files = match package(seed, &row.code, Some(row.owner)) {
            Ok(root) => package_files(&root, true).ok()?,
            Err(ReadFault::NotFound(_)) => Vec::new(),
            Err(ReadFault::Invalid(_)) => return None,
        };
        Some((public(seed, row, &policy), files))
    })
    .await?;
    let Some((skill, files)) = projected else {
        return Ok(None);
    };
    let learning_evidences = evidences(connection, id).await?;
    Ok(Some(Detail {
        skill,
        files,
        learning_evidences,
    }))
}

pub struct LockedPreview {
    owner: i32,
    code: String,
    revision: i32,
}

pub async fn lock_preview(
    tx: &mut Transaction<'_, Postgres>,
    manager: Manager,
    id: i32,
) -> Result<Option<LockedPreview>, Error> {
    query::<Postgres>(&format!(
        "SELECT skill.owner_agent_id, skill.code, skill.revision {SCOPE} AND skill.id=$3 FOR UPDATE OF skill"
    )).bind(manager.user).bind(manager.global).bind(id).try_map(|row| {
        Ok(LockedPreview {owner: row.try_get("owner_agent_id")?, code: code(&row)?, revision: row.try_get("revision")?})
    }).fetch_optional(&mut **tx).await
}

pub async fn read_locked(
    tx: &mut Transaction<'_, Postgres>,
    manager: Manager,
    target: LockedPreview,
    path: String,
) -> Result<Result<Content, ReadFault>, Error> {
    let still_managed: bool = query_scalar(
        "SELECT EXISTS(SELECT FROM public.agents
        WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3))",
    )
    .bind(target.owner)
    .bind(manager.user)
    .bind(manager.global)
    .fetch_one(&mut **tx)
    .await?;
    if !still_managed {
        return Ok(Err(ReadFault::NotFound(MISSING.into())));
    }
    let seed = bundled()?;
    filesystem(move || {
        let mut file =
            preview(seed, &target.code, Some(target.owner), path).map_err(|error| match error {
                ReadFault::NotFound(_) => ReadFault::NotFound(MISSING.into()),
                other => other,
            })?;
        // The personal API measures the UTF-8 bytes of the projected text,
        // after universal newline normalization, unlike the generic preview.
        file.size = file.content.len() as u64;
        Ok(Content {
            file,
            revision: target.revision,
        })
    })
    .await
}
