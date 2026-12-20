//! Admission and atomic persistence of a new native Document.

use axum::{
    Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
    websocket,
};

const EDIT: &[&str] = &["DOCUMENT_EDIT"];

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/documents", post(create))
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum OwnerKind {
    User,
    Agent,
}

use super::formats::Format;

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum RequestedFormat {
    Native(Format),
    Plugin(String),
}

impl Default for RequestedFormat {
    fn default() -> Self { Self::Native(Format::Text) }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    owner_kind: OwnerKind,
    owner_id: i32,
    actor_agent_id: Option<i32>,
    title: String,
    #[serde(default)]
    pub(super) document_format: RequestedFormat,
    #[serde(default)]
    folder: String,
    import_from: Option<super::import::Reference>,
}

struct Owner {
    user: Option<i32>,
    agent: Option<i32>,
}

enum Purpose {
    Ordinary,
    GoalTracking(Uuid),
    ChatRoom(Uuid),
}

struct NewDocument<'a> {
    owner: Owner,
    title: &'a str,
    folder: &'a str,
    format: Format,
    initial_source: Option<InitialSource<'a>>,
    purpose: Purpose,
}

/// Persist the admitted source, search projection and creation receipt in
/// the same INSERT. Only the public create endpoint needs a full HTTP row.
#[derive(Clone, Copy)]
pub(super) struct InitialSource<'a> {
    pub content: &'a str,
    pub search: &'a str,
    pub pending: bool,
    pub key: Option<&'a str>,
    pub fingerprint: Option<&'a str>,
    pub work: Option<Uuid>,
}

#[derive(sqlx::FromRow)]
struct Created {
    id: Uuid,
    revision: i32,
    updated_at: Option<Value>,
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Input>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    let Json(input) = body.map_err(|_| invalid("Invalid document creation"))?;
    managed(state, actor, headers, input, None).await
}

