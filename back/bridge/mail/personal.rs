//! Explicit mailbox and message access, independent of automatic admission.
use super::{browser::Account, imap::search};
use crate::app::services::native_capabilities::mail::Change;
use axum::{
    http::header,
    response::{IntoResponse, Response},
    routing::post,
};
mod submission;
use crate::{
    app::{
        connection::{
            resources::{Reader, require, unavailable},
            runtime::ConnectionValues,
        },
        services::management_read,
    },
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/connections/{id}/mail", get(read).patch(change))
        .route(
            "/api/connections/{id}/mail/attachment/{reference}/{part}/{filename}",
            get(attachment),
        )
        .route("/api/connections/{id}/mail/send", post(submission::send))
}

#[derive(Deserialize)]
struct Request {
    mailbox: Option<String>,
    message_ref: Option<String>,
    limit: Option<usize>,
    cursor: Option<String>,
    body_offset: Option<usize>,
    #[serde(default)]
    text: String,
    #[serde(default)]
    subject: String,
    #[serde(default)]
    from_address: String,
    #[serde(default)]
    to_address: String,
    since: Option<chrono::NaiveDate>,
    before: Option<chrono::NaiveDate>,
    flagged: Option<bool>,
    unread: Option<bool>,
}

#[derive(FromRow)]
struct Stored {
    service_id: i32,
    user_id: i32,
    #[sqlx(flatten)]
    values: ConnectionValues,
}

