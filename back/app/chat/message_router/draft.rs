//! Private native Chat drafts, scoped to the current authenticated session.

use axum::{
    Json, Router,
    extract::{Path, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

use super::{
    Actor, ApiError, AppState, MessageCreate, Rejection, SEND, Tx, authorize, journal,
    lock_chat_grant, lock_human_dialogue_for_role,
};
use crate::app::harness::contracts::InferenceError;

#[cfg(target_os = "linux")]
mod files;
mod promote;
#[cfg(target_os = "linux")]
mod upload;
use promote::alias;
pub(super) use promote::{claim_image, release_image};
#[cfg(target_os = "linux")]
pub(super) use upload::Incoming;

const CONFLICT: &str = "Draft changed in another session; the local draft was preserved.";

/// Drafts and private uploads share the Python tables. Publishing a message
/// with attachments stays with the worker that owns message submission.
pub(crate) fn snapshot_routes() -> Router<AppState> {
    private_routes(Some("/data/chat".into()))
}

pub(super) fn private_routes(chat_root: Option<std::path::PathBuf>) -> Router<AppState> {
    let routes = Router::new().route("/api/chat/rooms/{room_id}/draft", get(read).put(write));
    #[cfg(target_os = "linux")]
    let routes = routes.merge(files::routes(chat_root));
    routes
}

pub(super) fn routes() -> Router<AppState> {
    let routes = private_routes(None);
    #[cfg(target_os = "linux")]
    let routes = routes.route(
        "/api/chat/rooms/{room_id}/attachments",
        axum::routing::post(upload::direct)
            .layer(axum::extract::DefaultBodyLimit::max(1_001_300_000)),
    );
    routes
}

#[derive(Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Content {
    client_message_id: Uuid,
    #[serde(default)]
    text: String,
    #[serde(default)]
    files: Vec<File>,
    #[serde(default)]
    resources: Vec<Resource>,
    #[serde(default = "default_effort")]
    effort: u8,
    topic_id: Option<Uuid>,
    reply_to_message_id: Option<Uuid>,
}

fn default_effort() -> u8 {
    2
}

impl Content {
    fn validate(&self) -> Result<(), Rejection> {
        if self.text.chars().count() > 100_000
            || self.effort > 5
            || self.files.len() > 20
            || self.resources.len() > 20
            || self
                .files
                .iter()
                .any(|file| file.name.chars().count() > 512 || file.mime.chars().count() > 255)
            || self.resources.iter().any(|resource| {
                resource.uri.chars().count() > 8192 || resource.name.chars().count() > 512
            })
        {
            return Err(Rejection::Invalid("Invalid Chat draft content."));
        }
        Ok(())
    }
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct File {
    key: Uuid,
    name: String,
    size: u64,
    mime: String,
    #[serde(default)]
    uploaded: bool,
}

#[derive(Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Resource {
    uri: String,
    name: String,
}

#[derive(Serialize)]
struct Snapshot {
    revision: i32,
    content: Option<Content>,
}

#[derive(Deserialize)]
struct Update {
    expected_revision: i32,
    mutation_key: Uuid,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    content: Option<Content>,
}

#[derive(FromRow)]
struct Draft {
    id: i32,
    revision: i32,
    mutation_key: Option<Uuid>,
    last_sent_key: Option<Uuid>,
    payload: String,
}

impl Draft {
    fn content(&self) -> Result<Option<Content>, Rejection> {
        if self.payload == "{}" {
            return Ok(None);
        }
        serde_json::from_str(&self.payload)
            .map(Some)
            .map_err(|_| Rejection::Inference(InferenceError::Storage))
    }
}

#[derive(Clone, Copy)]
struct Scope<'a> {
    room: Uuid,
    user: i32,
    family: &'a str,
}

