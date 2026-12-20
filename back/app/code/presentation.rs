//! Present a registered workspace in a live, personal Chat. Display never
//! discovers remote paths, opens editor sessions or creates repository grants.
use super::displays::{self, Display};
use crate::app::{
    harness::contracts::InferenceError, messenger::native_input,
    services::native_capabilities as caps,
};
use crate::core::{authorize, websocket};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: InferenceError = InferenceError::Forbidden;
const BAD: InferenceError =
    InferenceError::InvalidRequest("Use galaris://code/<uuid> and a relative file name.");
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
    !path.is_empty()
        && path.chars().count() <= 1024
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && !path.split('/').any(|p| p == "..")
}
pub(crate) fn schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["repository"],"properties":{
        "repository":{"type":"string","description":"An existing galaris://code/<uuid> reference."},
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
            || !displays::permitted(tx, agent, user, None).await.map_err(storage)?
        {
            return Err(DENIED);
        }
        let (service, connection) =
            caps::room_account(tx, agent, Some(&caps::REPOSITORY_SHOW)).await?;
        let target = native_input::lock_target(tx, room, user)
            .await?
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
    ) -> Result<Value, InferenceError> {
        let Request {
            repository,
            file,
            view,
        } = serde_json::from_value(args).map_err(|_| BAD)?;
        let workspace = repository
            .strip_prefix("galaris://code/")
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or(BAD)?;
        let view = view.as_deref().unwrap_or("changes");
        if !matches!(view, "files" | "changes") || file.as_deref().is_some_and(|s| !valid_file(s)) {
            return Err(BAD);
        }
        if !displays::permitted(tx, self.agent, self.user, Some(workspace))
            .await
            .map_err(storage)?
        {
            return Err(DENIED);
        }
        let result = |status: &str| json!({"status":status,"room_id":self.room,"uri":format!("galaris://code/{workspace}")});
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
        let current = crate::app::conversation::current_for_display(tx, self.round, self.room, self.user)
            .await.map_err(storage)?.ok_or(DENIED)?;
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