async fn load(
    db: &mut PgConnection,
    state: &AppState,
    id: i32,
) -> Result<(Account, i32), ApiError> {
    let mut row=sqlx::query_as::<_,Stored>("SELECT c.service_id,c.user_id,s.connection_schema AS schema,
        s.global_params AS globals,coalesce((SELECT jsonb_object_agg(param_name,param_value)
        FROM connection_params WHERE connection_id=c.id),'{}') AS locals
        FROM connections c JOIN services s ON s.id=c.service_id JOIN users u ON u.id=c.user_id
        WHERE c.id=$1 AND c.active AND u.is_active AND jsonb_typeof(s.mail_config)='object' FOR SHARE OF c,s")
        .bind(id).fetch_optional(&mut *db).await?.ok_or_else(unavailable)?;
    let config = management_read::connection_configuration(db, row.service_id)
        .await?
        .ok_or_else(unavailable)?;
    row.values.schema = config.schema;
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    Ok((
        Account::configured(row.service_id, &config.mail, &row.values, key)
            .ok_or_else(unavailable)?,
        row.user_id,
    ))
}

pub(super) fn ancestors(folder: &str, delimiter: Option<&str>) -> Vec<(&'static str, String)> {
    let mut keys = vec![("mail_folder", folder.to_owned())];
    if let Some(separator) = delimiter.filter(|s| !s.is_empty()) {
        for (i, _) in folder.match_indices(separator) {
            if i > 0 {
                keys.push(("mail_folder", folder[..i].to_owned()));
            }
        }
    }
    keys
}

async fn selected(
    db: &mut PgConnection,
    state: &AppState,
    id: i32,
    user: i32,
    write: bool,
) -> Result<(Account, i32), ApiError> {
    let (account, owner) = load(db, state, id).await?;
    if owner != user {
        sqlx::query("SELECT 1 FROM connection_resource_shares r JOIN share_effective_access e USING(share_id)
            WHERE r.connection_id=$1 AND e.user_id=$2 AND r.resource_kind IN ('mail_folder','mail_message')
            AND (NOT $3 OR e.can_write)")
            .bind(id).bind(user).bind(write).fetch_optional(db).await?.ok_or_else(unavailable)?;
    }
    Ok((account, owner))
}

async fn change(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(mut input): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let action = match input.as_object_mut().and_then(|o| o.remove("action")) {
        None => Change::Flags,
        Some(Value::String(s)) if s == "flags" => Change::Flags,
        Some(Value::String(s)) if s == "move" => Change::Move,
        Some(Value::String(s)) if s == "trash" => Change::Trash,
        _ => {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid mail action",
            ));
        }
    };
    let reference = input["message_ref"].as_str().ok_or_else(unavailable)?;
    let name = search::mailbox(reference).map_err(|_| unavailable())?;
    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, &headers, &["MAIL_EDIT"]).await?;
    let initial = selected(&mut tx, &state, id, actor.user.id, true).await?;
    tx.commit().await?;
    let folders = initial.0.folders().await?;
    let folder = folders
        .iter()
        .find(|f| f.name == name && f.selectable)
        .ok_or_else(unavailable)?;
    let mut keys = ancestors(&name, folder.delimiter.as_deref());
    keys.push(("mail_message", reference.to_owned()));
    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, &headers, &["MAIL_EDIT"]).await?;
    require(&mut tx, Reader::User(actor.user.id), id, &keys, true).await?;
    if initial != load(&mut tx, &state, id).await? {
        return Err(unavailable());
    }
    if action == Change::Move {
        let target = folders
            .iter()
            .find(|f| f.selectable && input["mailbox"] == f.name)
            .ok_or_else(unavailable)?;
        let dest = ancestors(&target.name, target.delimiter.as_deref());
        require(&mut tx, Reader::User(actor.user.id), id, &dest, true).await?;
    } else if action == Change::Trash && initial.1 != actor.user.id {
        // The provider chooses the Trash destination. Delegates must use an explicit authorized move.
        return Err(unavailable());
    }
    let result = initial.0.change(input, action).await?;
    tx.commit().await?;
    Ok(Json(result))
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(q): Query<Request>,
) -> Result<Json<Value>, ApiError> {
    let rights = &["MAIL_ACCESS", "MAIL_EDIT"];
    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, &headers, rights).await?;
    let folder = if let Some(reference) = q.message_ref.as_deref() {
        Some(search::mailbox(reference).map_err(|_| unavailable())?)
    } else {
        q.mailbox
    };
    let (account, owner) = selected(&mut tx, &state, id, actor.user.id, false).await?;
    tx.commit().await?;
    let Some(name) = folder else {
        let folders = account.folders().await?;
        let mut tx = state.pool.begin().await?;
        actor.lock_grant(&mut tx, &headers, rights).await?;
        if load(&mut tx, &state, id).await? != (account, owner) {
            return Err(unavailable());
        }
        let granted: std::collections::BTreeSet<String> = if owner == actor.user.id {
            Default::default()
        } else {
            sqlx::query_scalar("SELECT r.locator FROM connection_resource_shares r JOIN share_effective_access e USING(share_id)
                WHERE r.connection_id=$1 AND r.resource_kind='mail_folder' AND e.user_id=$2 FOR SHARE OF r,e")
                .bind(id).bind(actor.user.id).fetch_all(&mut *tx).await?.into_iter().collect()
        };
        let visible = folders
            .into_iter()
            .filter(|f| {
                owner == actor.user.id
                    || ancestors(&f.name, f.delimiter.as_deref())
                        .iter()
                        .any(|(_, key)| granted.contains(key))
            })
            .map(|f| json!({"name":f.name,"delimiter":f.delimiter,"selectable":f.selectable}))
            .collect::<Vec<_>>();
        tx.commit().await?;
        return Ok(Json(json!(visible)));
    };
    let keys = read_keys(
        &state,
        &actor,
        &headers,
        id,
        &account,
        owner,
        &name,
        q.message_ref.as_deref(),
    )
    .await?;
    let result = if let Some(reference) = q.message_ref {
        account
            .message(&reference, q.body_offset.unwrap_or_default(), id)
            .await?
    } else {
        let limit = q.limit.unwrap_or(50);
        if !(1..=500).contains(&limit) {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid mail page",
            ));
        }
        account
            .search(
                json!({"mailbox":name,"limit":limit,"cursor":q.cursor,"subject":q.subject,
            "text":q.text,"from_address":q.from_address,"to_address":q.to_address,"since":q.since,
            "before":q.before,"flagged":q.flagged,"unread":q.unread}),
            )
            .await?
    };
    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, &headers, rights).await?;
    require(&mut tx, Reader::User(actor.user.id), id, &keys, false).await?;
    if load(&mut tx, &state, id).await? != (account, owner) {
        return Err(unavailable());
    }
    tx.commit().await?;
    Ok(Json(result))
}

