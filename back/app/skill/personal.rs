use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use super::storage::{Entry, Library};

const PERSONAL_SELECT: &str = "SELECT s.id,s.code,s.label,s.revision,s.owner_agent_id,
                        btrim(a.first_name || ' ' || a.last_name) AS owner_label,
                        COALESCE(o.active,false) AS enabled,
                        COALESCE(s.updated_at,s.created_at) AS updated_at,
                        s.learning_key IS NOT NULL AS learned,s.learning_evidence_count,
                        s.learning_score,s.learning_last_evidence_at
                 FROM public.skills s
                 JOIN public.agents a ON a.id=s.owner_agent_id AND a.deleted_at IS NULL
                 LEFT JOIN public.agent_skills o ON o.skill_id=s.id AND o.agent_id=a.id
                 WHERE s.deleted_at IS NULL AND ($1 OR a.user_id=$2)";

#[derive(FromRow)]
pub(super) struct Row {
    pub id: i32,
    pub code: String,
    pub label: String,
    pub revision: i32,
    pub owner_agent_id: i32,
    pub owner_label: String,
    pub enabled: bool,
    pub updated_at: DateTime<Utc>,
    learned: bool,
    learning_evidence_count: i32,
    learning_score: f64,
    learning_last_evidence_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
pub(super) struct Public {
    id: i32,
    code: String,
    label: String,
    revision: i32,
    owner_agent_id: i32,
    owner_label: String,
    enabled: bool,
    available: bool,
    valid: bool,
    description: Option<String>,
    file_count: usize,
    updated_at: DateTime<Utc>,
    learning: Option<Learning>,
}

#[derive(Serialize)]
struct Learning {
    score: f64,
    evidence_count: i32,
    qualified: bool,
    last_evidence_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
pub(super) struct Page {
    pub items: Vec<Public>,
    pub total: i64,
}

#[derive(FromRow, Serialize)]
pub(super) struct Evidence {
    id: Uuid,
    source_ref: String,
    operation: String,
    polarity: String,
    weight: f64,
    confidence: f64,
    evidence_refs: Value,
    rationale: String,
    created_at: DateTime<Utc>,
}

#[derive(Serialize)]
pub(super) struct Detail {
    pub skill: Public,
    pub files: Vec<Entry>,
    pub learning_evidences: Vec<Evidence>,
}

#[derive(Serialize)]
pub(super) struct Reference {
    id: i32,
    code: String,
    owner_agent_id: i32,
    revision: i32,
    kind: &'static str,
    uri: String,
}

#[derive(Clone, Copy)]
pub(super) struct Thresholds {
    pub evidence: i32,
    pub score: f64,
    pub max_active: i64,
}

pub(super) async fn thresholds(db: &mut PgConnection) -> Result<Thresholds, sqlx::Error> {
    let rows = crate::core::params::stored_values_in(
        db,
        &[
            "SKILL_LEARNING_MIN_EVIDENCE",
            "SKILL_LEARNING_ACTIVATION_SCORE",
            "SKILL_LEARNING_MAX_ACTIVE",
        ],
    )
    .await?;
    let mut settings = Thresholds {
        evidence: 3,
        score: 0.75,
        max_active: 20,
    };
    for (name, value) in rows {
        let value = value.as_deref().map(str::trim).unwrap_or_default();
        match name.as_str() {
            "SKILL_LEARNING_MIN_EVIDENCE" => {
                if let Ok(value) = value.parse::<i32>()
                    && (2..=100).contains(&value)
                {
                    settings.evidence = value;
                }
            }
            "SKILL_LEARNING_ACTIVATION_SCORE" => {
                if let Ok(value) = value.parse::<f64>()
                    && (0.5..=0.99).contains(&value)
                {
                    settings.score = value;
                }
            }
            "SKILL_LEARNING_MAX_ACTIVE" => {
                if let Ok(value) = value.parse::<i64>()
                    && (1..=100).contains(&value)
                {
                    settings.max_active = value;
                }
            }
            _ => {}
        }
    }
    Ok(settings)
}

impl Row {
    pub fn inspect(self, library: &Library, limits: Thresholds) -> Public {
        let source = library.inspect(&self.code, Some(self.owner_agent_id));
        Public {
            learning: (self.learned || self.learning_last_evidence_at.is_some()).then_some(
                Learning {
                    score: self.learning_score,
                    evidence_count: self.learning_evidence_count,
                    qualified: !self.learned
                        || (self.learning_evidence_count >= limits.evidence
                            && self.learning_score >= limits.score),
                    last_evidence_at: self.learning_last_evidence_at,
                },
            ),
            id: self.id,
            code: self.code,
            label: self.label,
            revision: self.revision,
            owner_agent_id: self.owner_agent_id,
            owner_label: self.owner_label,
            enabled: self.enabled,
            updated_at: self.updated_at,
            available: source.available,
            valid: source.valid,
            description: source.description,
            file_count: source.file_count,
        }
    }

