//! Human interactions are addressed to the authenticated participant, never
//! to an identity supplied in model arguments.
use super::{
    native_input::{self, PendingInteraction, Target},
    process_choices::Recipient,
};
use crate::{
    app::inference::{
        contracts::InferenceError,
        decision::{DecisionQuestions, DecisionResult},
    },
    core::{
        crypto::Encryption,
        events::{Reply, Request},
        http::{ApiError, AppState},
        user::Actor,
    },
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
const STORAGE: InferenceError = InferenceError::Storage;
const DENIED: InferenceError = InferenceError::Forbidden;
pub(crate) const TOOL: &str = crate::app::services::native_capabilities::ASK_QUESTION.name;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Question {
    pub question: String,
    #[serde(rename = "type")]
    pub kind: Kind,
    #[serde(default)]
    pub options: Vec<String>,
}

#[derive(serde::Deserialize, serde::Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    Text,
    Choice,
    Attachment,
}

impl Question {
    pub(crate) fn parse(value: Value) -> Option<Self> {
        let mut q: Self = serde_json::from_value(value).ok()?;
        q.question = crate::core::util::redact_secrets(q.question.trim())?;
        for option in &mut q.options {
            *option = crate::core::util::redact_secrets(option.trim())?;
        }
        if q.question.trim().is_empty()
            || (q.kind == Kind::Choice) == q.options.is_empty()
            || q.options.iter().any(|label| label.trim().is_empty())
        {
            return None;
        }
        Some(q)
    }

    pub(crate) fn schema() -> Value {
        json!({"type":"object","additionalProperties":false,
          "required":["question","type"],"properties":{
            "question":{"type":"string"},
            "type":{"type":"string","enum":["text","choice","attachment"]},
            "options":{"type":"array","items":{"type":"string"}}
        }})
    }

    fn buttons(&self) -> Value {
        Value::Array(
            self.options
                .iter()
                .enumerate()
                .map(|(i, label)| json!({"id":(i+1).to_string(),"label":label}))
                .collect(),
        )
    }
}

pub(crate) struct Address {
    pub id: Uuid,
    pub work: Uuid,
    pub attempt: Uuid,
    pub agent: i32,
    pub user: i32,
    pub room: Option<Uuid>,
}

pub(crate) static WAITING: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, &'a Address)) -> Reply<'a, Result<(), InferenceError>>,
> = Request::new("messenger.question_waiting");
pub(crate) static ANSWER: Request<
    for<'a, 't> fn(
        (&'a mut Tx<'t>, Uuid, i32, i32, &'a Value),
    ) -> Reply<'a, Result<bool, sqlx::Error>>,
> = Request::new("messenger.question_answered");

/// Safe presentation only. The sealed arguments stay in the approval journal.
pub(crate) struct ApprovalNotice {
    pub agent: i32,
    pub user: i32,
    pub id: Uuid,
    pub work: Option<Uuid>,
    pub room: Option<Uuid>,
    pub language: String,
    pub capability: String,
    pub preview: String,
    pub scope: &'static str,
    pub can_remember: bool,
}

/// A Work can outlive the round that created it. Only use its internal Chat
/// binding for the original requester. Messenger verifies the audience again.
async fn approval_room(
    tx: &mut Transaction<'_, Postgres>,
    work: Uuid,
    agent: i32,
    reviewer: i32,
) -> Result<Option<Uuid>, InferenceError> {
    sqlx::query_scalar(
        "SELECT r.id FROM public.work w
         JOIN public.messenger_rooms r ON r.connection_id=w.messenger_connection_id
           AND r.id::text=w.message_group_id AND r.deleted_at IS NULL
         WHERE w.id=$1 AND w.agent_id=$2 AND w.requester_user_id=$3 AND w.deleted_at IS NULL
           AND w.message_platform='internal' AND (w.messenger_message_id IS NULL OR EXISTS (
             SELECT FROM public.messenger_messages m WHERE m.id=w.messenger_message_id
               AND m.messenger_room_id=r.id AND m.connection_id=r.connection_id))
         FOR UPDATE OF r",
    )
    .bind(work)
    .bind(agent)
    .bind(reviewer)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)
}

