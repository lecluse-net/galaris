use axum::{
    Extension, Json,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
};
use serde::{Deserialize, Deserializer};
use serde_json::json;
use sqlx::PgConnection;

use crate::core::{
    http::{ApiError, AppState},
    user::LocalizedAccount,
};

use super::user_memberships::{
    EDIT, Projection, Summary, TeamFields, audit, begin, invalid, set_membership, summaries,
    validate_manager,
};

#[derive(Deserialize)]
pub(super) struct TeamWrite {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default, deserialize_with = "provided")]
    order: Option<i32>,
    #[serde(default, deserialize_with = "provided")]
    manager_user_id: Option<Option<i32>>,
}

// Set fields keep their distinction from an omitted field even when null is
// valid JSON. For order, T=i32 means an explicit null is rejected.
fn provided<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    input: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(input).map(Some)
}

impl TeamWrite {
    fn name(&self) -> Result<&str, ApiError> {
        let name = self.name.trim();
        if name.is_empty() || self.name.chars().count() > 255 || name.contains('\0') {
            return Err(invalid(
                "Team name is required and must be at most 255 characters",
            ));
        }
        if self.description.chars().count() > 4000 || self.description.contains('\0') {
            return Err(invalid("Team description must be at most 4000 characters"));
        }
        Ok(name)
    }

    fn manager(&self) -> Result<i32, ApiError> {
        self.manager_user_id
            .flatten()
            .filter(|&id| id > 0)
            .ok_or_else(|| invalid("Choose a team manager"))
    }
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Team not found")
}

async fn lock_team(db: &mut PgConnection, team: i32) -> Result<TeamFields, ApiError> {
    sqlx::query_as(
        "SELECT id,name,description,\"order\",manager_user_id FROM public.agent_groups
         WHERE id=$1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(team)
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)
}

async fn summary(db: &mut PgConnection, team: i32) -> Result<Summary, ApiError> {
    summaries(db, None, Some(team))
        .await?
        .pop()
        .ok_or_else(not_found)
}

pub(super) async fn create_team(
    State(state): State<AppState>,
    Extension(project): Extension<Projection>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    body: Result<Json<TeamWrite>, JsonRejection>,
) -> Result<(StatusCode, Json<Summary>), ApiError> {
    let Json(body) = body.map_err(|_| invalid("Invalid team request"))?;
    let name = body.name()?;
    let manager = body.manager()?;
    let mut tx = begin(&state.pool, &actor, &headers, EDIT, true).await?;
    let eligible = sqlx::query_scalar::<_, bool>(
        "SELECT is_active OR invitation_pending FROM public.users WHERE id=$1",
    )
    .bind(manager)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| invalid("User not found"))?;
    if !eligible {
        return Err(invalid(
            "The team manager must be an active or invited human member of this team",
        ));
    }
    let order = match body.order {
        Some(order) => order,
        None => sqlx::query_scalar::<_, i32>(
            "SELECT coalesce(max(\"order\"),-1) FROM public.agent_groups WHERE deleted_at IS NULL",
        )
        .fetch_one(&mut *tx)
        .await?
        .checked_add(1)
        .ok_or_else(|| invalid("Team order exceeds the supported range"))?,
    };
    let actor = actor.user.id;
    let team = sqlx::query_scalar::<_, i32>(
        "INSERT INTO public.agent_groups (name,description,\"order\",created_by,updated_by)
         VALUES($1,$2,$3,$4,$4) RETURNING id",
    )
    .bind(name)
    .bind(&body.description)
    .bind(order)
    .bind(actor)
    .fetch_one(&mut *tx)
    .await?;
    // The manager and initial membership must be created or rolled back together.
    set_membership(&mut tx, actor, team, manager, true).await?;
    sqlx::query("UPDATE public.agent_groups SET manager_user_id=$2,updated_at=now() WHERE id=$1")
        .bind(team)
        .bind(manager)
        .execute(&mut *tx)
        .await?;
    (project.0)(&mut tx, team, Some(manager)).await?;
    let after = summary(&mut tx, team).await?;
    audit(
        &mut tx,
        actor,
        "team.save",
        json!({"before":null,"after":after.fields}),
    )
    .await?;
    use crate::core::events::{self, Fact};
    events::commit(tx, vec![Fact::TeamCreated, Fact::TeamUserJoined]).await?;
    Ok((StatusCode::CREATED, Json(after)))
}

