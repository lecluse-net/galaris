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
    user::{LocalizedAccount, lock_member_eligibility},
};

use super::user_memberships::{
    EDIT, Projection, Summary, TeamFields, audit, begin, invalid, record_membership, summaries,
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
    let after = body.create(&mut tx, actor.user.id, name, manager, project).await?;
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
    let (after, changed) = body.update(&mut tx, actor.user.id, name, team).await?;
    crate::core::events::Fact::TeamUpdated.commit_if(tx, changed).await?;
    Ok(Json(after))
}

pub(super) async fn archive_team(
    State(state): State<AppState>,
    Extension(project): Extension<Projection>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(team): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let mut tx = begin(&state.pool, &actor, &headers, EDIT, false).await?;
    TeamFields::archive(&mut tx, team, actor.user.id).await?;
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
    if body.reorder(&mut tx, actor.user.id, team).await? {
        crate::core::store::commit(tx, &state.pool, &["agent_groups"]).await?;
    } else {
        tx.commit().await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

impl TeamWrite {
    async fn create(
        &self,
        db: &mut PgConnection,
        actor: i32,
        name: &str,
        manager: i32,
        project: Projection,
    ) -> Result<Summary, ApiError> {
        let eligible = lock_member_eligibility(db, manager)
            .await?
            .ok_or_else(|| invalid("User not found"))?;
        if !eligible {
            return Err(invalid(
                "The team manager must be an active or invited human member of this team",
            ));
        }
        let team = sqlx::query_scalar::<_, i32>(
            r#"WITH requested AS (
                   SELECT coalesce($3::bigint,
                     (SELECT coalesce(max("order"),-1)::bigint + 1
                      FROM public.agent_groups WHERE deleted_at IS NULL)) AS position
               )
               INSERT INTO public.agent_groups(name,description,"order",created_by,updated_by,manager_user_id,updated_at)
               SELECT $1,$2,position::int,$4,$4,$5,now() FROM requested WHERE position<=2147483647
               RETURNING id"#,
        )
        .bind(name)
        .bind(&self.description)
        .bind(self.order.map(i64::from))
        .bind(actor)
        .bind(manager)
        .fetch_optional(&mut *db)
        .await?
        .ok_or_else(|| invalid("Team order exceeds the supported range"))?;
        // The manager and initial membership must be created or rolled back together.
        record_membership(db, actor, team, manager, true).await?;
        (project.0)(db, team, Some(manager)).await?;
        let after = summary(db, team).await?;
        audit(
            db,
            actor,
            "team.save",
            json!({"before":null,"after":after.fields}),
        )
        .await?;
        Ok(after)
    }

    async fn update(
        &self,
        db: &mut PgConnection,
        actor: i32,
        name: &str,
        team: i32,
    ) -> Result<(Summary, bool), ApiError> {
        let before = lock_team(db, team).await?;
        let manager = if self.manager_user_id.is_some() {
            let manager = self.manager()?;
            validate_manager(db, team, manager).await?;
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
        .bind(&self.description)
        .bind(self.order)
        .bind(manager)
        .bind(actor)
        .execute(&mut *db)
        .await?;
        let after = summary(db, team).await?;
        audit(
            db,
            actor,
            "team.save",
            json!({"before":before,"after":after.fields}),
        )
        .await?;
        Ok((after, update.rows_affected() > 0))
    }
}

impl TeamFields {
    /// Archival changes only the deletion metadata. The returning projection
    /// is the same plain record that belongs in the audit before-image.
    async fn archive(db: &mut PgConnection, team: i32, actor: i32) -> Result<(), ApiError> {
        let archived: Self = sqlx::query_as(
            r#"UPDATE public.agent_groups SET deleted_at=now(),deleted_by=$2
               WHERE id=$1 AND deleted_at IS NULL RETURNING id,name,description,"order",manager_user_id"#,
        )
        .bind(team)
        .bind(actor)
        .fetch_optional(&mut *db)
        .await?
        .ok_or_else(not_found)?;
        let mut before = json!(archived);
        before["human_count"] = json!(0);
        before["human_members"] = json!([]);
        before["manager"] = json!(null);
        audit(db, actor, "team.delete", json!({"before":before})).await?;
        Ok(())
    }
}

impl TeamMove {
    async fn reorder(&self, db: &mut PgConnection, actor: i32, team: i32) -> Result<bool, ApiError> {
        // Acquire every row in ID order, then use the locked display order.
        let before = sqlx::query_scalar::<_, i32>(
            r#"WITH locked AS MATERIALIZED (
                   SELECT id,name,"order" FROM public.agent_groups WHERE deleted_at IS NULL ORDER BY id FOR UPDATE
               ) SELECT id FROM locked ORDER BY "order",name,id"#,
        )
        .fetch_all(&mut *db)
        .await?;
        if !before.contains(&team) {
            return Err(not_found());
        }
        if team == self.target_team_id {
            return Ok(false);
        }
        let mut after = before.iter().copied().filter(|&id| id != team).collect::<Vec<_>>();
        let position = after.iter().position(|&id| id == self.target_team_id).ok_or_else(not_found)?;
        after.insert(position + usize::from(self.after), team);
        if after == before {
            return Ok(false);
        }
        sqlx::query(
            r#"UPDATE public.agent_groups AS t SET "order"=(direction.position-1)::integer,
                updated_by=$2,updated_at=now()
             FROM unnest($1::int[]) WITH ORDINALITY AS direction(id,position)
             WHERE t.id=direction.id AND t."order" IS DISTINCT FROM (direction.position-1)::integer"#,
        )
        .bind(&after)
        .bind(actor)
        .execute(&mut *db)
        .await?;
        audit(db, actor, "team.reorder", json!({"before":before,"after":after})).await?;
        Ok(true)
    }
}