pub(super) async fn managed(
    state: AppState,
    actor: Actor,
    headers: HeaderMap,
    mut input: Input,
    mut imported: Option<super::import::Prepared>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let title = input.title.trim();
    if title.is_empty() || input.title.chars().count() > 500 || title.contains('\0') {
        return Err(invalid(
            "A document title is required and cannot exceed 500 characters.",
        ));
    }
    let folder = super::logical_folder::normalize(&input.folder)?;
    if input.owner_id < 1 || input.actor_agent_id.is_some_and(|id| id < 1) {
        return Err(invalid("Invalid document owner or editor"));
    }
    if matches!(input.owner_kind, OwnerKind::Agent) && input.actor_agent_id != Some(input.owner_id)
    {
        return Err(invalid("The owner Agent must also be the initial editor."));
    }
    let new_id = Uuid::new_v4();
    if let Some(reference) = &input.import_from {
        if imported.is_some()
            || reference.agent_id < 1
            || reference.uri.is_empty()
            || reference.uri.chars().count() > 4096
        {
            return Err(invalid("Invalid source resource."));
        }
        if headers
            .get("x-editorial-profile-version")
            .and_then(|v| v.to_str().ok())
            != Some("1")
        {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Editorial HTML profile 1 is required.",
            ));
        }
        if reference.document().is_none() {
            let (format, prepared) = reference.prepare_file(&state, &actor).await?;
            input.document_format = RequestedFormat::Native(format);
            imported = Some(prepared);
        }
    }
    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, &headers, EDIT).await?;
    if let Some(reference) = &input.import_from {
        lock_managed_agent(&mut tx, &actor, reference.agent_id).await?;
        if let Some(id) = reference.document() {
            let (format, prepared) = reference.copy_document(&mut tx, &actor, id, new_id).await?;
            input.document_format = RequestedFormat::Native(format);
            imported = Some(prepared);
        }
    }
    if !matches!(input.document_format, RequestedFormat::Native(Format::Data))
        && (!super::safety::safe_text(title) || !super::safety::safe_text(&folder))
    {
        return Err(invalid(
            "Memory content contains credential-like material; redact it before storing.",
        ));
    }

    if let Some(editor) = input.actor_agent_id
        && input.import_from.as_ref().is_none_or(|reference| reference.agent_id != editor)
    {
        lock_managed_agent(&mut tx, &actor, editor).await?;
    }
    let owner = match input.owner_kind {
        OwnerKind::User => {
            lock_owner_user(&mut tx, &actor, input.owner_id).await?;
            Owner {
                user: Some(input.owner_id),
                agent: None,
            }
        }
        OwnerKind::Agent => Owner {
            user: None,
            agent: Some(input.owner_id),
        },
    };
    let (initial_source, limit) = if let Some(prepared) = &imported {
        let (source, limit) = prepared.admit(&mut tx).await?;
        (Some(source), limit)
    } else {
        (None, 0)
    };
    // At creation the private document has precisely one owner and no grants.
    let mine = owner.agent.is_some() || owner.user == Some(actor.user.id);
    let is_data = matches!(input.document_format, RequestedFormat::Native(Format::Data));
    let id = new_id;
    let upload = match input.document_format {
        RequestedFormat::Native(format) => {
            persist(&mut tx, Some(actor.user.id), id, NewDocument {
                owner, title, folder: &folder, format, initial_source, purpose: Purpose::Ordinary,
            }).await?;
            None
        }
        RequestedFormat::Plugin(code) => {
            Some(super::plugin_content::create(
                &mut tx, id, actor.user.id, owner.user, owner.agent, title, &folder, &code,
            ).await?)
        }
    };
    let mut projection: Value = sqlx::query_scalar(concat!("SELECT ", include_str!("public-fields.sql"),
        " FROM public.documents d CROSS JOIN (SELECT $2::boolean AS allowed, $2::boolean AS can_write, 0 AS global_access) a WHERE d.id = $1"
    )).bind(id).bind(mine).fetch_one(&mut *tx).await?;
    super::source::normalize_dates(&mut projection)?;
    use crate::core::events::Fact;
    if let Some(upload) = upload {
        upload.commit(tx, Fact::DocumentCreated).await?;
    } else if let Some(prepared) = imported {
        let facts = vec![Fact::DocumentCreated, Fact::DocumentImported];
        prepared.finish(tx, id, limit, &mut projection, facts).await?;
    } else {
        crate::core::events::commit(tx, vec![Fact::DocumentCreated]).await?;
    }
    if !is_data
        && crate::app::memory::enqueue_document_projection(&state.pool, id)
            .await
            .is_err()
    {
        tracing::warn!("Memory Document creation observer failed");
    }
    Ok((StatusCode::CREATED, Json(projection)))
}

pub(super) async fn lock_managed_agent(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    id: i32,
) -> Result<bool, ApiError> {
    let user = crate::app::agent::lock_manager(tx, id).await?;
    if user == Some(actor.user.id) {
        return Ok(false);
    }
    if user.is_some()
        && authorize::lock_any(tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?
    {
        return Ok(true);
    }
    Err(ApiError::new(StatusCode::NOT_FOUND, "Agent not found"))
}

async fn lock_owner_user(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    id: i32,
) -> Result<(), ApiError> {
    let active = crate::core::user::lock_active(tx, id).await?;
    if active.is_none() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "User not found"));
    }
    if id != actor.user.id
        && !authorize::lock_any(
            tx,
            actor.user.id,
            actor.role_id,
            &["DOCUMENT_ASSIGN_ALL_USERS"],
        )
        .await?
    {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "User owner denied"));
    }
    Ok(())
}

pub(super) async fn agent_document(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    title: &str,
    source: InitialSource<'_>,
    format: Format,
) -> Result<Uuid, ApiError> {
    let created = persist(
        tx,
        None,
        Uuid::new_v4(),
        NewDocument {
            owner: Owner {
                user: None,
                agent: Some(agent),
            },
            title,
            folder: "",
            format,
            initial_source: Some(source),
            purpose: Purpose::Ordinary,
        },
    )
    .await?;
    Ok(created.id)
}

