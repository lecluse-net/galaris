//! Generic Skill authorization for a human's current Agent-management scope.

use std::{collections::HashMap, future::Future, pin::Pin};

use galaris_database::{Error, PgConnection, PgRow, Postgres, Row, query, query_scalar};
use serde::Serialize;

use super::{bundled, filesystem, inspect, space};

#[derive(Clone, Copy)]
pub struct Scope {
    pub user: i32,
    pub global: bool,
}

#[derive(Default)]
pub struct Filter {
    pub agent: Option<i64>,
    pub skill: Option<i64>,
    pub category: Option<i64>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Default,
    Enabled,
    Disabled,
}

impl State {
    fn active(self) -> Option<bool> {
        match self {
            Self::Default => None,
            Self::Enabled => Some(true),
            Self::Disabled => Some(false),
        }
    }

    fn from_active(active: Option<bool>) -> Self {
        match active {
            None => Self::Default,
            Some(true) => Self::Enabled,
            Some(false) => Self::Disabled,
        }
    }
}

pub enum Fault {
    AgentNotManaged,
    AgentIncompatible(i64),
    SkillNotFound,
}

pub type AffectedRuntime =
    for<'a> fn(
        &'a mut PgConnection,
        i32,
    ) -> Pin<Box<dyn Future<Output = Result<bool, Error>> + Send + 'a>>;

pub async fn lock_catalogue(db: &mut PgConnection) -> Result<(), Error> {
    let key = crate::dbadmin::learning_lock().map_err(Error::Protocol)?;
    query("SELECT pg_catalog.pg_advisory_xact_lock($1)")
        .bind(key)
        .execute(db)
        .await?;
    Ok(())
}

async fn require_agent(
    db: &mut PgConnection,
    scope: Scope,
    id: i64,
    lock: bool,
) -> Result<Result<i32, Fault>, Error> {
    const AGENT: &str = "SELECT id,agent_driver FROM public.agents
                         WHERE id=$1::bigint AND deleted_at IS NULL AND (user_id=$2 OR $3)";
    let sql = if lock {
        format!("{AGENT} FOR SHARE")
    } else {
        AGENT.to_owned()
    };
    let row = query(&sql)
        .bind(id)
        .bind(scope.user)
        .bind(scope.global)
        .fetch_optional(db)
        .await?;
    let Some(row) = row else {
        return Ok(Err(if scope.global {
            Fault::AgentIncompatible(id)
        } else {
            Fault::AgentNotManaged
        }));
    };
    let driver: &str = row.try_get("agent_driver")?;
    if !bundled()?.drivers.iter().any(|allowed| allowed == driver) {
        return Ok(Err(Fault::AgentIncompatible(id)));
    }
    Ok(Ok(row.try_get("id")?))
}

async fn require_skill(db: &mut PgConnection, id: i64, lock: bool) -> Result<Option<i32>, Error> {
    const SKILL: &str = "SELECT id FROM public.skills
                         WHERE id=$1::bigint AND owner_agent_id IS NULL AND deleted_at IS NULL";
    let sql = if lock {
        format!("{SKILL} FOR SHARE")
    } else {
        SKILL.to_owned()
    };
    query_scalar(&sql).bind(id).fetch_optional(db).await
}

#[derive(Serialize)]
struct Policy {
    skill_id: i32,
    code: String,
    label: String,
    agent_id: i32,
    agent_code: String,
    agent_label: String,
    agent_driver: String,
    category_id: Option<i32>,
    category_label: Option<String>,
    enabled: bool,
    global_state: State,
    category_state: State,
    agent_state: State,
    #[serde(skip)]
    configured: bool,
}

impl Policy {
    fn from_row(row: PgRow) -> Result<Self, Error> {
        let code: &str = row.try_get("code")?;
        let code = crate::dbadmin::code(code)
            .ok_or_else(|| Error::Protocol("invalid generic Skill code".into()))?;
        let direct: Option<bool> = row.try_get("direct")?;
        let category: Option<bool> = row.try_get("inherited_category")?;
        let global: bool = row.try_get("global_enabled")?;
        let enabled: bool = row.try_get("enabled")?;
        let first: &str = row.try_get("first_name")?;
        let last: &str = row.try_get("last_name")?;
        Ok(Self {
            skill_id: row.try_get("skill_id")?,
            code: code.to_owned(),
            label: row.try_get("label")?,
            agent_id: row.try_get("agent_id")?,
            agent_code: row.try_get("agent_code")?,
            agent_label: format!("{first} {last}").trim_matches(space).to_owned(),
            agent_driver: row.try_get("agent_driver")?,
            category_id: row.try_get("category_id")?,
            category_label: row.try_get("category_label")?,
            enabled,
            global_state: State::from_active(Some(global)),
            category_state: State::from_active(category),
            agent_state: State::from_active(direct),
            configured: enabled && direct.or(category).unwrap_or(global),
        })
    }
}

#[derive(Serialize)]
pub struct Authorization {
    #[serde(flatten)]
    policy: Policy,
    available: bool,
    valid: bool,
    description: Option<String>,
    effective: bool,
}

#[derive(Serialize)]
pub struct Matrix {
    authorizations: Vec<Authorization>,
}

pub struct Updated {
    policy: Policy,
    affected: Vec<i32>,
}

#[derive(Serialize)]
pub struct Receipt {
    #[serde(flatten)]
    authorization: Authorization,
    affected_agent_ids: Vec<i32>,
}

