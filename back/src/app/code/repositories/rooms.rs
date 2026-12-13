//! A room selects its own Console agent. A workspace grant permits reopening
//! that checkout but never enumerating the account's other directories.
use super::*;
use crate::app::{
    console::RepositoryListing,
    messenger::{native_history, native_preferences},
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/chat/rooms/{room_id}/repositories",
            get(discover).post(open),
        )
        .route(
            "/api/chat/rooms/{room_id}/messages/{message_id}/previews/repository",
            post(open),
        )
}

#[derive(Deserialize)]
struct Destination {
    room_id: Uuid,
    message_id: Option<Uuid>,
}

#[derive(Deserialize)]
struct Options {
    uri: Option<String>,
    agent_id: Option<i32>,
}

#[derive(Clone, Copy)]
pub(super) struct Room<'a> {
    pub(super) id: Uuid,
    viewer: Option<i32>,
    pub(super) preview: Option<(Uuid, &'a str)>,
}

pub(super) fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Resource not found.")
}

fn forbidden() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "code_discovery_forbidden")
}

fn discovery_error(error: ConsoleError) -> ApiError {
    match error {
        ConsoleError::Transport => {
            ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "code_console_unreachable")
        }
        ConsoleError::Storage => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "code_discovery_unavailable",
        ),
        _ => forbidden(),
    }
}

impl Room<'_> {
    pub(super) async fn agent(
        self,
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
    ) -> Result<i32, ApiError> {
        let user = actor.user.id;
        let denied = || ApiError::new(StatusCode::FORBIDDEN, "Chat room access denied.");
        if let Some(viewer) = self.viewer.filter(|id| *id > 0) {
            if !authorize::lock_any(tx, user, actor.role_id, &["CHAT_IMPERSONATE"]).await? {
                return Err(denied());
            }
            let global =
                authorize::lock_any(tx, user, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
            native_history::managed_viewer_room(tx, self.id, viewer, user, global)
                .await?
                .ok_or_else(denied)?;
        }
        // A linked provider identity can open a repository from a room. A
        // preview must also be tied to the exact visible native message.
        let Some((message, uri)) = self.preview else {
            return native_preferences::conversation_agent(tx, self.id, user)
                .await?
                .ok_or_else(denied);
        };
        let membership = native_history::membership(tx, self.id, user)
            .await?
            .ok_or_else(denied)?;
        if !native_history::repository::published(tx, &membership, message, uri).await? {
            return Err(missing());
        }
        Ok(membership.agent_id)
    }

    async fn owner_console(
        self,
        state: &AppState,
        actor: &Actor,
        headers: &HeaderMap,
    ) -> Result<BoundConsole, ApiError> {
        let mut tx = state.pool.begin().await?;
        actor.lock_grant(&mut tx, headers, ACCESS).await?;
        let agent = self.agent(&mut tx, actor).await?;
        let owner: i32 = sqlx::query_scalar("SELECT user_id FROM public.agents WHERE id=$1")
            .bind(agent)
            .fetch_one(&mut *tx)
            .await?;
        if owner != actor.user.id {
            return Err(forbidden());
        }
        let id = connection::runtime::select_console_account(&mut tx, agent, true)
            .await?
            .ok_or_else(forbidden)?;
        let key = state
            .encryption
            .as_deref()
            .ok_or_else(|| discovery_error(ConsoleError::Storage))?;
        let account = BoundConsole::resolve(&mut tx, id, agent, key)
            .await
            .map_err(discovery_error)?;
        tx.commit().await?;
        Ok(account)
    }
}

async fn discover(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<Options>,
) -> Result<Json<RepositoryListing>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    let room = Room {
        id,
        viewer: query.agent_id,
        preview: None,
    };
    let console = room.owner_console(&state, &actor, &headers).await?;
    // No DB lock spans SFTP. Discard paths if access or the account changed.
    let listing = console.list_repositories().await.map_err(discovery_error)?;
    let current = room.owner_console(&state, &actor, &headers).await?;
    if !console.same_account(&current) {
        return Err(forbidden());
    }
    Ok(Json(listing))
}

async fn open(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(destination): Path<Destination>,
    Query(query): Query<Options>,
) -> Result<Json<Workspace>, ApiError> {
    actor.require_active_web_session(&headers)?;
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    let body = Repository {
        uri: query.uri.ok_or_else(invalid)?,
    };
    if body.uri.chars().count() > 4096 {
        return Err(invalid());
    }
    let room = Room {
        id: destination.room_id,
        viewer: query.agent_id,
        preview: destination.message_id.map(|id| (id, body.uri.as_str())),
    };
    let mut tx = state.pool.begin().await?;
    let agent = room.agent(&mut tx, &actor).await?;
    tx.commit().await?;
    register_for(&state, &actor, &headers, agent, &body, Some(room)).await
}