async fn authorization(tx: &mut Tx<'_>, notice: ApprovalNotice) -> Result<Uuid, InferenceError> {
    let recipient = Recipient::permission_manager(tx, notice.agent, notice.user)
        .await
        .map_err(|_| STORAGE)?
        .ok_or(DENIED)?;
    // Work takes the attempt and approval owner before its room.
    let room = if let Some(work) = notice.work {
        approval_room(tx, work, notice.agent, notice.user).await?
    } else {
        notice.room
    };
    let language = notice.language;
    let [title, allow, deny, all, none] = match language.as_str() {
        "fr" => [
            "Demande d’autorisation",
            "Autoriser une fois",
            "Refuser une fois",
            "Toujours autoriser",
            "Toujours interdire",
        ],
        "zh" => ["授权请求", "允许一次", "拒绝一次", "始终允许", "始终拒绝"],
        _ => [
            "Permission request",
            "Allow once",
            "Deny once",
            "Always allow",
            "Always deny",
        ],
    };
    let mut options = vec![
        json!({"id":"allow","label":allow}),
        json!({"id":"deny","label":deny}),
    ];
    if notice.can_remember {
        options.push(json!({"id":"allow_always","label":all}));
        options.push(json!({"id":"deny_always","label":none}));
    }
    let body = format!(
        "{} · {}\n{}",
        notice.capability, notice.preview, notice.scope
    );
    recipient
        .ask_authorization(tx, notice.id, title, &body, &language, json!(options), room)
        .await
}

pub(crate) fn subscribe() {
    CANCEL
        .subscribe(|(tx, work)| Box::pin(cancel(tx, work)))
        .expect("unique question cancellation responder");
    PUBLISH
        .subscribe(|(tx, prompt)| Box::pin(publish_prompt(tx, prompt)))
        .expect("unique Messenger prompt responder");
}

async fn send(tx: &mut Tx<'_>, addr: Address, q: Question) -> Result<(), InferenceError> {
    let language = crate::core::user::lock_active_language(tx, addr.user)
        .await
        .map_err(|_| STORAGE)?
        .ok_or(DENIED)?;
    let title = match (language.as_str(), &q.kind) {
        ("fr", Kind::Attachment) => "Pièce jointe demandée",
        ("zh", Kind::Attachment) => "请提供附件",
        (_, Kind::Attachment) => "Attachment requested",
        ("fr", _) => "Question",
        ("zh", _) => "问题",
        _ => "Question",
    };
    let metadata = json!({"work_id":addr.work,"attempt_id":addr.attempt,"answer_type":q.kind});
    if let Some(route) =
        super::referrer::Route::for_work(tx, addr.work, addr.agent, addr.user).await?
    {
        route
            .stage_question(tx, addr.id, title, &q.question, metadata, q.buttons())
            .await?;
    } else {
        Recipient::admit(tx, addr.agent, addr.user)
            .await?
            .ask(
                tx,
                addr.id,
                title,
                &q.question,
                metadata,
                q.buttons(),
                addr.room,
            )
            .await?;
    }
    WAITING.emit((tx, &addr)).await.map_err(|_| STORAGE)?
}

pub(crate) async fn deliver(
    tx: &mut Tx<'_>,
    target: &Target,
    id: Uuid,
    response: &Value,
) -> Result<bool, sqlx::Error> {
    ANSWER
        .emit((tx, id, target.agent_id, target.requester, response))
        .await
        .map_err(|_| sqlx::Error::Protocol("Missing question answer subscriber".into()))?
}

pub(crate) async fn verify(
    tx: &mut Tx<'_>,
    id: Uuid,
    work: Uuid,
    agent: i32,
    user: i32,
    result: &Value,
) -> Result<(), InferenceError> {
    let ok: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM messenger_interactions
        WHERE id=$1 AND kind='question' AND metadata->'work_id'=to_jsonb($2::uuid)
        AND agent_id=$3 AND (user_id='user:'||$4::integer::text OR metadata->'external_requester'=to_jsonb($4::integer)) AND status='RESOLVED'
        AND resolution->'answer'=$5)",
    )
    .bind(id)
    .bind(work)
    .bind(agent)
    .bind(user)
    .bind(result)
    .fetch_one(&mut **tx)
    .await
    .map_err(|_| STORAGE)?;
    ok.then_some(()).ok_or(DENIED)
}