#[test]
fn personal_workspace_mail_inheritance_uses_provider_delimiter() {
    assert_eq!(ancestors("A.B.C", Some(".")).len(), 3);
    assert_eq!(ancestors("A.B/C", Some("/"))[1].1, "A.B");
    assert_eq!(ancestors("A/B", None).len(), 1);
}

pub(crate) async fn probe(state: &AppState, id: i32, user: i32) -> Option<bool> {
    let mut tx = state.pool.begin().await.ok()?;
    let (account, owner) = load(&mut tx, state, id).await.ok()?;
    if user != owner {
        return None;
    }
    tx.commit().await.ok()?;
    Some(account.folders().await.is_ok() && super::smtp::check(account.smtp).await.is_ok())
}

async fn read_keys(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
    account: &Account,
    owner: i32,
    name: &str,
    reference: Option<&str>,
) -> Result<Vec<(&'static str, String)>, ApiError> {
    let mut keys = vec![("mail_folder", name.to_owned())];
    if let Some(reference) = reference {
        keys.push(("mail_message", reference.to_owned()));
    }
    let mut tx = state.pool.begin().await?;
    actor
        .lock_grant(&mut tx, headers, &["MAIL_ACCESS", "MAIL_EDIT"])
        .await?;
    match require(&mut tx, Reader::User(actor.user.id), id, &keys, false).await {
        Ok(()) => {}
        Err(e) if e.status() == StatusCode::NOT_FOUND && actor.user.id != owner => {
            tx.commit().await?;
            let folders = account.folders().await?;
            let folder = folders
                .iter()
                .find(|f| f.name == name && f.selectable)
                .ok_or_else(unavailable)?;
            keys.extend(
                ancestors(name, folder.delimiter.as_deref())
                    .into_iter()
                    .skip(1),
            );
            tx = state.pool.begin().await?;
            actor
                .lock_grant(&mut tx, headers, &["MAIL_ACCESS", "MAIL_EDIT"])
                .await?;
            require(&mut tx, Reader::User(actor.user.id), id, &keys, false).await?;
        }
        Err(e) => return Err(e),
    }
    let current = load(&mut tx, state, id).await?;
    if &current.0 != account || current.1 != owner {
        return Err(unavailable());
    }
    tx.commit().await?;
    Ok(keys)
}

async fn attachment(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, reference, part, _filename)): Path<(i32, String, String, String)>,
) -> Result<Response, ApiError> {
    let name = search::mailbox(&reference).map_err(|_| unavailable())?;
    let rights = &["MAIL_ACCESS", "MAIL_EDIT"];
    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, &headers, rights).await?;
    let (account, owner) = selected(&mut tx, &state, id, actor.user.id, false).await?;
    tx.commit().await?;
    let keys = read_keys(
        &state,
        &actor,
        &headers,
        id,
        &account,
        owner,
        &name,
        Some(&reference),
    )
    .await?;
    let data = account.bytes(&reference, Some(&part)).await?;
    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, &headers, rights).await?;
    require(&mut tx, Reader::User(actor.user.id), id, &keys, false).await?;
    if load(&mut tx, &state, id).await? != (account, owner) {
        return Err(unavailable());
    }
    tx.commit().await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (header::CONTENT_DISPOSITION, "attachment"),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        data,
    )
        .into_response())
}
