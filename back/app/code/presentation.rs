//! Present a checkout in a live personal Chat. Registration is confined to
//! the Console owner and never opens an editor or restores a revoked grant.
use super::{
    displays::{self, Display},
    repositories,
};
use crate::app::{
    inference::contracts::InferenceError, messenger::native_input,
    services::native_capabilities as caps,
};
use crate::core::{authorize, crypto::Encryption, websocket};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
type Tx<'a> = Transaction<'a, Postgres>;

type DisplayCheck = for<'a, 'db> fn((&'a mut Tx<'db>, Uuid, Uuid, i32))
    -> crate::core::events::Reply<'a, Result<Option<bool>, sqlx::Error>>;
pub(crate) static CURRENT_FOR_DISPLAY: crate::core::events::Request<DisplayCheck> =
    crate::core::events::Request::new("code.current_for_display");

const DENIED: InferenceError = InferenceError::Forbidden;
const BAD: InferenceError =
    InferenceError::InvalidRequest("Use galaris://code/<uuid> or a console:// directory and a relative file name.");
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

#[derive(Serialize)]
pub(crate) struct Scope {
    pub room: Uuid,
    pub agent: i32,
    pub user: i32,
    pub round: Uuid,
    pub work: Option<Uuid>,
    pub service: i32,
    pub connection: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    repository: String,
    file: Option<String>,
    view: Option<String>,
}
pub(super) fn valid_file(path: &str) -> bool {
    // Only persisted displays use code_display_requests.file (varchar(1024)).
    path.chars().count() <= 1024 && relative_file(path)
}

pub(super) fn relative_file(path: &str) -> bool {
    !path.starts_with('/')
        && !path.contains('\\')
        && !path.chars().any(|ch| ch < ' ')
        && !path.split('/').any(|p| p == "..")
}

fn workspace_id(reference: &str) -> Option<Uuid> {
    let (scheme, locator) = reference.trim().split_once("://")?;
    let (kind, id) = locator.split_once('/')?;
    if !scheme.eq_ignore_ascii_case("galaris") || !kind.eq_ignore_ascii_case("code") {
        return None;
    }
    Uuid::parse_str(id.trim_matches('/')).ok()
}

pub(crate) fn schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["repository"],"properties":{
        "repository":{"type":"string","description":"A galaris://code/<uuid> reference or a console:// directory in the agent's Git checkout."},
        "file":{"type":["string","null"],"maxLength":1024},
        "view":{"type":"string","enum":["changes","files"],"default":"changes"}
    }})
}

