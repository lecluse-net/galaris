//! Team catalogue writes and their existing transaction-owned side effects.

use std::{future::Future, pin::Pin};

use galaris_database::{Error, PgRow, Postgres, Row, Settings, Transaction, query, query_scalar};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{TeamInfo, summaries};

/// Application composition binds the cross-domain projection. It borrows the
/// Team transaction and must neither own the commit nor expose a result.
/// A member scopes a membership change; None archives the whole team's access.
pub type ProjectAccess =
    for<'a, 'db> fn(
        &'a mut Transaction<'db, Postgres>,
        &'a Settings,
        i32,
        Option<i32>,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

#[derive(Debug)]
pub enum Rejection {
    Database(Error),
    Projection(String),
    MissingTeam,
    MissingUser,
    MissingManager,
    InvalidManager,
    ManagerMustRemainMember,
    EmptyName,
}

impl From<Error> for Rejection {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

pub struct Fields {
    pub name: String,
    pub description: String,
    pub order: Option<i32>,
}

#[derive(Serialize)]
struct TeamState {
    id: i32,
    name: String,
    description: String,
    order: i32,
    manager_user_id: Option<i32>,
}

impl TeamState {
    fn from_row(row: PgRow) -> Result<Self, Error> {
        Ok(Self {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            description: row.try_get("description")?,
            order: row.try_get("order")?,
            manager_user_id: row.try_get("manager_user_id")?,
        })
    }
}

/// Take the same resource-sharing lock as the historical membership writer.
/// A writer that needs it must acquire it before locking account credentials.
pub async fn lock_sharing(tx: &mut Transaction<'_, Postgres>) -> Result<(), Error> {
    query("SELECT pg_catalog.pg_advisory_xact_lock(1195656264, 0)")
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn team(tx: &mut Transaction<'_, Postgres>, id: i64) -> Result<TeamState, Rejection> {
    let row = query(
        "SELECT id,name,description,\"order\",manager_user_id FROM public.agent_groups
                      WHERE id=$1::bigint AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Rejection::MissingTeam)?;
    Ok(TeamState::from_row(row)?)
}

async fn audit(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    action: &str,
    details: Value,
) -> Result<(), Error> {
    query(
        "INSERT INTO public.team_audit(action,details,created_by,updated_by) VALUES($1,$2,$3,$3)",
    )
    .bind(action)
    .bind(details)
    .bind(actor)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn name(value: &str) -> Result<&str, Rejection> {
    let value = value.trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}'));
    if value.is_empty() {
        return Err(Rejection::EmptyName);
    }
    Ok(value)
}

async fn summary(tx: &mut Transaction<'_, Postgres>, id: i32) -> Result<TeamInfo, Rejection> {
    summaries(tx, None, Some(id))
        .await?
        .pop()
        .ok_or(Rejection::MissingTeam)
}

/// Create a team and its mandatory manager membership as one publication.
/// The caller holds the sharing lock and live authorization through commit.
pub async fn create(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    actor: i32,
    fields: Fields,
    manager: i64,
    project: ProjectAccess,
) -> Result<TeamInfo, Rejection> {
    let label = name(&fields.name)?;
    let row = query("INSERT INTO public.agent_groups(name,description,\"order\",created_by,updated_by)
                      VALUES ($1,$2,coalesce($3,(SELECT coalesce(max(\"order\"), -1)+1 FROM public.agent_groups
                                                WHERE deleted_at IS NULL)),$4,$4)
                      RETURNING id,name,description,\"order\",manager_user_id")
        .bind(label).bind(fields.description).bind(fields.order).bind(actor).fetch_one(&mut **tx).await?;
    let mut created = TeamState::from_row(row)?;
    membership(tx, database, actor, &created, manager, true, project).await?;
    let manager = eligible_manager(tx, created.id, manager).await?;
    query("UPDATE public.agent_groups SET manager_user_id=$2,updated_at=now(),updated_by=$3 WHERE id=$1")
        .bind(created.id).bind(manager).bind(actor).execute(&mut **tx).await?;
    created.manager_user_id = Some(manager);
    audit(
        tx,
        actor,
        "team.save",
        json!({"before": null, "after": &created}),
    )
    .await?;
    summary(tx, created.id).await
}

/// Preserve explicit-vs-omitted manager semantics. The creation endpoint
/// inserts membership; this update may only select an existing eligible member.
pub async fn update(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    id: i64,
    fields: Fields,
    manager: Option<Option<i64>>,
) -> Result<TeamInfo, Rejection> {
    let label = name(&fields.name)?;
    let before = team(tx, id).await?;
    let manager = match manager {
        Some(Some(manager)) => Some(eligible_manager(tx, before.id, manager).await?),
        Some(None) => return Err(Rejection::MissingManager),
        None => before.manager_user_id,
    };
    let order = fields.order.unwrap_or(before.order);
    let row = query("UPDATE public.agent_groups SET name=$2,description=$3,\"order\"=$4,manager_user_id=$5,
                            updated_at=CASE WHEN (name,description,\"order\",manager_user_id,updated_by)
                                              IS DISTINCT FROM ($2,$3,$4,$5,$6) THEN now() ELSE updated_at END,
                            updated_by=$6
                      WHERE id=$1 RETURNING id,name,description,\"order\",manager_user_id")
        .bind(before.id).bind(label).bind(fields.description).bind(order).bind(manager).bind(actor)
        .fetch_one(&mut **tx).await?;
    let after = TeamState::from_row(row)?;
    audit(
        tx,
        actor,
        "team.save",
        json!({"before": &before, "after": &after}),
    )
    .await?;
    summary(tx, after.id).await
}

pub async fn assign_manager(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    id: i64,
    requested: i64,
) -> Result<(), Rejection> {
    let before = team(tx, id).await?;
    let manager = eligible_manager(tx, before.id, requested).await?;
    query("UPDATE public.agent_groups SET manager_user_id=$2,updated_at=now(),updated_by=$3 WHERE id=$1
           AND (manager_user_id IS DISTINCT FROM $2 OR updated_by IS DISTINCT FROM $3)")
        .bind(before.id).bind(manager).bind(actor).execute(&mut **tx).await?;
    if before.manager_user_id != Some(manager) {
        audit(
            tx,
            actor,
            "team.manager",
            json!({"team": before.id, "before": before.manager_user_id, "after": manager}),
        )
        .await?;
    }
    Ok(())
}

async fn eligible_manager(
    tx: &mut Transaction<'_, Postgres>,
    team: i32,
    candidate: i64,
) -> Result<i32, Rejection> {
    query_scalar(
        "SELECT human.id FROM public.team_users AS membership
                  JOIN public.users AS human ON human.id=membership.user_id
                  WHERE membership.team_id=$1 AND human.id=$2::bigint
                    AND (human.is_active OR human.invitation_pending)",
    )
    .bind(team)
    .bind(candidate)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Rejection::InvalidManager)
}

pub async fn set_membership(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    actor: i32,
    id: i64,
    user: i64,
    present: bool,
    project: ProjectAccess,
) -> Result<(), Rejection> {
    let team = team(tx, id).await?;
    membership(tx, database, actor, &team, user, present, project).await
}

/// Provision a newly created human under the caller's sharing lock. A
/// failure leaves every earlier membership, audit and projection uncommitted.
pub async fn initial_user_access(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    actor: i32,
    user: i32,
    teams: &[i64],
    managed: &[i64],
    project: ProjectAccess,
) -> Result<(), Rejection> {
    let mut seen = std::collections::BTreeSet::new();
    for &team in teams.iter().filter(|team| seen.insert(**team)) {
        set_membership(tx, database, actor, team, i64::from(user), true, project).await?;
    }
    seen.clear();
    for &team in managed.iter().filter(|team| seen.insert(**team)) {
        assign_manager(tx, actor, team, i64::from(user)).await?;
    }
    Ok(())
}

async fn membership(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    actor: i32,
    team: &TeamState,
    user: i64,
    present: bool,
    project: ProjectAccess,
) -> Result<(), Rejection> {
    if !present && team.manager_user_id.map(i64::from) == Some(user) {
        return Err(Rejection::ManagerMustRemainMember);
    }
    let user: i32 = query_scalar("SELECT id FROM public.users WHERE id=$1::bigint")
        .bind(user)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Rejection::MissingUser)?;
    let changed = query(if present {
        "INSERT INTO public.team_users(team_id,user_id) VALUES($1,$2) ON CONFLICT(team_id,user_id) DO NOTHING"
    } else {
        "DELETE FROM public.team_users WHERE team_id=$1 AND user_id=$2"
    }).bind(team.id).bind(user).execute(&mut **tx).await?.rows_affected() != 0;
    if changed {
        project(tx, database, team.id, Some(user))
            .await
            .map_err(Rejection::Projection)?;
    }
    audit(tx, actor, "team.human",
          json!({"team": team.id, "user": user, "before": if changed { !present } else { present }, "after": present})).await?;
    Ok(())
}

/// Reorder the live catalogue in the database's normal collation. As in the
/// historical writer, lock rows in ID order, not the current display order.
pub async fn move_team(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    id: i64,
    target: i64,
    after: bool,
) -> Result<(), Rejection> {
    let locked: Vec<i32> = query_scalar(
        "SELECT id FROM public.agent_groups WHERE deleted_at IS NULL ORDER BY id FOR UPDATE",
    )
    .fetch_all(&mut **tx)
    .await?;
    let (Ok(id), Ok(target)) = (i32::try_from(id), i32::try_from(target)) else {
        return Err(Rejection::MissingTeam);
    };
    if locked.binary_search(&id).is_err() || locked.binary_search(&target).is_err() {
        return Err(Rejection::MissingTeam);
    }
    if id == target {
        return Ok(());
    }
    let before: Vec<i32> = query_scalar(
        "SELECT id FROM public.agent_groups WHERE deleted_at IS NULL ORDER BY \"order\",name,id",
    )
    .fetch_all(&mut **tx)
    .await?;
    let mut desired: Vec<_> = before
        .iter()
        .copied()
        .filter(|value| *value != id)
        .collect();
    let position = desired
        .iter()
        .position(|value| *value == target)
        .ok_or(Rejection::MissingTeam)?;
    desired.insert(position + usize::from(after), id);
    if desired == before {
        return Ok(());
    }
    query(
        "UPDATE public.agent_groups AS team SET \"order\"=(desired.position-1)::integer,
                updated_at=now(),updated_by=$2
           FROM unnest($1::integer[]) WITH ORDINALITY AS desired(id,position)
          WHERE team.id=desired.id AND team.deleted_at IS NULL
            AND (team.\"order\" IS DISTINCT FROM (desired.position-1)::integer
                 OR team.updated_by IS DISTINCT FROM $2)",
    )
    .bind(&desired)
    .bind(actor)
    .execute(&mut **tx)
    .await?;
    audit(
        tx,
        actor,
        "team.reorder",
        json!({"before":before,"after":desired}),
    )
    .await?;
    Ok(())
}

/// Archive only the catalogue entry. Memberships and source grants are kept
/// so the transactional Document projection can retract every actual grant.
pub async fn archive(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    actor: i32,
    id: i64,
    project: ProjectAccess,
) -> Result<(), Rejection> {
    let before = team(tx, id).await?;
    audit(
        tx,
        actor,
        "team.delete",
        json!({"before":{
            "id":before.id,"name":before.name,"description":before.description,
            "order":before.order,"manager_user_id":before.manager_user_id,
            "human_count":0,"human_members":[],"manager":null,
        }}),
    )
    .await?;
    query(
        "UPDATE public.agent_groups SET deleted_at=now(),deleted_by=$2,updated_at=coalesce(updated_at,now())
          WHERE id=$1",
    )
    .bind(before.id)
    .bind(actor)
    .execute(&mut **tx)
    .await?;
    project(tx, database, before.id, None)
        .await
        .map_err(Rejection::Projection)?;
    Ok(())
}
