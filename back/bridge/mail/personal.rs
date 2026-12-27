//! Explicit mailbox and message access, independent of automatic admission.
use super::{browser::Account, imap::search};
use crate::app::services::native_capabilities::mail::Change;
use axum::{
    http::header,
    response::{IntoResponse, Response},
    routing::post,
};
mod accounts;
pub(in crate::bridge::mail) mod sync;
mod watching;
pub(super) mod cache;
mod drafts;
mod folders;
pub(super) mod workspace;
pub(super) mod submission;
pub(crate) use submission::serve as serve_scheduled;
use crate::{
    app::connection::{resources::{mail_folder_grants, unavailable}, runtime::active_mail_agent},
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};
use accounts::Access;
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/mail/accounts", get(accounts::list))
        .merge(drafts::routes())
        .route("/api/connections/{id}/mail/preferences", get(workspace::preferences).put(workspace::save).layer(axum::extract::DefaultBodyLimit::disable()))
        .route("/api/connections/{id}/mail/activity", get(workspace::activity).post(workspace::link))
        .route("/api/connections/{id}/mail/folders", post(folders::change))
        .route("/api/connections/{id}/mail", get(read).patch(change))
        .route(
            "/api/connections/{id}/mail/attachment/{reference}/{part}/{filename}",
            get(attachment),
        )
        .route(
            "/api/connections/{id}/mail/send",
            post(submission::send).layer(axum::extract::DefaultBodyLimit::disable()),
        )
}