pub(super) async fn update_team(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(team): Path<i32>,
    body: Result<Json<TeamWrite>, JsonRejection>,
) -> Result<Json<Summary>, ApiError> {
    let Json(body) = body.map_err(|_| invalid("Invalid team request"))?;
    let name = body.name()?;
    let changes_manager = body.manager_user_id.is_some();
    let mut tx = begin(&state.pool, &actor, &headers, EDIT, changes_manager).await?;
    let before = lock_team(&mut tx, team).await?;
    let manager = if changes_manager {
        let manager = body.manager()?;
        validate_manager(&mut tx, team, manager).await?;
        Some(manager)
    } else {
        before.manager_user_id
    };
    let update = sqlx::query(
        "UPDATE public.agent_groups SET name=$2,description=$3,\"order\"=coalesce($4,\"order\"),
            manager_user_id=$5,updated_by=$6,updated_at=now()
         WHERE id=$1 AND (name IS DISTINCT FROM $2 OR description IS DISTINCT FROM $3
            OR $4::int IS NOT NULL AND \"order\" IS DISTINCT FROM $4 OR manager_user_id IS DISTINCT FROM $5)",
    )
    .bind(team)
    .bind(name)
    .bind(&body.description)
    .bind(body.order)
    .bind(manager)
    .bind(actor.user.id)
    .execute(&mut *tx)
    .await?;
    let after = summary(&mut tx, team).await?;
    audit(
        &mut tx,
        actor.user.id,
        "team.save",
        json!({"before":before,"after":after.fields}),
    )
    .await?;
    crate::core::events::Fact::TeamUpdated.commit_if(tx, update.rows_affected() > 0).await?;
    Ok(Json(after))
}

pub(super) async fn archive_team(
    State(state): State<AppState>,
    Extension(project): Extension<Projection>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(team): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let mut tx = begin(&state.pool, &actor, &headers, EDIT, false).await?;
    let before = lock_team(&mut tx, team).await?;
    // The archive audit is a plain record, not an eagerly loaded summary.
    let mut before = json!(before);
    before["human_count"] = json!(0);
    before["human_members"] = json!([]);
    before["manager"] = json!(null);
    audit(
        &mut tx,
        actor.user.id,
        "team.delete",
        json!({"before":before}),
    )
    .await?;
    sqlx::query("UPDATE public.agent_groups SET deleted_at=now(),deleted_by=$2 WHERE id=$1")
        .bind(team)
        .bind(actor.user.id)
        .execute(&mut *tx)
        .await?;
    (project.0)(&mut tx, team, None).await?;
    crate::core::events::Fact::TeamArchived.commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct TeamMove {
    target_team_id: i32,
    #[serde(default)]
    after: bool,
}

pub(super) async fn move_team(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(team): Path<i32>,
    body: Result<Json<TeamMove>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let Json(body) = body.map_err(|_| invalid("Invalid team position request"))?;
    if body.target_team_id < 1 {
        return Err(invalid("Invalid target team identifier"));
    }
    let mut tx = begin(&state.pool, &actor, &headers, EDIT, false).await?;
    let locked = sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.agent_groups WHERE deleted_at IS NULL ORDER BY id FOR UPDATE",
    )
    .fetch_all(&mut *tx)
    .await?;
    if locked.binary_search(&team).is_err() || locked.binary_search(&body.target_team_id).is_err() {
        return Err(not_found());
    }
    if team != body.target_team_id {
        let before = sqlx::query_scalar::<_, i32>(
            "SELECT id FROM public.agent_groups WHERE deleted_at IS NULL ORDER BY \"order\",name,id",
        )
        .fetch_all(&mut *tx)
        .await?;
        let mut after = before
            .iter()
            .copied()
            .filter(|&id| id != team)
            .collect::<Vec<_>>();
        let position = after
            .iter()
            .position(|&id| id == body.target_team_id)
            .ok_or_else(not_found)?;
        after.insert(position + usize::from(body.after), team);
        if after != before {
            sqlx::query(
                "UPDATE public.agent_groups AS t SET \"order\"=(direction.position-1)::integer,
                    updated_by=$2,updated_at=now()
                 FROM unnest($1::int[]) WITH ORDINALITY AS direction(id,position)
                 WHERE t.id=direction.id AND t.\"order\" IS DISTINCT FROM (direction.position-1)::integer",
            )
            .bind(&after)
            .bind(actor.user.id)
            .execute(&mut *tx)
            .await?;
            audit(
                &mut tx,
                actor.user.id,
                "team.reorder",
                json!({"before":before,"after":after}),
            )
            .await?;
        }
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