impl<'a> Scope<'a> {
    fn for_actor(actor: &'a Actor, room: Uuid) -> Self {
        Self {
            room,
            user: actor.user.id,
            family: actor.session_family.as_deref().unwrap_or_default(),
        }
    }
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    Path(room): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Snapshot>, DraftHttpError> {
    let mut db = authorize_draft(&state, &actor, room, &headers).await?;
    let row = lock_draft(&mut db, Scope::for_actor(&actor, room)).await?;
    let result = snapshot(row.as_ref())?;
    db.commit().await?;
    Ok(Json(result))
}

async fn write(
    State(state): State<AppState>,
    actor: Actor,
    Path(room): Path<Uuid>,
    headers: HeaderMap,
    input: Result<Json<Update>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Snapshot>, DraftHttpError> {
    let mut db = authorize_draft(&state, &actor, room, &headers).await?;
    let Json(input) = input.map_err(|_| Rejection::Invalid("Invalid Chat draft content."))?;
    let mut retired = Vec::new();
    let mut facts = Vec::new();
    let result = save(&mut db, Scope::for_actor(&actor, room), input, &mut retired, &mut facts).await?;
    crate::core::events::commit(db, facts).await?;
    #[cfg(target_os = "linux")]
    files::purge(&state.pool, retired).await;
    Ok(Json(result))
}

enum DraftHttpError {
    Api(ApiError),
    Domain(Rejection),
}

impl From<sqlx::Error> for DraftHttpError {
    fn from(error: sqlx::Error) -> Self {
        Self::Api(error.into())
    }
}

impl IntoResponse for DraftHttpError {
    fn into_response(self) -> Response {
        match self {
            Self::Api(error) => error.into_response(),
            Self::Domain(error) => error.into_response(),
        }
    }
}

impl From<Rejection> for DraftHttpError {
    fn from(error: Rejection) -> Self {
        Self::Domain(error)
    }
}

async fn authorize_draft(
    state: &AppState,
    actor: &Actor,
    room: Uuid,
    headers: &HeaderMap,
) -> Result<Tx<'static>, DraftHttpError> {
    authorize::require_any(&state.pool, actor, headers, &[SEND])
        .await
        .map_err(DraftHttpError::Api)?;
    let mut db = state.pool.begin().await?;
    let agent = match journal::lock_draft_target(&mut db, room, actor.user.id)
        .await
        .map_err(Rejection::Inference)?
    {
        Some(target) => target.agent_id,
        // Historical Chat identities can predate the linked account column.
        // Require the native user:<id> owner even if the room cannot send.
        None => crate::app::messenger::native_history::direct_room_agent(
            &mut db, room, actor.user.id,
        )
        .await?
        .ok_or(Rejection::Denied)?,
    };
    if lock_chat_grant(&mut db, actor, SEND).await?.is_none()
        || !lock_human_dialogue_for_role(&mut db, agent, actor.user.id, actor.role_id)
            .await?
    {
        return Err(Rejection::Denied.into());
    }
    if !journal::channel_enabled(&mut db).await? {
        return Err(Rejection::Disabled.into());
    }
    Ok(db)
}

fn snapshot(row: Option<&Draft>) -> Result<Snapshot, Rejection> {
    if let Some(row) = row {
        return Ok(Snapshot {
            revision: row.revision,
            content: row.content()?,
        });
    }
    Ok(Snapshot {
        revision: 0,
        content: None,
    })
}

async fn save(
    db: &mut Tx<'_>,
    scope: Scope<'_>,
    input: Update,
    retired: &mut Vec<Uuid>,
    facts: &mut Vec<crate::core::events::Fact>,
) -> Result<Snapshot, Rejection> {
    if input.expected_revision < 0 {
        return Err(Rejection::Invalid("A valid draft revision is required."));
    }
    if let Some(content) = &input.content {
        content.validate()?;
    }
    let row = lock_draft(db, scope).await?;
    if row
        .as_ref()
        .is_some_and(|row| row.mutation_key == Some(input.mutation_key))
    {
        return snapshot(row.as_ref());
    }
    let current = snapshot(row.as_ref())?;
    if current.revision != input.expected_revision || current.revision == i32::MAX {
        return Err(Rejection::DraftConflict(CONFLICT));
    }
    if input.content.as_ref().is_some_and(|content| {
        row.as_ref().and_then(|row| row.last_sent_key) == Some(content.client_message_id)
    }) {
        return Err(Rejection::DraftConflict(
            "This draft has already been published.",
        ));
    }
    let old = current.content.as_ref();
    let new = input.content.as_ref();
    let previous = old.map(|item| item.files.as_slice()).unwrap_or_default();
    let selected = new.map(|item| item.files.as_slice()).unwrap_or_default();
    if previous != selected {
        #[cfg(target_os = "linux")]
        files::reconcile(db, scope, previous, selected, retired).await?;
        #[cfg(not(target_os = "linux"))]
        return Err(Rejection::Unsupported);
    }
    use crate::core::events::Fact;
    if old != new {
        facts.push(if new.is_some() { Fact::ChatDraftSaved } else { Fact::ChatDraftCleared });
    }
    if selected.iter().any(|file| !previous.iter().any(|old| old.key == file.key)) {
        facts.push(Fact::ChatDraftFileAdded);
    }
    if previous.iter().any(|file| !selected.iter().any(|new| new.key == file.key)) {
        facts.push(Fact::ChatDraftFileRemoved);
    }
    let revision = current.revision + 1;
    let payload = input
        .content
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|_| Rejection::Inference(InferenceError::Storage))?
        .unwrap_or_else(|| "{}".into());
    let updated = sqlx::query(
        "INSERT INTO public.chat_drafts AS draft (user_id, room_id, session_key, revision, payload, mutation_key)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT ON CONSTRAINT uq_chat_draft_user_room_session DO UPDATE
         SET revision = EXCLUDED.revision, payload = EXCLUDED.payload, mutation_key = EXCLUDED.mutation_key
         WHERE draft.revision = $7",
    ).bind(scope.user).bind(scope.room).bind(scope.family).bind(revision).bind(payload).bind(input.mutation_key)
        .bind(current.revision).execute(&mut **db).await?;
    if updated.rows_affected() != 1 {
        return Err(Rejection::DraftConflict(CONFLICT));
    }
    Ok(Snapshot {
        revision,
        content: input.content,
    })
}