pub(crate) async fn authorize_question(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    agent: i32,
    user: i32,
    role: Option<i32>,
    room: Uuid,
    external:Option<Uuid>,
) -> Result<(), crate::app::inference::contracts::InferenceError> {
    if let Some(message)=external {
        return crate::app::messenger::referrer::authorize_implicit(tx,agent,user,room,message).await;
    }
    use crate::app::inference::contracts::InferenceError::{Forbidden, Storage};
    use crate::app::messenger::native_input;
    if !crate::core::authorize::lock_any(tx, user, role, &["CHAT_SEND"])
        .await
        .map_err(|_| Storage)?
    {
        return Err(Forbidden);
    }
    let target = native_input::lock_target(tx, room, user)
        .await?
        .ok_or(Forbidden)?;
    if target.agent_id != agent
        || !native_input::channel_enabled(tx)
            .await
            .map_err(|_| Storage)?
        || !native_input::target_enabled(tx, &target)
            .await
            .map_err(|_| Storage)?
        || !crate::app::agent::dialogue::lock_human_dialogue_for_role(tx, agent, user, role)
            .await
            .map_err(|_| Storage)?
    {
        return Err(Forbidden);
    }
    Ok(())
}

pub(crate) enum Sender<'a> {
    Chat(&'a Actor),
    External { user: i32, message: Uuid },
}

pub(crate) static DECIDE: Request<
    for<'a> fn(
        (
            &'a AppState,
            Sender<'a>,
            i32,
            Uuid,
            String,
            DecisionQuestions,
        ),
    ) -> Reply<'a, Result<Option<DecisionResult>, ApiError>>,
> = Request::new("messenger.reply_decision_requested");

#[derive(sqlx::FromRow, Debug, PartialEq)]
pub(crate) struct Candidate {
    pub(super) id: Uuid,
    pub(super) prompt: Uuid,
    pub(super) reference: String,
    kind: String,
    body: String,
    options: Value,
    attachment: bool,
}

