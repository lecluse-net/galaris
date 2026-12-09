use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgConnection};

use super::{service::Category, storage::Inspection};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum State {
    Default,
    Enabled,
    Disabled,
}

impl State {
    pub fn from_option(value: Option<bool>) -> Self {
        match value {
            Some(true) => Self::Enabled,
            Some(false) => Self::Disabled,
            None => Self::Default,
        }
    }

    pub fn value(self) -> Option<bool> {
        match self {
            Self::Default => None,
            Self::Enabled => Some(true),
            Self::Disabled => Some(false),
        }
    }
}

#[derive(FromRow)]
pub(super) struct Row {
    pub skill_id: i32,
    pub code: String,
    pub label: String,
    pub agent_id: i32,
    pub agent_code: String,
    pub agent_label: String,
    pub agent_driver: String,
    pub category_id: Option<i32>,
    pub category_label: Option<String>,
    pub enabled: bool,
    global_enabled: bool,
    category_active: Option<bool>,
    agent_active: Option<bool>,
    projected: bool,
}

#[derive(Serialize)]
pub(super) struct Public {
    skill_id: i32,
    code: String,
    label: String,
    agent_id: i32,
    agent_code: String,
    agent_label: String,
    agent_driver: String,
    category_id: Option<i32>,
    category_label: Option<String>,
    available: bool,
    valid: bool,
    description: Option<String>,
    enabled: bool,
    global_state: State,
    category_state: State,
    agent_state: State,
    effective: bool,
}

fn enabled(suspended: bool, global: bool, category: Option<bool>, agent: Option<bool>) -> bool {
    !suspended && agent.or(category).unwrap_or(global)
}

impl Row {
    fn configured(&self) -> bool {
        enabled(
            !self.enabled,
            self.global_enabled,
            self.category_active,
            self.agent_active,
        )
    }

    pub fn describe(self, inspection: &Inspection) -> Public {
        let effective = self.configured() && inspection.available && inspection.valid;
        Public {
            skill_id: self.skill_id,
            code: self.code,
            label: self.label,
            agent_id: self.agent_id,
            agent_code: self.agent_code,
            agent_label: self.agent_label,
            agent_driver: self.agent_driver,
            category_id: self.category_id,
            category_label: self.category_label,
            available: inspection.available,
            valid: inspection.valid,
            description: inspection.description.clone(),
            enabled: self.enabled,
            global_state: State::from_option(Some(self.global_enabled)),
            category_state: State::from_option(self.category_active),
            agent_state: State::from_option(self.agent_active),
            effective,
        }
    }
}

#[derive(Deserialize, Default)]
pub(super) struct Filters {
    pub agent_id: Option<i32>,
    pub skill_id: Option<i32>,
    pub category_id: Option<i32>,
}

pub(super) async fn matrix(
    db: &mut PgConnection,
    filters: &Filters,
    user: i32,
    global: bool,
) -> Result<Vec<Row>, sqlx::Error> {
    sqlx::query_as(
        "SELECT s.id AS skill_id,s.code,s.label,a.id AS agent_id,a.code AS agent_code,
          btrim(a.first_name || ' ' || a.last_name) AS agent_label,a.agent_driver,
          c.id AS category_id,c.label AS category_label,s.enabled,s.global_enabled,
          ac.active AS category_active, ag.active AS agent_active,
          EXISTS(SELECT 1 FROM public.agent_harnesses h WHERE h.agent_id=a.id
                 AND h.provider_code IN ('hermes','codex','deepseek_harness')
                 AND h.lifecycle_status<>'deprovisioning') AS projected
         FROM public.skills s
         CROSS JOIN public.agents a
         LEFT JOIN public.skill_categories c ON c.id=s.category_id AND c.deleted_at IS NULL
         LEFT JOIN public.agent_skills ag ON ag.skill_id=s.id AND ag.agent_id=a.id
         LEFT JOIN public.agent_skill_categories ac ON ac.category_id=c.id AND ac.agent_id=a.id
         WHERE s.owner_agent_id IS NULL AND s.deleted_at IS NULL
           AND a.deleted_at IS NULL AND a.agent_driver=ANY($6)
           AND ($1::integer IS NULL OR a.id=$1) AND ($2::integer IS NULL OR s.id=$2)
           AND ($3::integer IS NULL OR c.id=$3) AND ($4 OR a.user_id=$5)
         ORDER BY s.label,s.code,a.first_name,a.last_name,a.id",
    )
    .bind(filters.agent_id)
    .bind(filters.skill_id)
    .bind(filters.category_id)
    .bind(global)
    .bind(user)
    .bind(super::service::REGISTERED_DRIVERS)
    .fetch_all(db)
    .await
}

pub(super) fn touched(rows: &[Row]) -> BTreeMap<(i32, i32), bool> {
    rows.iter()
        .filter(|row| row.projected)
        .map(|row| ((row.skill_id, row.agent_id), row.configured()))
        .collect()
}