async fn scoped(db: &mut Tx<'_>, scope: Scope<'_>) -> Result<Option<Draft>, sqlx::Error> {
    sqlx::query_as::<_, Draft>(
        "SELECT id, revision, mutation_key, last_sent_key, payload FROM public.chat_drafts
         WHERE user_id = $1 AND room_id = $2 AND session_key = $3 FOR UPDATE",
    )
    .bind(scope.user)
    .bind(scope.room)
    .bind(scope.family)
    .fetch_optional(&mut **db)
    .await
}

/// The first authenticated browser to open a pre-upgrade draft adopts both the
/// snapshot and its existing file references while keeping the storage aliases.
async fn lock_draft(db: &mut Tx<'_>, scope: Scope<'_>) -> Result<Option<Draft>, sqlx::Error> {
    let current = scoped(db, scope).await?;
    if current.is_some() || scope.family.is_empty() {
        return Ok(current);
    }
    let legacy = scoped(
        db,
        Scope {
            family: "",
            ..scope
        },
    )
    .await?;
    if let Some(row) = &legacy {
        sqlx::query("UPDATE public.chat_drafts SET session_key = $2 WHERE id = $1")
            .bind(row.id)
            .bind(scope.family)
            .execute(&mut **db)
            .await?;
    }
    sqlx::query("UPDATE public.chat_draft_files SET session_key = $3 WHERE user_id = $1 AND room_id = $2 AND session_key = ''")
        .bind(scope.user).bind(scope.room).bind(scope.family).execute(&mut **db).await?;
    // A concurrent Python upload may already have adopted the same row
    // while we waited on the legacy key. Re-read the destination in that case.
    if legacy.is_none() {
        return scoped(db, scope).await;
    }
    Ok(legacy)
}

pub(super) enum Completion {
    Preserve,
    Clear(i32),
    EmptyRevision,
}

pub(super) async fn finish(
    db: &mut Tx<'_>,
    actor: &Actor,
    room: Uuid,
    completion: Completion,
    client: Uuid,
) -> Result<(), sqlx::Error> {
    match completion {
        Completion::Preserve => {}
        Completion::Clear(id) => {
            sqlx::query(
                "UPDATE public.chat_drafts SET revision = revision + 1, payload = '{}',
                     last_sent_key = $2, mutation_key = NULL WHERE id = $1",
            )
            .bind(id)
            .bind(client)
            .execute(&mut **db)
            .await?;
        }
        Completion::EmptyRevision => {
            let scope = Scope::for_actor(actor, room);
            sqlx::query(
                "INSERT INTO public.chat_drafts AS draft (user_id, room_id, session_key, revision, payload, last_sent_key)
                 VALUES ($1, $2, $3, 1, '{}', $4)
                 ON CONFLICT ON CONSTRAINT uq_chat_draft_user_room_session DO UPDATE
                 SET revision = 1, last_sent_key = EXCLUDED.last_sent_key, mutation_key = NULL
                 WHERE draft.revision = 0 AND draft.payload = '{}'",
            ).bind(scope.user).bind(scope.room).bind(scope.family).bind(client).execute(&mut **db).await?;
        }
    }
    Ok(())
}

