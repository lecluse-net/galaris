//! Shared titles and legacy agent groups. Group membership also grants access
//! to documents, so retirement projects the former members before detaching them.
use super::{ALL, EDIT, Group, Title};
use crate::{
    app::{document, memory},
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        store, user::team,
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
    let grants = actor.lock_grants(
        &mut tx,
        headers,
        if group { &["TEAM_EDIT"] } else { EDIT },
        if group { &["TEAM_ACCESS", "AGENT_MANAGE_ALL"] } else { ALL },
    ).await?;
    if group && !grants.contains("TEAM_ACCESS") {
        return Err(authorize::missing_privileges(headers, &["TEAM_ACCESS"]));
    }
    if !grants.contains("AGENT_MANAGE_ALL") {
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

pub(super) fn missing(headers: &HeaderMap, group: bool) -> ApiError {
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
    crate::core::store::Invalidation::tables(&["titles", "agents"]).commit(tx).await?;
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
    let (updated, changed) = persist_update_title(&mut tx, &headers, id, input).await?;
    crate::core::store::Invalidation::tables(&["titles", "agents"]).commit_if(tx, changed).await?;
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
    crate::core::store::Invalidation::tables(&["titles", "agents"]).commit(tx).await?;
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
) -> Result<Group, ApiError> {
    sqlx::query_as(
        r#"SELECT id,name,"order" FROM agent_groups WHERE id=$1 AND deleted_at IS NULL FOR UPDATE"#,
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(|| missing(headers, true))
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
    store::commit(tx, &state.pool, &["agent_groups"]).await?;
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
    let (row, changed) = persist_update_group(&mut tx, actor.user.id, &headers, id, input).await?;
    if changed {
        store::commit(tx, &state.pool, &["agent_groups"]).await?;
    } else {
        tx.commit().await?;
    }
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
    store::commit(tx, &state.pool, &["agent_groups", "agent_teams"]).await?;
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
) -> Result<(Title, bool), ApiError> {
    // Lock before deciding whether to project this edit. A concurrent change
    // must serialize even when this request repeats the current value.
    let mut row = sqlx::query_as::<_, Title>(
        "SELECT id,label,gender::text AS gender FROM public.titles WHERE id=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| missing(headers, false))?;
    if input.label.as_ref().is_none_or(|value| *value == row.label)
        && input.gender.as_ref().is_none_or(|value| *value == row.gender)
    {
        return Ok((row, false));
    }
    if let Some(label) = input.label {
        row.label = label;
    }
    if let Some(gender) = input.gender {
        row.gender = gender;
    }
    let agents = sqlx::query_scalar(
        "WITH changed AS (
           UPDATE public.titles SET label=$2,gender=$3 WHERE id=$1 RETURNING id
         )
         SELECT a.id FROM public.agents a JOIN changed t ON t.id=a.title_id
         WHERE a.deleted_at IS NULL ORDER BY a.id",
    )
    .bind(id)
    .bind(&row.label)
    .bind(&row.gender)
    .fetch_all(&mut **tx)
    .await?;
    memory::stage_agent_profiles(tx, &agents).await?;
    Ok((row, true))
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
) -> Result<(Group, bool), ApiError> {
    let mut row = current(tx, id, headers).await?;
    let before = fields(&row);
    if let Some(name) = input.name {
        row.name = name;
    }
    if let Some(order) = input.order {
        row.order = order;
    }
    let after = fields(&row);
    let changed = before != after;
    let agents = if changed {
        sqlx::query_scalar(
            r#"WITH changed AS (
                 UPDATE public.agent_groups SET name=$2,"order"=$3,updated_by=$4,updated_at=now()
                 WHERE id=$1 RETURNING id
               )
               SELECT m.agent_id FROM public.agent_teams m JOIN changed g ON g.id=m.team_id
               ORDER BY m.agent_id"#,
        )
        .bind(id)
        .bind(&row.name)
        .bind(row.order)
        .bind(manager)
        .fetch_all(&mut **tx)
        .await?
    } else {
        Vec::new()
    };
    team::audit(
        tx,
        manager,
        "team.save",
        json!({"before":before,"after":after}),
    )
    .await?;
    memory::stage_agent_profiles(tx, &agents).await?;
    Ok((row, changed))
}

async fn persist_delete_group(
    tx: &mut Transaction<'_, Postgres>,
    manager: i32,
    headers: &HeaderMap,
    id: i32,
) -> Result<(), ApiError> {
    let row = current(tx, id, headers).await?;
    team::audit(tx, manager, "team.delete", json!({"before":fields(&row)})).await?;
    sqlx::query("UPDATE agent_groups SET deleted_at=now(),deleted_by=$2 WHERE id=$1")
        .bind(id)
        .bind(manager)
        .execute(&mut **tx)
        .await?;
    document::project_team_access(tx, id, None).await?;
    let agents = sqlx::query_scalar(
        "WITH detached AS (
           DELETE FROM public.agent_teams WHERE team_id=$1 RETURNING agent_id
         )
         SELECT agent_id FROM detached ORDER BY agent_id",
    )
    .bind(id)
    .fetch_all(&mut **tx)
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
        TitleUpdate => json!(persist_update_title(tx, &headers, id()?, title_input()?).await?.0),
        TitleDelete => {
            persist_delete_title(tx, &headers, id()?).await?;
            json!({"agent_id":null,"title_id":id()?,"deleted":true})
        }
        GroupCreate => json!(persist_create_group(tx, manager, group_input()?).await?),
        GroupUpdate => {
            json!(persist_update_group(tx, manager, &headers, id()?, group_input()?).await?.0)
        }
        GroupDelete => {
            persist_delete_group(tx, manager, &headers, id()?).await?;
            memory::realtime::invalidate_team_access(tx).await?;
            json!({"agent_id":null,"group_id":id()?,"deleted":true})
        }
    })
}
