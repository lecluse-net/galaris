//! Shared titles and legacy agent groups. Group membership also grants access
//! to documents, so retirement projects the former members before detaching them.
use super::{ALL, EDIT, Group, Title};
use crate::{
    app::{document, memory},
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        team,
        user::{Actor, lock_account_sharing},
    },
};
use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};

async fn write(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    group: bool,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    let mut tx = state.pool.begin().await?;
    if group {
        lock_account_sharing(&mut tx).await?;
    }
    actor
        .lock_grant(&mut tx, headers, if group { &["TEAM_EDIT"] } else { EDIT })
        .await?;
    if group
        && !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["TEAM_ACCESS"]).await?
    {
        return Err(authorize::missing_privileges(headers, &["TEAM_ACCESS"]));
    }
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, ALL).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Global Agent management is required",
        ));
    }
    Ok(tx)
}

fn invalid() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid catalogue entry")
}

fn missing(headers: &HeaderMap, group: bool) -> ApiError {
    let labels = if group {
        ["Group not found", "Groupe introuvable", "未找到团队"]
    } else {
        ["Title not found", "Fonction introuvable", "未找到称谓"]
    };
    ApiError::new(StatusCode::NOT_FOUND, localized(headers, labels))
}

#[derive(Deserialize)]
pub(super) struct TitleInput {
    label: Option<String>,
    gender: Option<String>,
}
fn title(body: Result<Json<TitleInput>, JsonRejection>) -> Result<TitleInput, ApiError> {
    let Json(input) = body.map_err(|_| invalid())?;
    if input.label.as_ref().is_some_and(|s| s.contains('\0'))
        || input
            .gender
            .as_deref()
            .is_some_and(|gender| !matches!(gender, "M" | "F"))
    {
        return Err(invalid());
    }
    Ok(input)
}

pub(super) async fn create_title(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<TitleInput>, JsonRejection>,
) -> Result<(StatusCode, Json<Title>), ApiError> {
    let input = title(body)?;
    let mut tx = write(&state, &actor, &headers, false).await?;
    let created = persist_create_title(&mut tx, input).await?;
    crate::core::events::Fact::AgentTitleCreated.commit(tx).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

pub(super) async fn update_title(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    body: Result<Json<TitleInput>, JsonRejection>,
) -> Result<Json<Title>, ApiError> {
    let input = title(body)?;
    let mut tx = write(&state, &actor, &headers, false).await?;
    let updated = persist_update_title(&mut tx, &headers, id, input).await?;
    crate::core::events::Fact::AgentTitleUpdated.commit(tx).await?;
    Ok(Json(updated))
}

pub(super) async fn delete_title(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let mut tx = write(&state, &actor, &headers, false).await?;
    persist_delete_title(&mut tx, &headers, id).await?;
    crate::core::events::Fact::AgentTitleDeleted.commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct GroupInput {
    name: Option<String>,
    order: Option<i32>,
}

fn group(body: Result<Json<GroupInput>, JsonRejection>) -> Result<GroupInput, ApiError> {
    let Json(input) = body.map_err(|_| invalid())?;
    if input.name.as_ref().is_some_and(|s| s.contains('\0')) {
        return Err(invalid());
    }
    Ok(input)
}

fn fields(row: &Group) -> Value {
    json!({"id":row.id,"name":row.name,"order":row.order})
}

async fn current(
    db: &mut PgConnection,
    id: i32,
    headers: &HeaderMap,
) -> Result<(Group, Vec<i32>), ApiError> {
    let row = sqlx::query_as(
        r#"SELECT id,name,"order" FROM agent_groups WHERE id=$1 AND deleted_at IS NULL FOR UPDATE"#,
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(|| missing(headers, true))?;
    let agents =
        sqlx::query_scalar("SELECT agent_id FROM agent_teams WHERE team_id=$1 ORDER BY agent_id")
            .bind(id)
            .fetch_all(db)
            .await?;
    Ok((row, agents))
}

pub(super) async fn create_group(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<GroupInput>, JsonRejection>,
) -> Result<(StatusCode, Json<Group>), ApiError> {
    let input = group(body)?;
    let mut tx = write(&state, &actor, &headers, true).await?;
    let created = persist_create_group(&mut tx, actor.user.id, input).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(created)))
}

pub(super) async fn update_group(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    body: Result<Json<GroupInput>, JsonRejection>,
) -> Result<Json<Group>, ApiError> {
    let input = group(body)?;
    let mut tx = write(&state, &actor, &headers, true).await?;
    let row = persist_update_group(&mut tx, actor.user.id, &headers, id, input).await?;
    tx.commit().await?;
    Ok(Json(row))
}

pub(super) async fn delete_group(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let mut tx = write(&state, &actor, &headers, true).await?;
    persist_delete_group(&mut tx, actor.user.id, &headers, id).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn persist_create_title(
    tx: &mut Transaction<'_, Postgres>,
    input: TitleInput,
) -> Result<Title, ApiError> {
    let created = sqlx::query_as(
        "INSERT INTO titles(label,gender) VALUES($1,$2) RETURNING id,label,gender::text AS gender",
    )
    .bind(input.label.ok_or_else(invalid)?)
    .bind(input.gender.ok_or_else(invalid)?)
    .fetch_one(&mut **tx)
    .await?;
    Ok(created)
}

async fn persist_update_title(
    tx: &mut Transaction<'_, Postgres>,
    headers: &HeaderMap,
    id: i32,
    input: TitleInput,
) -> Result<Title, ApiError> {
    let updated = sqlx::query_as(
        "UPDATE titles SET label=coalesce($2,label),gender=coalesce($3::char(1),gender)
         WHERE id=$1 RETURNING id,label,gender::text AS gender",
    )
    .bind(id)
    .bind(input.label)
    .bind(input.gender)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| missing(headers, false))?;
    let agents = sqlx::query_scalar(
        "SELECT id FROM agents WHERE title_id=$1 AND deleted_at IS NULL ORDER BY id",
    )
    .bind(id)
    .fetch_all(&mut **tx)
    .await?;
    memory::stage_agent_profiles(tx, &agents).await?;
    Ok(updated)
}

async fn persist_delete_title(
    tx: &mut Transaction<'_, Postgres>,
    headers: &HeaderMap,
    id: i32,
) -> Result<(), ApiError> {
    // The FK includes archived agents and serializes concurrent assignments.
    match sqlx::query("DELETE FROM titles WHERE id=$1 RETURNING id")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
    {
        Ok(None) => return Err(missing(headers, false)),
        Err(sqlx::Error::Database(err)) if err.is_foreign_key_violation() => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "A referenced title cannot be deleted",
            ));
        }
        Err(error) => return Err(error.into()),
        Ok(Some(_)) => {}
    }
    Ok(())
}