impl Updated {
    /// Filesystem inspection is the same bounded, read-only view as the
    /// browser catalogue. Like FastAPI, perform it after the writer commits.
    pub async fn receipt(self) -> Result<Receipt, Error> {
        let seed = bundled()?;
        filesystem(move || {
            let inspection = inspect(seed, &self.policy.code, None);
            Receipt {
                authorization: authorize(self.policy, &inspection),
                affected_agent_ids: self.affected,
            }
        })
        .await
    }
}

fn authorize(policy: Policy, inspection: &super::Inspection) -> Authorization {
    Authorization {
        effective: policy.configured && inspection.available && inspection.valid,
        policy,
        available: inspection.available,
        valid: inspection.valid,
        description: inspection.description.clone(),
    }
}

async fn policies(
    db: &mut PgConnection,
    scope: Scope,
    filter: Filter,
) -> Result<Vec<Policy>, Error> {
    query::<Postgres>(
        "SELECT s.id AS skill_id,s.code,s.label,s.category_id,c.label AS category_label,
                s.enabled,s.global_enabled,a.id AS agent_id,a.code AS agent_code,
                a.agent_driver,a.first_name,a.last_name,d.active AS direct,t.active AS inherited_category
         FROM public.skills s
         CROSS JOIN public.agents a
         LEFT JOIN public.skill_categories c ON c.id=s.category_id AND c.deleted_at IS NULL
         LEFT JOIN public.agent_skills d ON d.skill_id=s.id AND d.agent_id=a.id
         LEFT JOIN public.agent_skill_categories t ON t.category_id=c.id AND t.agent_id=a.id
         WHERE s.owner_agent_id IS NULL AND s.deleted_at IS NULL
           AND a.deleted_at IS NULL AND (a.user_id=$1 OR $2) AND a.agent_driver=ANY($3::text[])
           AND ($4::bigint IS NULL OR a.id=$4) AND ($5::bigint IS NULL OR s.id=$5)
           AND ($6::bigint IS NULL OR c.id=$6)
         ORDER BY s.label,s.code,a.first_name,a.last_name,a.id",
    )
    .bind(scope.user)
    .bind(scope.global)
    .bind(&bundled()?.drivers)
    .bind(filter.agent)
    .bind(filter.skill)
    .bind(filter.category)
    .try_map(Policy::from_row)
    .fetch_all(db)
    .await
}

pub async fn list(
    db: &mut PgConnection,
    scope: Scope,
    filter: Filter,
) -> Result<Result<Matrix, Fault>, Error> {
    if let Some(id) = filter.agent
        && let Err(fault) = require_agent(db, scope, id, false).await?
    {
        return Ok(Err(fault));
    }
    if let Some(id) = filter.skill
        && require_skill(db, id, false).await?.is_none()
    {
        return Ok(Err(Fault::SkillNotFound));
    }
    if let Some(id) = filter.category {
        let exists: bool = query_scalar(
            "SELECT EXISTS(SELECT FROM public.skill_categories WHERE id=$1::bigint AND deleted_at IS NULL)",
        ).bind(id).fetch_one(&mut *db).await?;
        if !exists {
            return Ok(Err(Fault::SkillNotFound));
        }
    }
    let rows = policies(db, scope, filter).await?;
    let seed = bundled()?;
    let matrix = filesystem(move || {
        let mut packages = HashMap::new();
        let authorizations = rows
            .into_iter()
            .map(|policy| {
                let inspection = packages
                    .entry(policy.code.clone())
                    .or_insert_with(|| inspect(seed, &policy.code, None));
                authorize(policy, inspection)
            })
            .collect();
        Matrix { authorizations }
    })
    .await?;
    Ok(Ok(matrix))
}

/// Caller holds catalogue and live credential/role fences. Lock the Agent
/// before Skill rows to coexist with Agent initialization, and only write a
/// single generic assignment. Existing system package contents/flags stay intact.
pub async fn set_agent(
    db: &mut PgConnection,
    scope: Scope,
    skill: i64,
    agent: i64,
    state: State,
    affected: AffectedRuntime,
) -> Result<Result<Updated, Fault>, Error> {
    let agent = match require_agent(db, scope, agent, true).await? {
        Ok(agent) => agent,
        Err(fault) => return Ok(Err(fault)),
    };
    let Some(skill) = require_skill(db, skill, true).await? else {
        return Ok(Err(Fault::SkillNotFound));
    };
    query(
        "INSERT INTO public.agent_skills AS saved(agent_id,skill_id,active) VALUES ($1,$2,$3)
         ON CONFLICT(agent_id,skill_id) DO UPDATE SET active=excluded.active
         WHERE saved.active IS DISTINCT FROM excluded.active",
    )
    .bind(agent)
    .bind(skill)
    .bind(state.active())
    .execute(&mut *db)
    .await?;
    let policy = policies(
        db,
        scope,
        Filter {
            agent: Some(i64::from(agent)),
            skill: Some(i64::from(skill)),
            category: None,
        },
    )
    .await?
    .pop()
    .ok_or_else(|| {
        Error::Protocol("Skill authorization disappeared under its write fence".into())
    })?;
    let affected = if affected(db, agent).await? {
        vec![agent]
    } else {
        Vec::new()
    };
    Ok(Ok(Updated { policy, affected }))
}