#[derive(Deserialize, serde::Serialize)]
struct Request {
    mailbox: Option<String>,
    message_ref: Option<String>,
    limit: Option<usize>,
    cursor: Option<String>,
    body_offset: Option<usize>,
    #[serde(default)]
    header_only: bool,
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
    has_attachments: Option<bool>,
    #[serde(default)]
    previews: bool,
    #[serde(default)]
    counts: bool,
    #[serde(default)]
    start: usize,
    #[serde(default)]
    cached: bool,
    #[serde(default)]
    refresh: bool,
    #[serde(default)]
    monitor: bool,
    checkpoint: Option<String>,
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
    let mut scope = Access::lock(&state, &actor, &headers, true).await?;
    let initial = scope.selected(id).await?;
    scope.tx.commit().await?;
    let folders = initial.0.folders().await?;
    let folder = folders
        .iter()
        .find(|f| f.name == name && f.selectable)
        .ok_or_else(unavailable)?;
    let mut keys = ancestors(&name, folder.delimiter.as_deref());
    keys.push(("mail_message", reference.to_owned()));
    let mut scope = Access::lock(&state, &actor, &headers, true).await?;
    scope.recheck(id, &initial.0, initial.1, &keys).await?;
    if action == Change::Move {
        let target = folders
            .iter()
            .find(|f| f.selectable && input["mailbox"] == f.name)
            .ok_or_else(unavailable)?;
        let dest = ancestors(&target.name, target.delimiter.as_deref());
        scope.authorize_target(id, initial.1, &dest).await?;
    } else if action == Change::Trash && !initial.1.full(actor.user.id) {
        // The provider chooses the Trash destination. Delegates must use an explicit authorized move.
        return Err(unavailable());
    }
    let result = initial.0.change(input, action).await?;
    cache::invalidate(&mut scope.tx, id, false).await?;
    if let (Some(source), Some(target)) = (result["ref"].as_str(), result["new_ref"].as_str()) {
        workspace::follow_move(&mut scope.tx, id, source, target).await?;
    }
    scope.tx.commit().await?;
    Ok(Json(result))
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(q): Query<Request>,
) -> Result<Json<Value>, ApiError> {
    let interactive = q.cached || headers.contains_key("x-mail-cache");
    if q.monitor { actor.require_web_session(&headers)?; }
    let _gate = if interactive && (!q.refresh || q.monitor) {
        cache::join(id, actor.user.id, &q).await
    } else { None };
    let mut scope = Access::lock(&state, &actor, &headers, false).await?;
    let folder = if let Some(reference) = q.message_ref.as_deref() {
        Some(search::mailbox(reference).map_err(|_| unavailable())?)
    } else {
        q.mailbox
    };
    let (account, owner) = scope.selected(id).await?;
    // The optional snapshot protocol is only used by the interactive reader.
    // Delegated resources keep their live provider and exact grant checks.
    let cacheable = owner.full(actor.user.id) && interactive;
    let prefer = cacheable && !q.refresh && !headers.get("x-mail-cache").is_some_and(|h| h == "refresh");
    let Some(name) = folder else {
        let snapshot = if cacheable {
            Some(cache::Snapshot::lookup(&mut scope.tx, &state, id, &account, owner, "folders", &Value::Null, None).await?)
        } else { None };
        // Only a reader that understands the revalidation marker can use an
        // older folder tree. Counts and delegated reads retain live semantics.
        let display = prefer && !q.counts && headers.get("x-mail-cache").is_some_and(|h| h == "display");
        let saved = snapshot.as_ref().filter(|s| (prefer || q.counts) && s.fresh(if display { 86_400 } else { 90 }))
            .and_then(|s| serde_json::from_value::<Vec<cache::Folder>>(s.data.clone()?).ok());
        let refresh_tree = saved.is_some() && snapshot.as_ref().is_some_and(|s| !s.fresh(90));
        let folders = if let Some(saved) = saved { saved } else {
            scope.tx.commit().await?;
            let folders = cache::folders(&account).await?;
            scope = Access::lock(&state, &actor, &headers, false).await?;
            let (current, current_owner) = scope.mailbox(id).await?;
            if current != account || current_owner != owner { return Err(unavailable()); }
            if let Some(snapshot) = snapshot {
                snapshot.publish(&mut scope.tx, &json!(folders)).await?;
            }
            folders
        };
        let manageable = owner.full(actor.user.id) && account.allowed.is_empty();
        let full = owner.full(actor.user.id);
        let policies = if owner == accounts::Owner::User(actor.user.id) {
            crate::app::connection::resources::shared_mail_folders(&mut scope.tx, id).await?
        } else {
            Default::default()
        };
        let granted = if full {
            Default::default()
        } else {
            mail_folder_grants(&mut scope.tx, id, actor.user.id).await?
        };
        let mut visible = folders
            .into_iter()
            .filter_map(|f| {
                let keys = ancestors(&f.name, f.delimiter.as_deref());
                let writable = if full {
                    true
                } else {
                    keys.iter()
                        .filter_map(|(_, key)| granted.get(key).copied())
                        .max()?
                };
                let inherited = keys.iter().skip(1).rev().find(|(_, key)| policies.contains(key) || granted.contains_key(key));
                let leaf = f.delimiter.as_deref().filter(|s| !s.is_empty())
                    .and_then(|s| f.name.rsplit_once(s)).map(|(_, leaf)| leaf).unwrap_or(&f.name);
                Some(json!({"name":f.name,"label":super::browser::label(&f.name),"role":f.role,
                    "leaf":super::browser::label(leaf), "manageable":manageable,
                    "shared":policies.contains(&f.name) || granted.contains_key(&f.name),
                    "inherited_from":inherited.map(|(_, key)|super::browser::label(key)),
                    "delimiter":f.delimiter,"selectable":f.selectable,"writable":writable}))
            })
            .collect::<Vec<_>>();
        if q.counts {
            let names: Vec<_> = visible.iter().filter(|item| item["selectable"] == true)
                .skip(q.start).take(32)
                .filter_map(|item| item["name"].as_str().map(str::to_owned)).collect();
            let counts_cache = if cacheable && !names.is_empty() {
                Some(cache::Snapshot::lookup(&mut scope.tx, &state, id, &account, owner, "counts", &json!(names), None).await?)
            } else { None };
            if let Some(slot) = counts_cache.as_ref().filter(|s| prefer && s.fresh(35)) {
                scope.tx.commit().await?;
                return Ok(Json(slot.data.clone().ok_or_else(ApiError::internal)?));
            }
            scope.tx.commit().await?;
            if names.is_empty() { return Ok(Json(json!([]))) }
            let counts = search::unread_counts(account.settings.clone(), names).await
                .map_err(super::browser::failure)?;
            let mut scope = Access::lock(&state, &actor, &headers, false).await?;
            if scope.selected(id).await? != (account, owner) { return Err(unavailable()); }
            if !full && mail_folder_grants(&mut scope.tx, id, actor.user.id).await? != granted {
                return Err(unavailable());
            }
            if let Some(slot) = counts_cache { slot.publish(&mut scope.tx, &json!(counts)).await?; }
            scope.tx.commit().await?;
            visible = counts;
        } else {
            scope.tx.commit().await?;
            if refresh_tree {
                return Ok(Json(json!({"folders":visible, "refresh":true})));
            }
        }
        return Ok(Json(Value::Array(visible)));
    };
    let limit = q.limit.unwrap_or(50);
    if q.message_ref.is_none() && limit == 0 {
        return Err(ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid mail page"));
    }
    let filters = json!({"mailbox":name,"limit":limit,"cursor":q.cursor,"subject":q.subject,
        "text":q.text,"from_address":q.from_address,"to_address":q.to_address,"since":q.since,
        "before":q.before,"flagged":q.flagged,"unread":q.unread,"has_attachments":q.has_attachments});
    let mut slot = if cacheable && !q.header_only {
        let (kind, query) = if let Some(reference) = &q.message_ref {
            ("message", json!([reference,q.body_offset.unwrap_or_default()]))
        } else { ("page", json!([filters,q.previews])) };
        Some(cache::Snapshot::lookup(&mut scope.tx, &state, id, &account, owner, kind, &query, Some(&name)).await?)
    } else { None };
    // Only the visible inbox renews a watch. Hover, search, agent tools and
    // delegated reads cannot create a subscription or a background job.
    let monitored = cacheable && q.monitor && name == "INBOX" && q.message_ref.is_none()
        && !q.header_only && (account.allowed.is_empty() || account.allowed.contains(&name));
    // A cold open must succeed before it can create recurring work. Keep
    // the first login on the foreground path alone.
    let known = slot.as_ref().is_some_and(|s| s.data.is_some());
    let epoch = if monitored && known {
        sync::viewed(&mut scope.tx, id, &actor, owner, &account).await?;
        watching::observe(&state, id, &account)
    } else { None };
    if let (Some(epoch), Some(hit), Some(checkpoint)) = (epoch, &slot, &q.checkpoint)
        && q.refresh && hit.fresh(300)
        && hit.data.as_ref().and_then(|v| hit.checkpoint(epoch, v)).as_ref() == Some(checkpoint)
    {
        scope.tx.commit().await?;
        return Ok(Json(json!({"unchanged":true})));
    }
    // Visible pages revalidate immediately while the user reads the last
    // authorized snapshot. Never extend the lifetime of a message body.
    let max_age = if q.message_ref.is_some() { 60 } else if q.monitor { 86_400 } else { 300 };
    if let Some(hit) = slot.as_mut().filter(|s| prefer && s.fresh(max_age)) {
        let refresh = q.message_ref.is_none() && !hit.fresh(15);
        let mut value = hit.data.take().ok_or_else(ApiError::internal)?;
        if refresh { value["refresh"] = json!(true); }
        scope.tx.commit().await?;
        return Ok(Json(value));
    }
    // A complete, fresh folder can answer flag filters without another IMAP
    // round trip. Never infer absence from a truncated page or partial search.
    if prefer && q.message_ref.is_none() && q.cursor.is_none()
        && (q.flagged.is_some() || q.unread.is_some()) && q.has_attachments.is_none()
        && q.text.is_empty() && q.subject.is_empty() && q.from_address.is_empty()
        && q.to_address.is_empty() && q.since.is_none() && q.before.is_none()
    {
        let mut all = filters.clone();
        all["flagged"] = Value::Null;
        all["unread"] = Value::Null;
        let mut source = cache::Snapshot::lookup(&mut scope.tx, &state, id, &account, owner,
            "page", &json!([all, q.previews]), Some(&name)).await?;
        if source.fresh(15) && let Some(mut page) = source.data.take()
            && page["truncated"] == false && let Some(rows) = page["messages"].as_array_mut()
        {
            rows.retain(|row| q.flagged.is_none_or(|v| row["flagged"] == v)
                && q.unread.is_none_or(|v| row["seen"] == !v));
            scope.tx.commit().await?;
            return Ok(Json(page));
        }
    }
    let previous = slot.as_ref().and_then(|s| s.data.as_ref()).and_then(cache::page_identity);
    let keys = scope.read_keys(id, &account, owner, &name, q.message_ref.as_deref()).await?;
    let mut result = if let Some(reference) = q.message_ref {
        if q.header_only {
            let mut row = account.header(&name, &reference).await?;
            row["mailbox"] = json!(name);
            row
        } else {
            account
                .message(&reference, q.body_offset.unwrap_or_default(), id)
                .await?
        }
    } else {
        account.search(filters, q.previews, slot.as_mut().and_then(|s| s.data.take())).await?
    };
    let mut scope = Access::lock(&state, &actor, &headers, false).await?;
    scope.recheck(id, &account, owner, &keys).await?;
    if monitored && !known {
        sync::viewed(&mut scope.tx, id, &actor, owner, &account).await?;
        watching::observe(&state, id, &account);
    }
    if let Some(slot) = slot {
        if slot.publish(&mut scope.tx, &result).await? {
            if previous.is_some() && previous != cache::page_identity(&result) {
                slot.changed(&mut scope.tx).await?;
            }
            if let Some(epoch) = epoch && let Some(checkpoint) = slot.checkpoint(epoch, &result) {
                result["checkpoint"] = json!(checkpoint);
            }
        }
    }
    scope.tx.commit().await?;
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
    // Take the account and Service locks before reading their parameters,
    // just as an authenticated mailbox selection does after a concurrent edit.
    if active_mail_agent(&mut tx, id).await.ok()? != Some(None) {
        return None;
    }
    let (account, owner) = accounts::load(&mut tx, state, id).await.ok()?;
    if user != owner {
        return None;
    }
    tx.commit().await.ok()?;
    Some(account.folders().await.is_ok() && super::smtp::check(account.smtp).await.is_ok())
}

async fn attachment(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, reference, part, _filename)): Path<(i32, String, String, String)>,
) -> Result<Response, ApiError> {
    let name = search::mailbox(&reference).map_err(|_| unavailable())?;
    let mut scope = Access::lock(&state, &actor, &headers, false).await?;
    let (account, owner) = scope.selected(id).await?;
    let keys = scope.read_keys(id, &account, owner, &name, Some(&reference)).await?;
    let data = account.bytes(&reference, Some(&part)).await?;
    let mut scope = Access::lock(&state, &actor, &headers, false).await?;
    scope.recheck(id, &account, owner, &keys).await?;
    scope.tx.commit().await?;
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