async fn persist_create_group(
    tx: &mut Transaction<'_, Postgres>,
    manager: i32,
    input: GroupInput,
) -> Result<Group, ApiError> {
    let created = sqlx::query_as(
        r#"INSERT INTO agent_groups(name,"order",created_by) VALUES($1,$2,$3)
        RETURNING id,name,"order""#,
    )
    .bind(input.name.ok_or_else(invalid)?)
    .bind(input.order.unwrap_or_default())
    .bind(manager)
    .fetch_one(&mut **tx)
    .await?;
    team::audit(
        tx,
        manager,
        "team.save",
        json!({"before":null,"after":fields(&created)}),
    )
    .await?;
    Ok(created)
}

async fn persist_update_group(
    tx: &mut Transaction<'_, Postgres>,
    manager: i32,
    headers: &HeaderMap,
    id: i32,
    input: GroupInput,
) -> Result<Group, ApiError> {
    let (mut row, agents) = current(tx, id, headers).await?;
    let before = fields(&row);
    if let Some(name) = input.name {
        row.name = name;
    }
    if let Some(order) = input.order {
        row.order = order;
    }
    let after = fields(&row);
    if before != after {
        sqlx::query(r#"UPDATE agent_groups SET name=$2,"order"=$3,updated_by=$4,updated_at=now() WHERE id=$1"#)
            .bind(id).bind(&row.name).bind(row.order).bind(manager).execute(&mut **tx).await?;
    }
    team::audit(
        tx,
        manager,
        "team.save",
        json!({"before":before,"after":after}),
    )
    .await?;
    memory::stage_agent_profiles(tx, &agents).await?;
    Ok(row)
}

async fn persist_delete_group(
    tx: &mut Transaction<'_, Postgres>,
    manager: i32,
    headers: &HeaderMap,
    id: i32,
) -> Result<(), ApiError> {
    let (row, agents) = current(tx, id, headers).await?;
    team::audit(tx, manager, "team.delete", json!({"before":fields(&row)})).await?;
    sqlx::query("UPDATE agent_groups SET deleted_at=now(),deleted_by=$2 WHERE id=$1")
        .bind(id)
        .bind(manager)
        .execute(&mut **tx)
        .await?;
    document::project_team_access(tx, id, None).await?;
    sqlx::query("DELETE FROM agent_teams WHERE team_id=$1")
        .bind(id)
        .execute(&mut **tx)
        .await?;
    memory::stage_agent_profiles(tx, &agents).await?;
    Ok(())
}

pub(in crate::app::agent) async fn apply_reference(
    tx: &mut Transaction<'_, Postgres>,
    operation: crate::app::services::native_capabilities::Reference,
    manager: i32,
    target: Option<i32>,
    arguments: Value,
) -> Result<Value, ApiError> {
    use crate::app::services::native_capabilities::Reference::*;
    let id = || target.ok_or_else(invalid);
    let input = &arguments[if operation.creation() {
        "configuration"
    } else {
        "changes"
    }];
    let group_input = || {
        group(Ok(Json(
            serde_json::from_value(input.clone()).map_err(|_| invalid())?,
        )))
    };
    let title_input = || {
        title(Ok(Json(
            serde_json::from_value(input.clone()).map_err(|_| invalid())?,
        )))
    };
    let headers = HeaderMap::new();
    Ok(match operation {
        TeamSet | AvatarGenerate | AvatarSet | AvatarDelete | ProfileUpdate | Archive
        | AgentCreate | AccountCreate | AccountDelete | AccountFunction | AccountRemoveParam
        | AccountParams | AccountUpdate => {
            return Err(invalid());
        } // handled by their respective domains
        TitleCreate => json!(persist_create_title(tx, title_input()?).await?),
        TitleUpdate => json!(persist_update_title(tx, &headers, id()?, title_input()?).await?),
        TitleDelete => {
            persist_delete_title(tx, &headers, id()?).await?;
            json!({"agent_id":null,"title_id":id()?,"deleted":true})
        }
        GroupCreate => json!(persist_create_group(tx, manager, group_input()?).await?),
        GroupUpdate => {
            json!(persist_update_group(tx, manager, &headers, id()?, group_input()?).await?)
        }
        GroupDelete => {
            persist_delete_group(tx, manager, &headers, id()?).await?;
            memory::realtime::invalidate_team_access(tx).await?;
            json!({"agent_id":null,"group_id":id()?,"deleted":true})
        }
    })
}