async fn pending(tx: &mut Tx<'_>, target: &Target) -> Result<Vec<Candidate>, sqlx::Error> {
    sqlx::query_as("SELECT i.id,p.id AS prompt,i.reference,i.kind,i.body,i.options,
        coalesce(i.metadata->>'answer_type'='attachment',false) AS attachment
        FROM messenger_interactions i JOIN messenger_messages p ON p.id::text=i.prompt_message_id
        AND p.messenger_room_id=$1 AND p.direction='outbound' AND p.deleted_at IS NULL
        AND p.connection_id=i.connection_id AND p.service_id=i.service_id AND p.platform='internal'
        WHERE i.agent_id=$2 AND i.connection_id=$3 AND i.service_id=$4 AND i.room_id=$1::uuid::text
        AND i.user_id='user:'||$5::integer::text AND i.status='PENDING'
        AND (i.expires_at IS NULL OR i.expires_at>clock_timestamp())
        AND ((i.kind='question' AND p.metadata->'native_question'=to_jsonb(i.id) AND EXISTS (
            SELECT FROM work_attempts a JOIN work w ON a.work_id=w.id AND w.attempt_count=a.attempt_number
            AND (w.lease_token=a.lease_token OR w.data->'parked_question'=to_jsonb(i.id))
            WHERE i.metadata->'attempt_id'=to_jsonb(a.id) AND a.data->'pending_question'=to_jsonb(i.id)
            AND a.status='CLAIMED' AND w.deleted_at IS NULL AND NOT w.cancel_requested))
        OR (i.kind IN ('planner_clarification','goal_referrer_question','process_human_activity') AND i.free_text)
        OR (i.kind='tool_action_authorization' AND i.metadata->'native_decision'='true' AND EXISTS (
            SELECT FROM service_action_authorizations s WHERE s.interaction_id=i.id AND s.status='pending'
            AND s.agent_id=$2 AND s.approver_user_id=$5 AND (s.expires_at IS NULL OR s.expires_at>clock_timestamp()))))
        ORDER BY i.created_at,i.id")
        .bind(target.room_id).bind(target.agent_id).bind(target.connection_id).bind(target.service_id)
        .bind(target.requester).fetch_all(&mut **tx).await
}

pub(crate) enum Routing {
    Legacy,
    Independent,
    Selected(Candidate, Option<String>),
}

pub(super) fn model_text(text: &str) -> String {
    crate::core::util::redact_secrets(text).unwrap_or_else(|| "[redacted]".into())
}

fn choice(q: &Candidate, text: &str) -> Option<String> {
    option_id(&q.options, text)
}
pub(super) fn option_id(options: &Value, text: &str) -> Option<String> {
    let mut matches = options.as_array()?.iter().filter(|o| {
        o["id"] == text.trim()
            || o["label"]
                .as_str()
                .is_some_and(|s| s.trim().eq_ignore_ascii_case(text.trim()))
    });
    let id = matches.next()?["id"].as_str()?;
    matches.next().is_none().then(|| id.to_owned())
}

// The selected key can only designate a question (and optionally an option)
// from the authenticated snapshot. The model never supplies the answer text.
fn criteria(rows: &[Candidate]) -> (Value, Vec<(usize, Option<String>)>) {
    let mut map = json!({"none":"Unclear or unrelated"});
    let mut keys = Vec::new();
    for (index, q) in rows.iter().enumerate() {
        let body = model_text(&q.body);
        if q.kind == "question"
            && let Some(options) = q.options.as_array()
            && !options.is_empty()
        {
            for option in options {
                let label = option["label"].as_str().unwrap_or_default();
                map[keys.len().to_string()] = json!(format!("{label} — {body}"));
                keys.push((index, option["id"].as_str().map(String::from)));
            }
        } else {
            map[keys.len().to_string()] = json!(body);
            keys.push((index, None));
        }
    }
    (map, keys)
}

pub(crate) async fn classify(
    state: &AppState,
    actor: &Actor,
    room: Uuid,
    client: Uuid,
    reply: Option<Uuid>,
    text: &str,
    has_files: bool,
) -> Result<Routing, sqlx::Error> {
    let mut tx = state.pool.begin().await?;
    let Some(target) = native_input::text_target_for_snapshot(&mut tx, room, actor.user.id).await?
    else {
        return Ok(Routing::Legacy);
    };
    let mut rows = pending(&mut tx, &target).await?;
    if rows.iter().any(|q| q.kind == "tool_action_authorization")
        && (!actor.web_session
            || !crate::core::authorize::lock_any(
                &mut tx,
                actor.user.id,
                actor.role_id,
                &["PERMISSION_DECIDE"],
            )
            .await?)
    {
        rows.retain(|q| q.kind != "tool_action_authorization");
    }
    if rows.is_empty()
        || native_input::existing(&mut tx, &target, client)
            .await?
            .is_some()
    {
        return Ok(Routing::Legacy);
    }
    tx.commit().await?;
    let explicit = reply.is_some()
        || rows.iter().any(|q| {
            text.split_whitespace().any(|w| {
                w.trim_end_matches(':')
                    .eq_ignore_ascii_case(&format!("#{}", q.reference))
            })
        });
    if explicit {
        rows.retain(|q| {
            reply.map_or_else(
                || {
                    text.split_whitespace().any(|w| {
                        w.trim_end_matches(':')
                            .eq_ignore_ascii_case(&format!("#{}", q.reference))
                    })
                },
                |id| q.prompt == id,
            )
        });
        if rows.len() != 1 {
            return Ok(Routing::Legacy);
        }
    }
    if has_files {
        rows.retain(|q| q.attachment);
        if rows.is_empty() {
            return Ok(Routing::Legacy);
        }
    } else {
        rows.retain(|q| !q.attachment)
    }
    if rows.is_empty() {
        return Ok(Routing::Independent);
    }
    if rows.len() == 1 {
        let q = &rows[0];
        let option = choice(q, text);
        if explicit && q.kind != "question" {
            return Ok(Routing::Legacy);
        }
        if q.kind == "question"
            && (option.is_some()
                || (explicit || has_files && text.trim().is_empty()) && q.options == json!([]))
        {
            return Ok(Routing::Selected(rows.remove(0), option));
        }
    }
    decide(
        state,
        Sender::Chat(actor),
        target.agent_id,
        room,
        text,
        has_files,
        rows,
    )
    .await
}

pub(super) async fn decide(
    state: &AppState,
    sender: Sender<'_>,
    agent: i32,
    room: Uuid,
    text: &str,
    has_files: bool,
    mut rows: Vec<Candidate>,
) -> Result<Routing, sqlx::Error> {
    let (criteria, keys) = criteria(&rows);
    let questions:DecisionQuestions=serde_json::from_value(json!({"reply":{
        "instructions":"Select the answer or none",
        "criteria":criteria
    }})).map_err(|e|sqlx::Error::Protocol(e.to_string()))?;
    let mut prompt = model_text(text);
    if has_files {
        prompt = json!({"incoming_message":prompt,"has_attachments":true}).to_string();
    }
    let result = DECIDE
        .emit((state, sender, agent, room, prompt, questions))
        .await;
    let decision = match result {
        Ok(Ok(Some(result))) => result,
        Ok(Ok(None)) => return Ok(Routing::Legacy),
        _ => {
            tracing::warn!("Question matching unavailable; retaining explicit reply routing");
            return Ok(Routing::Legacy);
        }
    };
    let Some((index, option)) = decision
        .answers
        .get("reply")
        .and_then(|a| a.choice.parse::<usize>().ok())
        .and_then(|i| keys.get(i))
    else {
        return Ok(Routing::Independent);
    };
    Ok(Routing::Selected(rows.remove(*index), option.clone()))
}

impl Routing {
    pub(crate) async fn resolve(
        self,
        tx: &mut Tx<'_>,
        target: &Target,
        reply: Option<&native_input::Anchor>,
        text: &str,
        separate: bool,
        files: &[String],
    ) -> Result<Option<PendingInteraction>, sqlx::Error> {
        let (q, option) = match self {
            Routing::Independent => return Ok(None),
            // A reply to a closed prompt must never answer a different question.
            Routing::Legacy if reply.is_some_and(|anchor| anchor.question) => return Ok(None),
            Routing::Legacy => {
                return native_input::interaction_for_text(tx, target, reply, text, separate).await;
            }
            Routing::Selected(q, option) => (q, option),
        };
        if !pending(tx, target).await?.contains(&q) {
            return Ok(Some(PendingInteraction::Unresolved));
        }
        match q.kind.as_str() {
            "question" if q.attachment == !files.is_empty() => {
                Ok(Some(PendingInteraction::Reply(q, option)))
            }
            "question" => Ok(None),
            "goal_referrer_question" => Ok(Some(PendingInteraction::Goal(q.id))),
            "planner_clarification" => {
                super::clarification::resolve_reply(tx, target, Some(q.prompt), text, false).await
            }
            "tool_action_authorization" => Ok(Some(PendingInteraction::Choice(q.id))),
            _ => native_input::interaction_for_text(tx, target, reply, text, separate).await,
        }
    }
}

pub(crate) async fn receive(
    tx: &mut Tx<'_>,
    target: &Target,
    q: Candidate,
    option: Option<String>,
    message: Uuid,
    text: &str,
    files: &[String],
) -> Result<bool, sqlx::Error> {
    let answer = json!({"text":model_text(text),"option_id":option,"attachments":files});
    if !super::clarification::resolve(tx, q.id, message).await? {
        return Ok(false);
    }
    sqlx::query(
        "UPDATE messenger_interactions SET resolution=resolution ||
        jsonb_build_object('option_id',$2::text,'answer',$3::jsonb) WHERE id=$1",
    )
    .bind(q.id)
    .bind(&option)
    .bind(&answer)
    .execute(&mut **tx)
    .await?;
    if !deliver(tx, target, q.id, &answer).await? {
        return Ok(false);
    }
    super::notify_message(tx, target.room_id, q.prompt, false).await?;
    Ok(true)
}

/// Preserve each domain's provenance and destination proof during migration.
pub(crate) enum Prompt<'a> {
    Work(Address, Question),
    Directory(i32, i32, Uuid, &'a str, Uuid),
    ExternalGoal(&'a super::referrer::Route, Uuid, &'a str, &'a str, Value),
    Permission(
        i32,
        Option<&'a Recipient>,
        Uuid,
        &'a str,
        &'a str,
        Value,
        Value,
    ),
    Clarification(super::clarification::Question<'a>),
    Goal(&'a Recipient, Uuid, &'a str, &'a str, Value),
    Process(&'a Recipient, Uuid, &'a str, &'a str, Value),
    MailApproval {
        recipient: &'a Recipient,
        delivery: Uuid,
        title: &'a str,
        body: &'a str,
        language: &'a str,
        options: Value,
    },
    Authorization(ApprovalNotice),
}

static PUBLISH: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, Prompt<'a>)) -> Reply<'a, Result<Uuid, InferenceError>>,
> = Request::new("messenger.question_requested");

pub(crate) async fn publish(tx: &mut Tx<'_>, prompt: Prompt<'_>) -> Result<Uuid, InferenceError> {
    #[cfg(test)]
    crate::subscribe_response_events();
    PUBLISH.emit((tx, prompt)).await.map_err(|_| STORAGE)?
}

async fn publish_prompt(tx: &mut Tx<'_>, prompt: Prompt<'_>) -> Result<Uuid, InferenceError> {
    match prompt {
        Prompt::Work(addr, q) => {
            let id = addr.id;
            send(tx, addr, q).await?;
            Ok(id)
        }
        Prompt::Directory(agent, user, id, detail, work) => {
            let room = approval_room(tx, work, agent, user).await?;
            super::choices::notify(tx, agent, user, id, detail, room).await?;
            Ok(id)
        }
        Prompt::ExternalGoal(route, id, title, body, data) => {
            route.stage(tx, id, title, body, data).await
        }
        Prompt::Permission(agent, None, id, title, body, data, options) => {
            // The Messenger supervisor owns external clients and live sockets.
            let reference = id.simple().to_string()[..8].to_ascii_uppercase();
            sqlx::query(
                "INSERT INTO public.messenger_interactions
                 (id,reference,kind,status,agent_id,title,body,options,metadata,expires_at)
                 VALUES ($1,$2,'remembered_permission','QUEUED',$3,$4,$5,$6,$7,NULL)",
            )
            .bind(id)
            .bind(reference)
            .bind(agent)
            .bind(title)
            .bind(body)
            .bind(options)
            .bind(data)
            .execute(&mut **tx)
            .await
            .map_err(|_| STORAGE)?;
            Ok(id)
        }
        Prompt::Permission(_, Some(r), id, title, body, data, options) => {
            r.ask_permission(tx, id, title, body, data, options).await
        }
        Prompt::Clarification(q) => super::clarification::ask(tx, q).await,
        Prompt::Goal(r, id, title, body, data) => r.send_goal(tx, id, title, body, data).await,
        Prompt::Process(r, id, title, body, data) => r.send(tx, id, title, body, data).await,
        Prompt::MailApproval {
            recipient,
            delivery,
            title,
            body,
            language,
            options,
        } => recipient
            .ask_mail(tx, delivery, title, body, language, options)
            .await,
        Prompt::Authorization(notice) => authorization(tx, notice).await,
    }
}

pub(crate) static APPROVAL: Request<
    for<'a, 't> fn(
        (
            &'a mut Tx<'t>,
            Option<&'a Encryption>,
            &'a Actor,
            Uuid,
            bool,
            bool,
        ),
    ) -> Reply<'a, Result<Option<bool>, InferenceError>>,
> = Request::new("messenger.authorization_answered");
pub(crate) static PROCESS_CHOICE: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, Uuid, i32, i32, bool)) -> Reply<'a, Result<bool, sqlx::Error>>,
> = Request::new("messenger.activity_answered");

pub(crate) enum AnswerError {
    Storage(sqlx::Error),
    Inference(InferenceError),
    Denied,
    Conflict,
    Unsupported,
}
pub(crate) struct Response<'a> {
    pub pool: &'a sqlx::PgPool,
    pub key: Option<&'a Encryption>,
    pub target: &'a Target,
    pub message: Uuid,
    pub anchor: Option<Uuid>,
    pub text: &'a str,
}
pub(crate) static GOAL_REPLY: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, Uuid, Response<'a>)) -> Reply<'a, Result<(), AnswerError>>,
> = Request::new("messenger.referrer_answered");
pub(crate) static CLARIFIED: Request<
    for<'a, 't> fn(
        (&'a mut Tx<'t>, super::clarification::Pending, Response<'a>),
    ) -> Reply<'a, Result<(), AnswerError>>,
> = Request::new("messenger.clarification_answered");

pub(crate) static CANCEL: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, Uuid)) -> Reply<'a, Result<(), sqlx::Error>>,
> = Request::new("messenger.questions_cancelled");

async fn cancel(tx: &mut Tx<'_>, work: Uuid) -> Result<(), sqlx::Error> {
    let prompts: Vec<(String, String)> = sqlx::query_as(
        "UPDATE messenger_interactions SET
        status='CANCELLED',resolved_at=clock_timestamp()
        WHERE kind='question' AND metadata->'work_id'=to_jsonb($1::uuid) AND status='PENDING'
        RETURNING room_id,prompt_message_id",
    )
    .bind(work)
    .fetch_all(&mut **tx)
    .await?;
    for (room, prompt) in prompts {
        if let (Ok(room), Ok(prompt)) = (room.parse(), prompt.parse()) {
            super::notify_message(tx, room, prompt, false).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests/questions.rs"]
mod tests;