async fn persist(
    tx: &mut Transaction<'_, Postgres>,
    creator: Option<i32>,
    id: Uuid,
    input: NewDocument<'_>,
) -> Result<Created, ApiError> {
    let share = Uuid::new_v4();
    let pointer = Uuid::new_v4().to_string();
    let (format, media, initial, profile) = input.format.initial();
    let source = input.initial_source;
    let content = source.map_or(initial, |value| value.content);
    let digest = hex::encode(Sha256::digest(content));
    let data = matches!(input.format, Format::Data);
    let protected = matches!(input.purpose, Purpose::GoalTracking(_));
    let keywords = if protected {
        json!(["goal", "tracking"])
    } else {
        json!([])
    };
    let metadata = if let Purpose::GoalTracking(goal_id) = input.purpose {
        json!({"goal_id":goal_id,"goal_document_kind":"tracking"})
    } else if let Purpose::ChatRoom(room) = input.purpose {
        json!({"conversation_room_id":room})
    } else if input.folder.is_empty() {
        json!({})
    } else {
        json!({"document_path":input.folder})
    };
    let (summary_pointer, summary_media, search) = if data {
        (Uuid::new_v4().to_string(), "text/plain", content)
    } else {
        (String::new(), "text/html", "")
    };
    let (author_user, author_agent) = if input.initial_source.is_some() && creator.is_some() {
        (creator, None)
    } else {
        (
            input
                .owner
                .user
                .and_then(|owner| if data { Some(owner) } else { creator }),
            input.owner.agent,
        )
    };
    sqlx::query(
        "INSERT INTO public.share_configs(id,resource_kind,created_by) VALUES($1,'document',$2)",
    )
    .bind(share)
    .bind(creator)
    .execute(&mut **tx)
    .await?;
    let created = sqlx::query_as(
        "INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,owner_agent_id,
           document_format,provider_code,resource_id,content,media_type,content_profile_version,content_hash,
           size_bytes,metadata,created_by,summary_resource_id,summary_media_type,search_text,keywords,deletion_protected,
           summary_pending,creation_key,creation_fingerprint)
         VALUES($1,$2,'document',$3,$4,$5,$6,'native',$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22)
         RETURNING id,revision,to_jsonb(updated_at) AS updated_at",
    ).bind(id).bind(share).bind(input.title).bind(input.owner.user).bind(input.owner.agent)
        .bind(format).bind(&pointer).bind(content).bind(media).bind(profile).bind(&digest)
        .bind(content.len() as i64).bind(&metadata).bind(creator)
        .bind(summary_pointer).bind(summary_media).bind(source.map_or(search, |value| value.search))
        .bind(keywords).bind(protected).bind(source.is_some_and(|value| value.pending))
        .bind(source.and_then(|value| value.key)).bind(source.and_then(|value| value.fingerprint))
        .fetch_one(&mut **tx).await?;
    sqlx::query(
        "INSERT INTO public.document_revisions(id,document_id,revision,provider_code,resource_id,content,
           content_hash,document_content_version,content_type,media_type,content_profile_version,title,
           metadata,author_agent_id,author_user_id,work_id)
         VALUES($1,$2,1,'native',$3,$4,$5,true,'text',$6,$7,$8,$9,$10,$11,$12)",
    ).bind(Uuid::new_v4()).bind(id).bind(&pointer).bind(content).bind(&digest).bind(media).bind(profile)
        .bind(input.title).bind(if data {json!({})} else {metadata}).bind(author_agent).bind(author_user)
        .bind(source.and_then(|value| value.work)).execute(&mut **tx).await?;

    let mut notice = json!({"id":id,"node_kind":"document","owner_agent_id":input.owner.agent,
        "owner_user_id":input.owner.user,"revision":1,"lock_version":1,"media_type":media,
        "content_profile":if protected { "rich-text" } else { "document" },"content_profile_version":profile});
    if data {
        if let Some(fields) = notice.as_object_mut() {
            fields.remove("media_type");
            fields.remove("content_profile");
            fields.remove("content_profile_version");
        }
        websocket::notify(tx, "document.update", None, notice).await?;
        websocket::notify(tx, "document.invalidate", None, json!({})).await?;
    } else {
        websocket::notify(tx, "document.create", None, notice).await?;
    }

    Ok(created)
}