impl Scope {
    pub(crate) async fn admit(
        tx: &mut Tx<'_>,
        agent: i32,
        user: i32,
        room: Uuid,
        round: Uuid,
        work: Option<Uuid>,
    ) -> Result<Self, InferenceError> {
        if !authorize::lock_any(tx, user, None, &["CODE_ACCESS"])
            .await
            .map_err(storage)?
            || !(displays::permitted(tx, agent, user, None)
                .await
                .map_err(storage)?
                || crate::app::console::SelectedConsole::for_agent(tx, agent, false)
                    .await
                    .map_err(storage)?
                    .is_some_and(|selected| selected.owner == user))
        {
            return Err(DENIED);
        }
        let (service, connection) =
            caps::room_account(tx, agent, Some(&caps::REPOSITORY_SHOW)).await?;
        // Chat already holds the room FOR SHARE. Upgrading it here can deadlock
        // with a read receipt holding the room and waiting for the sender row.
        // Work resolves its origin separately and still needs the room lock.
        let target = if work.is_some() {
            native_input::lock_target(tx, room, user).await?
        } else {
            native_input::text_target(tx, room, user).await?
        }
        .ok_or(DENIED)?;
        if target.connection_id != connection
            || target.agent_id != agent
            || target.topic_id.is_some()
        {
            return Err(DENIED);
        }
        Ok(Self {
            room,
            agent,
            user,
            round,
            work,
            service,
            connection,
        })
    }
    pub(crate) async fn show(
        &self,
        tx: &mut Tx<'_>,
        args: Value,
        prior: Option<&Value>,
        key: Option<&Encryption>,
    ) -> Result<Value, InferenceError> {
        let Request {
            repository,
            file,
            view,
        } = serde_json::from_value(args).map_err(|_| BAD)?;
        let file = file.filter(|path| !path.is_empty());
        let view = view.as_deref().unwrap_or("changes");
        if !matches!(view, "files" | "changes") || file.as_deref().is_some_and(|s| !valid_file(s)) {
            return Err(BAD);
        }
        let directory = repositories::console_directory(&repository);
        let workspace = match (&directory, prior) {
            (None, _) => workspace_id(&repository).ok_or(BAD)?,
            // Replay verifies the sealed source, exact workspace and durable
            // display below. It must not probe SSH or create grants again.
            (Some(_), Some(receipt)) => receipt["uri"]
                .as_str()
                .and_then(workspace_id)
                .ok_or(DENIED)?,
            (Some(path), None) => {
                Box::pin(repositories::present_console(
                    tx,
                    self.agent,
                    self.user,
                    path.clone(),
                    key.ok_or(DENIED)?,
                ))
                .await?
            }
        };
        if !displays::permitted(tx, self.agent, self.user, Some(workspace))
            .await
            .map_err(storage)?
        {
            return Err(DENIED);
        }
        let result = |status: &str| {
            let mut receipt = json!({"status":status,"room_id":self.room,"uri":format!("galaris://code/{workspace}")});
            if directory.is_some() {
                receipt["source"] = json!(repository);
            }
            receipt
        };
        let display = Display { workspace, room: self.room, work: self.work, file: file.as_deref(), view };
        if let Some(prior) = prior {
            let exists = display.recorded(tx).await.map_err(storage)?;
            if !exists
                || (*prior != result("requested")
                    && !(self.work.is_some() && *prior == result("referenced")))
            {
                return Err(DENIED);
            }
            return Ok(prior.clone());
        }
        #[cfg(test)]
        crate::bind_domain_adapters();
        let current = CURRENT_FOR_DISPLAY.emit((&mut *tx, self.round, self.room, self.user))
            .await.map_err(|_| InferenceError::Storage)?
            .map_err(storage)?.ok_or(DENIED)?;
        if !current && self.work.is_none() {
            return Err(DENIED);
        }
        let id = display.request(tx).await.map_err(storage)?;
        if current {
            websocket::notify(tx,"chat.repository_show",Some(&format!("ChatRoom:{}",self.room)),
              json!({"room_id":self.room,"agent":self.agent,"requester":self.user,"sequence":id,"connection":self.connection})).await.map_err(storage)?;
        }
        Ok(result(if current { "requested" } else { "referenced" }))
    }
}

/// Resolve the request from its database sequence. No filename or workspace
/// identifier received from a websocket payload confers any authority.
pub(crate) async fn event(
    pool: &sqlx::PgPool,
    room: Uuid,
    user: i32,
    role: Option<i32>,
    data: &Value,
) -> Result<Option<Value>, sqlx::Error> {
    let Some(sequence) = data["sequence"]
        .as_i64()
        .and_then(|i| i32::try_from(i).ok())
    else {
        return Ok(None);
    };
    let mut tx = pool.begin().await?;
    if data["requester"] != user
        || !authorize::lock_any(&mut tx, user, role, &["CODE_ACCESS"]).await?
    {
        return Ok(None);
    }
    let Ok(Some(target)) = native_input::text_target(&mut tx, room, user).await else {
        return Ok(None);
    };
    if target.topic_id.is_some()
        || data["agent"] != target.agent_id
        || data["connection"] != target.connection_id
    {
        return Ok(None);
    }
    let Ok((_, account)) =
        caps::room_account(&mut tx, target.agent_id, Some(&caps::REPOSITORY_SHOW)).await
    else {
        return Ok(None);
    };
    if account != target.connection_id {
        return Ok(None);
    }
    let Some((workspace, file, view)) =
        displays::latest(&mut tx, target.agent_id, user, room, sequence).await?
    else {
        return Ok(None);
    };
    if !matches!(view.as_str(), "files" | "changes")
        || file.as_deref().is_some_and(|s| !valid_file(s))
    {
        return Ok(None);
    }
    Ok(Some(
        json!({"room_id":room,"workspace_id":workspace,"sequence":sequence.to_string(),"file":file,"view":view}),
    ))
}