pub(super) async fn verify(
    db: &mut Tx<'_>,
    actor: &Actor,
    room: Uuid,
    body: &MessageCreate,
    upload: Option<&serde_json::Value>,
) -> Result<(Completion, Option<Uuid>), Rejection> {
    let key = body.draft_key();
    if body.draft_revision.is_none() && key.is_none() {
        return Ok((Completion::Preserve, None));
    }
    let saved = lock_draft(db, Scope::for_actor(actor, room)).await?;
    let Some(revision) = body.draft_revision else {
        return Ok((Completion::Preserve, key));
    };
    let explicit = body.draft_file_keys.is_some();
    let Some(saved) = saved else {
        return if explicit {
            Ok((
                if revision == 0 {
                    Completion::EmptyRevision
                } else {
                    Completion::Preserve
                },
                key,
            ))
        } else {
            Err(Rejection::DraftConflict("Draft changed before sending."))
        };
    };
    let content = saved.content()?;
    let same_snapshot = content
        .as_ref()
        .is_some_and(|item| item.client_message_id == body.client_message_id);
    let files = content
        .as_ref()
        .map(|item| item.files.as_slice())
        .unwrap_or_default();
    let selected = key.is_some_and(|id| files.iter().any(|file| file.key == id));
    if saved.revision != revision as i32 && (!explicit || !same_snapshot) {
        // Never consume an upload referenced by a newer, unrelated draft.
        return if selected {
            Err(Rejection::DraftConflict(CONFLICT))
        } else if explicit {
            Ok((Completion::Preserve, key))
        } else {
            Err(Rejection::DraftConflict("Draft changed before sending."))
        };
    }
    if !explicit && !same_snapshot {
        return Err(Rejection::DraftConflict(
            "Draft identity changed before sending.",
        ));
    }
    if saved.revision == i32::MAX {
        return Err(Rejection::DraftConflict(CONFLICT));
    }
    if let ([file], Some(upload)) = (files, upload) {
        if !same_snapshot || saved.revision != revision as i32 {
            return Ok((Completion::Preserve, None));
        }
        // The composer may send before its private upload completes. Reuse an
        // identical upload if it won the race, otherwise publish the staged bytes.
        if upload["name"] != file.name || upload["size"] != file.size {
            return Err(Rejection::DraftConflict(CONFLICT));
        }
        let scope = Scope::for_actor(actor, room);
        let existing = sqlx::query_scalar::<_, bool>(
            "SELECT f.sha256=$5 AND f.media_type=$6 AND f.name=$7
             FROM public.chat_draft_files d JOIN public.files f ON f.id=d.file_id
             WHERE d.id=$1 AND d.user_id=$2 AND d.room_id=$3 AND d.session_key=$4 FOR SHARE OF d,f",
        )
        .bind(file.key)
        .bind(scope.user)
        .bind(room)
        .bind(scope.family)
        .bind(upload["sha256"].as_str())
        .bind(upload["mime"].as_str())
        .bind(&file.name)
        .fetch_optional(&mut **db)
        .await?;
        return match existing {
            Some(false) => Err(Rejection::DraftConflict(CONFLICT)),
            _ => Ok((Completion::Clear(saved.id), existing.map(|_| file.key))),
        };
    }
    match files {
        [] if key.is_some() && content.is_some() && !same_snapshot => {
            Ok((Completion::Preserve, key))
        }
        [] => Ok((Completion::Clear(saved.id), key)),
        [file] if selected || !explicit => Ok((Completion::Clear(saved.id), Some(file.key))),
        _ if explicit && !selected => Ok((Completion::Preserve, key)),
        _ => Err(Rejection::Unsupported),
    }
}