pub(super) async fn persist_data(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    owner_agent_id: Option<i32>,
    title: &str,
    source: InitialSource<'_>,
) -> Result<Uuid, ApiError> {
    let document = persist(
        tx,
        Some(actor.user.id),
        Uuid::new_v4(),
        NewDocument {
            owner: Owner {
                user: owner_agent_id.is_none().then_some(actor.user.id),
                agent: owner_agent_id,
            },
            title,
            folder: "",
            format: Format::Data,
            initial_source: Some(source),
            purpose: Purpose::Ordinary,
        },
    )
    .await?;
    Ok(document.id)
}

/// Create the native protected tracking resource inside an authorized Goal
/// transaction. The caller owns Goal privileges and locks the selected owner.
pub(crate) async fn create_goal_tracking(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    goal_id: Uuid,
    owner_agent_id: i32,
    title: &str,
) -> Result<Uuid, ApiError> {
    create_goal_tracking_as(tx, actor.user.id, goal_id, owner_agent_id, title).await
}

/// A background repair has no human author. The owner remains the locked agent.
pub(crate) async fn create_goal_tracking_as(
    tx: &mut Transaction<'_, Postgres>,
    operator: impl Into<Option<i32>>,
    goal_id: Uuid,
    owner_agent_id: i32,
    title: &str,
) -> Result<Uuid, ApiError> {
    let goal_title = title.trim();
    let title = format!("{goal_title} — Suivi");
    if goal_title.is_empty()
        || title.chars().count() > 500
        || title.contains('\0')
        || !super::safety::safe_text(&title)
    {
        return Err(invalid("Invalid Goal tracking document title."));
    }
    let document = persist(
        tx,
        operator.into(),
        Uuid::new_v4(),
        NewDocument {
            owner: Owner {
                user: None,
                agent: Some(owner_agent_id),
            },
            title: &title,
            folder: "",
            format: Format::Text,
            initial_source: None,
            purpose: Purpose::GoalTracking(goal_id),
        },
    )
    .await?;
    Ok(document.id)
}

fn invalid(message: &str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

/// Create the first revision and its room reference in the same transaction.
/// Chat has already checked membership and DOCUMENT_EDIT for this role.
pub(crate) async fn create_room_document(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    room: Uuid,
    agent: i32,
    title: &str,
) -> Result<Value, ApiError> {
    let title = title.trim();
    if title.is_empty()
        || title.chars().count() > 500
        || title.contains('\0')
        || !super::safety::safe_text(title)
    {
        return Err(invalid("Invalid Chat document title."));
    }
    // Chat locked the member's room and resolved the owner from its connection.
    // The caller cannot choose an owner and receives no implicit read grant.
    let document = persist(
        tx,
        Some(actor.user.id),
        Uuid::new_v4(),
        NewDocument {
            owner: Owner {
                user: None,
                agent: Some(agent),
            },
            title,
            folder: "",
            format: Format::Text,
            initial_source: None,
            purpose: Purpose::ChatRoom(room),
        },
    )
    .await?;
    let id = document.id;
    crate::app::memory::stage_document_structure(tx, &[id], &[]).await?;
    Ok(json!({
        "id":id,"uri":format!("document://{id}"),"label":title,
        "revision":document.revision,"updated_at":document.updated_at,"source_work_id":null,
    }))
}