pub(super) fn changed(before: BTreeMap<(i32, i32), bool>, after: &[Row]) -> Vec<i32> {
    after
        .iter()
        .filter(|row| {
            before
                .get(&(row.skill_id, row.agent_id))
                .is_some_and(|previous| *previous != row.configured())
        })
        .map(|row| row.agent_id)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

pub(super) enum Assignment {
    Skill(i32),
    Category(i32),
}

pub(super) async fn assign(
    db: &mut PgConnection,
    target: Assignment,
    agent: i32,
    state: State,
) -> Result<(), sqlx::Error> {
    let (query, target_id) = match target {
        Assignment::Skill(skill) => (
            "INSERT INTO public.agent_skills (agent_id,skill_id,active) VALUES($1,$2,$3)
             ON CONFLICT(agent_id,skill_id) DO UPDATE SET active=EXCLUDED.active", skill),
        Assignment::Category(category) => (
            "INSERT INTO public.agent_skill_categories (agent_id,category_id,active) VALUES($1,$2,$3)
             ON CONFLICT(agent_id,category_id) DO UPDATE SET active=EXCLUDED.active", category),
    };
    sqlx::query(query)
        .bind(agent)
        .bind(target_id)
        .bind(state.value())
        .execute(db)
        .await?;
    Ok(())
}

pub(super) async fn change_global(
    db: &mut PgConnection,
    skill: i32,
    enabled: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE public.skills SET global_enabled=$2 WHERE id=$1")
        .bind(skill)
        .bind(enabled)
        .execute(db)
        .await?;
    Ok(())
}

pub(super) async fn agent_in_scope(
    db: &mut PgConnection,
    agent: i32,
    user: i32,
    global: bool,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT agent_driver FROM public.agents WHERE id=$1 AND ($2 OR user_id=$3)
                        AND deleted_at IS NULL FOR SHARE",
    )
    .bind(agent)
    .bind(global)
    .bind(user)
    .fetch_optional(db)
    .await
}

pub(super) async fn set_category(
    db: &mut PgConnection,
    skill: i32,
    category: Option<i32>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE public.skills SET category_id=$2 WHERE id=$1")
        .bind(skill)
        .bind(category)
        .execute(db)
        .await?;
    Ok(())
}

pub(super) async fn existing_category(
    db: &mut PgConnection,
    label: &str,
) -> Result<Option<(i32, bool)>, sqlx::Error> {
    sqlx::query_as("SELECT id,(deleted_at IS NULL) FROM public.skill_categories
                   WHERE lower(label)=lower($1) ORDER BY deleted_at NULLS FIRST,id LIMIT 1 FOR UPDATE")
        .bind(label).fetch_optional(db).await
}

pub(super) async fn change_category(
    db: &mut PgConnection,
    id: Option<i32>,
    label: &str,
    actor: i32,
) -> Result<Category, sqlx::Error> {
    let category: i32 =
        match id {
            Some(id) => {
                sqlx::query_scalar(
                    "UPDATE public.skill_categories SET label=$2,updated_at=now(),
                        updated_by=$3,deleted_at=NULL,deleted_by=NULL WHERE id=$1 RETURNING id",
                )
                .bind(id)
                .bind(label)
                .bind(actor)
                .fetch_one(&mut *db)
                .await?
            }
            None => sqlx::query_scalar(
                "INSERT INTO public.skill_categories (label,created_by) VALUES($1,$2) RETURNING id",
            )
            .bind(label)
            .bind(actor)
            .fetch_one(&mut *db)
            .await?,
        };
    super::service::categories(db, Some(category))
        .await?
        .into_iter()
        .next()
        .ok_or(sqlx::Error::RowNotFound)
}

pub(super) async fn remove_category(
    db: &mut PgConnection,
    id: i32,
    actor: i32,
) -> Result<Vec<i32>, sqlx::Error> {
    let mut affected: Vec<i32> = sqlx::query_scalar("UPDATE public.skills SET category_id=NULL WHERE category_id=$1 AND deleted_at IS NULL RETURNING id")
        .bind(id).fetch_all(&mut *db).await?;
    affected.sort_unstable();
    sqlx::query("DELETE FROM public.agent_skill_categories WHERE category_id=$1")
        .bind(id)
        .execute(&mut *db)
        .await?;
    sqlx::query("UPDATE public.skill_categories SET deleted_at=now(),deleted_by=$2 WHERE id=$1")
        .bind(id)
        .bind(actor)
        .execute(db)
        .await?;
    Ok(affected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_suspension_precedes_specific_override_and_category() {
        assert!(enabled(false, false, Some(false), Some(true)));
        assert!(!enabled(true, true, Some(true), Some(true)));
        assert!(!enabled(false, true, Some(false), None));
        assert!(enabled(false, false, Some(true), None));
        assert!(enabled(false, true, None, None));
        assert!(!enabled(false, false, None, None));
    }
}