    pub fn reference(self, revision: i32) -> Reference {
        Reference {
            id: self.id,
            uri: format!(
                "galaris://skill/personnal/{}/{}/",
                self.owner_agent_id, self.code
            ),
            code: self.code,
            owner_agent_id: self.owner_agent_id,
            revision,
            kind: "personal",
        }
    }
}

pub(super) struct Scope {
    pub user: i32,
    pub global: bool,
}

pub(super) async fn list(
    db: &mut PgConnection,
    scope: &Scope,
    owner: Option<i32>,
    term: &str,
    page_size: i64,
    offset: i64,
) -> Result<(Vec<Row>, i64), sqlx::Error> {
    let select = format!(
        "{PERSONAL_SELECT} AND ($3::integer IS NULL OR a.id=$3)
                          AND strpos(lower(s.code || ' ' || s.label),$4)>0"
    );
    let total = sqlx::query_scalar(&format!("SELECT count(*) FROM ({select}) AS candidates"))
        .bind(scope.global)
        .bind(scope.user)
        .bind(owner)
        .bind(term)
        .fetch_one(&mut *db)
        .await?;
    let rows = sqlx::query_as(&format!(
        "{select} ORDER BY s.label,s.id LIMIT $5 OFFSET $6"
    ))
    .bind(scope.global)
    .bind(scope.user)
    .bind(owner)
    .bind(term)
    .bind(page_size)
    .bind(offset)
    .fetch_all(db)
    .await?;
    Ok((rows, total))
}

pub(super) async fn detail(
    db: &mut PgConnection,
    scope: &Scope,
    id: i32,
    lock: bool,
) -> Result<Option<Row>, sqlx::Error> {
    if lock {
        // Same order as the owner budget in Python. Repeat the scoped query after
        // acquiring that identity so a concurrent reassignment cannot carry over.
        let owner: Option<i32> = sqlx::query_scalar(
            "SELECT a.id FROM public.agents a
            JOIN public.skills s ON s.owner_agent_id=a.id
            WHERE s.id=$1 AND s.deleted_at IS NULL AND a.deleted_at IS NULL AND ($2 OR a.user_id=$3)
            FOR UPDATE OF a",
        )
        .bind(id)
        .bind(scope.global)
        .bind(scope.user)
        .fetch_optional(&mut *db)
        .await?;
        let Some(owner) = owner else {
            return Ok(None);
        };
        return sqlx::query_as(&format!(
            "{PERSONAL_SELECT} AND s.id=$3 AND a.id=$4 FOR UPDATE OF s"
        ))
        .bind(scope.global)
        .bind(scope.user)
        .bind(id)
        .bind(owner)
        .fetch_optional(db)
        .await;
    }
    sqlx::query_as(&format!("{PERSONAL_SELECT} AND s.id=$3"))
        .bind(scope.global)
        .bind(scope.user)
        .bind(id)
        .fetch_optional(db)
        .await
}

pub(super) async fn evidence(db: &mut PgConnection, id: i32) -> Result<Vec<Evidence>, sqlx::Error> {
    sqlx::query_as("SELECT id,source_ref,operation,polarity,weight,confidence,evidence_refs,rationale,created_at
                    FROM public.skill_learning_evidences WHERE skill_id=$1 ORDER BY created_at,id")
        .bind(id).fetch_all(db).await
}

pub(super) async fn sibling_codes(
    db: &mut PgConnection,
    record: &Row,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT code FROM public.skills WHERE deleted_at IS NULL AND owner_agent_id=$1 AND id<>$2",
    )
    .bind(record.owner_agent_id)
    .bind(record.id)
    .fetch_all(db)
    .await
}

pub(super) async fn update(
    db: &mut PgConnection,
    row: &Row,
    label: Option<&str>,
    enabled: Option<bool>,
    removed: bool,
    actor: i32,
) -> Result<i32, sqlx::Error> {
    if let Some(enabled) = enabled {
        sqlx::query(
            "INSERT INTO public.agent_skills (agent_id,skill_id,active) VALUES($1,$2,$3)
                     ON CONFLICT(agent_id,skill_id) DO UPDATE SET active=EXCLUDED.active
                     WHERE agent_skills.active IS DISTINCT FROM EXCLUDED.active",
        )
        .bind(row.owner_agent_id)
        .bind(row.id)
        .bind(enabled)
        .execute(&mut *db)
        .await?;
    }
    if removed {
        sqlx::query("DELETE FROM public.agent_skills WHERE skill_id=$1")
            .bind(row.id)
            .execute(&mut *db)
            .await?;
    }
    sqlx::query_scalar(
        "UPDATE public.skills SET revision=revision+1,label=COALESCE($2,label),
                        updated_at=now(),updated_by=$4,deleted_at=CASE WHEN $3 THEN now() END,
                        deleted_by=CASE WHEN $3 THEN $4 END WHERE id=$1 RETURNING revision",
    )
    .bind(row.id)
    .bind(label)
    .bind(removed)
    .bind(actor)
    .fetch_one(db)
    .await
}
