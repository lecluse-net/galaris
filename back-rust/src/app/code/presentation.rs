//! Present a registered workspace in a live, personal Chat. Display never
//! discovers remote paths, opens editor sessions or creates repository grants.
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

async fn permitted(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    workspace: Option<Uuid>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.code_workspaces w
        JOIN public.code_grants g ON g.workspace_id=w.id AND g.agent_id=$1
        JOIN public.code_grants h ON h.workspace_id=w.id AND h.user_id=$2
        JOIN public.connections c ON c.id=w.connection_id AND c.active AND c.agent_id=$1
        JOIN public.services s ON s.id=c.service_id AND s.code='console'
        WHERE w.agent_id=$1 AND ($3::uuid IS NULL OR w.id=$3)
        FOR SHARE OF g,h,c,s,w)",
    )
    .bind(agent)
    .bind(user)
    .bind(workspace)
    .fetch_one(&mut **tx)
    .await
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
            || !permitted(tx, agent, user, None).await.map_err(storage)?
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
        if !permitted(tx, self.agent, self.user, Some(workspace))
            .await
            .map_err(storage)?
        {
            return Err(DENIED);
        }
        let result = |status: &str| json!({"status":status,"room_id":self.room,"uri":format!("galaris://code/{workspace}")});
        if let Some(prior) = prior {
            let exists=sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.code_display_requests d
                JOIN public.code_conversation_links l ON l.room_id=d.room_id AND l.workspace_id=d.workspace_id
                WHERE d.room_id=$1 AND d.workspace_id=$2 AND d.work_id IS NOT DISTINCT FROM $3
                AND d.file IS NOT DISTINCT FROM $4 AND d.view=$5 FOR SHARE OF d,l)")
                .bind(self.room).bind(workspace).bind(self.work).bind(file).bind(view)
                .fetch_one(&mut **tx).await.map_err(storage)?;
            if !exists
                || (*prior != result("requested")
                    && !(self.work.is_some() && *prior == result("referenced")))
            {
                return Err(DENIED);
            }
            return Ok(prior.clone());
        }
        let current=sqlx::query_scalar::<_,bool>("SELECT NOT EXISTS(SELECT FROM public.conversation_rounds next
            WHERE next.room_id=r.room_id AND next.created_at>r.created_at)
            AND NOT EXISTS(SELECT FROM public.conversation_round_messages input
              JOIN public.messenger_messages m ON m.id=input.message_id
              JOIN public.messenger_messages n ON n.messenger_room_id=m.messenger_room_id
                AND n.direction='inbound' AND n.deleted_at IS NULL AND n.journal_position>m.journal_position
              WHERE input.round_id=r.id AND input.role='input'
                AND NOT EXISTS(SELECT FROM public.conversation_round_messages same WHERE same.round_id=r.id AND same.message_id=n.id))
            FROM public.conversation_rounds r WHERE r.id=$1 AND r.room_id=$2 AND r.requester_user_id=$3 FOR SHARE OF r")
            .bind(self.round).bind(self.room).bind(self.user).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
        if !current && self.work.is_none() {
            return Err(DENIED);
        }
        let id = link(tx, workspace, self.room, self.work, file.as_deref(), view)
            .await
            .map_err(storage)?;
        if current {
            websocket::notify(tx,"chat.repository_show",Some(&format!("ChatRoom:{}",self.room)),
              json!({"room_id":self.room,"agent":self.agent,"requester":self.user,"sequence":id,"connection":self.connection})).await.map_err(storage)?;
        }
        Ok(result(if current { "requested" } else { "referenced" }))
    }
}

pub(super) async fn link(
    tx: &mut Tx<'_>,
    workspace: Uuid,
    room: Uuid,
    work: Option<Uuid>,
    file: Option<&str>,
    view: &str,
) -> Result<i32, sqlx::Error> {
    sqlx::query("INSERT INTO public.code_conversation_links(id,workspace_id,room_id,work_id) VALUES(gen_random_uuid(),$1,$2,$3)
        ON CONFLICT(workspace_id,room_id) DO UPDATE SET requested_at=clock_timestamp(), work_id=excluded.work_id")
        .bind(workspace).bind(room).bind(work).execute(&mut **tx).await?;
    sqlx::query_scalar(
        "INSERT INTO public.code_display_requests(workspace_id,room_id,work_id,file,view)
         VALUES($1,$2,$3,$4,$5) RETURNING id",
    )
    .bind(workspace)
    .bind(room)
    .bind(work)
    .bind(file)
    .bind(view)
    .fetch_one(&mut **tx)
    .await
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
    let Some((workspace,file,view))=sqlx::query_as::<_,(Uuid,Option<String>,String)>("SELECT d.workspace_id,d.file,d.view
        FROM public.code_display_requests d JOIN public.code_conversation_links l ON l.room_id=d.room_id AND l.workspace_id=d.workspace_id
        WHERE d.room_id=$1 AND d.id=$2 AND NOT EXISTS(SELECT FROM public.code_display_requests n WHERE n.room_id=d.room_id AND n.id>d.id)
        FOR SHARE OF d,l").bind(room).bind(sequence).fetch_optional(&mut *tx).await? else{return Ok(None)};
    if !matches!(view.as_str(), "files" | "changes")
        || file.as_deref().is_some_and(|s| !valid_file(s))
        || !permitted(&mut tx, target.agent_id, user, Some(workspace)).await?
    {
        return Ok(None);
    }
    Ok(Some(
        json!({"room_id":room,"workspace_id":workspace,"sequence":sequence.to_string(),"file":file,"view":view}),
    ))
}
