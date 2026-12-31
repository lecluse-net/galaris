//! Native free-text questions. The room, recipient, inbound anchor and prompt
//! are joined again before accepting a reply, even for an explicit reply ID.
use super::{
    native_input::{self, PendingInteraction, Target},
    native_reply::{self, Reply, ReplySource},
};
use crate::app::inference::contracts::InferenceError;
use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
const REFERENCE_LENGTH: usize = 12;

pub(crate) struct Question<'a> {
    pub room: Uuid,
    pub anchor: Uuid,
    pub work: Uuid,
    pub attempt: Uuid,
    pub agent: i32,
    pub requester: i32,
    pub number: i32,
    pub language: &'a str,
    pub title: &'a str,
    pub questions: &'a [String],
}

pub(crate) async fn ask(db: &mut Tx<'_>, question: Question<'_>) -> Result<Uuid, InferenceError> {
    let text = match question.questions {
        [] => return Err(InferenceError::InvalidRequest("Missing clarification question.")),
        [single] => single.clone(),
        questions => questions
            .iter()
            .enumerate()
            .map(|(i, q)| format!("{}. {q}", i + 1))
            .collect::<Vec<_>>()
            .join("\n"),
    };
    let id = Uuid::new_v4();
    let reference = id.simple().to_string()[..REFERENCE_LENGTH].to_owned();
    let anchor = native_reply::publish_reply(
        db,
        Reply {
            room_id: question.room,
            agent_id: question.agent,
            anchor_id: question.anchor,
            text: &text,
            source: ReplySource::Clarification { id },
        },
    )
    .await?;
    let mut metadata = json!({"work_id":question.work,"clarification_round":question.number-1,
                        "language":question.language,
                        "native_dispatch_attempt":question.attempt});
    super::process_choices::reminders::schedule(&mut metadata, 4, 20);
    let inserted=sqlx::query("INSERT INTO public.messenger_interactions
        (id,reference,kind,agent_id,connection_id,service_id,room_id,user_id,
         title,body,options,free_text,metadata,prompt_message_id,expires_at)
        SELECT $1,$2,'planner_clarification',$3,m.connection_id,m.service_id,m.messenger_room_id::text,
            m.user_id,$4,$5,'[]',true,$6,m.id::text,NULL
        FROM public.messenger_messages m
        WHERE m.id=$7 AND m.user_id='user:'||$8::integer::text AND m.messenger_room_id=$9")
        .bind(id).bind(reference).bind(question.agent).bind(question.title).bind(&text)
        .bind(metadata).bind(anchor).bind(question.requester).bind(question.room)
        .execute(&mut **db).await.map_err(|_|InferenceError::Storage)?;
    if inserted.rows_affected() != 1 {
        return Err(InferenceError::Forbidden);
    }
    Ok(id)
}

#[derive(sqlx::FromRow)]
pub(crate) struct Pending {
    pub planner: bool,
    pub id: Uuid,
    pub work: Uuid,
    pub attempt: Uuid,
    pub number: i32,
}

fn references(text: &str) -> impl Iterator<Item = &str> {
    text.split_whitespace().filter_map(|word| {
        let code = word.strip_prefix('#')?.trim_end_matches([':', ',', '.', ';']);
        (code.len() == REFERENCE_LENGTH && code.bytes().all(|c| c.is_ascii_hexdigit()))
            .then_some(code)
    })
}

/// A reference to a closed question still addresses that question. Only
/// recognize references in the current requester's own dialogue.
pub(super) async fn addressed(
    db: &mut Tx<'_>,
    target: &Target,
    text: &str,
) -> Result<bool, sqlx::Error> {
    let Some(code) = references(text).next() else {
        return Ok(false);
    };
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.messenger_interactions
         WHERE reference=lower($1) AND kind='planner_clarification' AND room_id=$2
           AND agent_id=$3 AND connection_id=$4 AND service_id=$5 AND user_id='user:'||$6::integer::text)",
    )
    .bind(code)
    .bind(target.room_id.to_string())
    .bind(target.agent_id)
    .bind(target.connection_id)
    .bind(target.service_id)
    .bind(target.requester)
    .fetch_one(&mut **db)
    .await
}

/// An explicit reference or reply must identify the current question. Without
/// either, only a single live question at the end of the dialogue can be answered.
/// The attempt number still guards against stale replies at every round.
pub(super) async fn resolve_reply(
    db: &mut Tx<'_>,
    target: &Target,
    reply: Option<Uuid>,
    text: &str,
    single: bool,
) -> Result<Option<PendingInteraction>, sqlx::Error> {
    use PendingInteraction::{Clarification, Unresolved};

    let mut references = references(text);
    let reference = references.next();
    if references.next().is_some()
        || (reference.is_some() && text.split_whitespace().nth(1).is_none())
    {
        return Ok(Some(Unresolved));
    }
    let anchor = if reply.is_some() || reference.is_some() {
        reply
    } else if single {
        match native_input::reply_anchor(db, target, None).await? {
            Some(message) if message.clarification => Some(message.id()),
            _ => return Ok(None),
        }
    } else {
        return Ok(Some(Unresolved));
    };
    let mut replies = sqlx::query_as::<_, Pending>(
        "SELECT i.id, w.id AS work,a.id AS attempt,w.attempt_count AS number,a.phase='PLAN' AS planner
       FROM public.messenger_interactions i
       JOIN public.messenger_messages m ON i.prompt_message_id=m.id::text AND m.direction='outbound'
         AND m.messenger_room_id=$1 AND m.status='accepted' AND m.deleted_at IS NULL
         AND m.connection_id=i.connection_id AND m.service_id=i.service_id
         AND m.platform='internal' AND m.user_id=i.user_id
         AND m.messenger_user_id=$8 AND m.sender_messenger_user_id=$9
         AND m.metadata->'native_clarification'=to_jsonb(i.id)
       JOIN public.work w ON i.metadata->'work_id'=to_jsonb(w.id)
         AND w.data->'native_clarification'=to_jsonb(i.id) AND w.agent_id=i.agent_id
       JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
         AND i.metadata->'native_dispatch_attempt'=to_jsonb(a.id)
         AND i.metadata->'clarification_round'=to_jsonb(CASE WHEN a.phase='PLAN' THEN 0 ELSE a.attempt_number-1 END)
       WHERE i.room_id=$1::uuid::text AND i.agent_id=$2 AND i.connection_id=$3 AND i.service_id=$4
         AND i.user_id='user:'||$5::integer::text AND w.requester_user_id=$5 AND i.status='PENDING'
         AND i.kind='planner_clarification' AND i.free_text AND (i.expires_at IS NULL OR i.expires_at>clock_timestamp())
         AND ($7::text IS NULL OR i.reference=lower($7))
         AND ($6::uuid IS NULL OR m.id=$6 OR EXISTS (
           SELECT FROM public.messenger_messages reminder WHERE reminder.id=$6
           AND reminder.messenger_room_id=$1 AND reminder.connection_id=i.connection_id
           AND reminder.service_id=i.service_id AND reminder.direction='outbound'
           AND reminder.status='accepted' AND reminder.deleted_at IS NULL
           AND reminder.platform=m.platform AND reminder.user_id=m.user_id
           AND reminder.messenger_user_id=$8 AND reminder.sender_messenger_user_id=$9
           AND reminder.reply_to=m.remote_message_id AND reminder.metadata->'native_clarification'=to_jsonb(i.id)
           AND reminder.metadata->'interaction_reminder_prompt'=to_jsonb(m.id))) LIMIT 2",
    )
    .bind(target.room_id)
    .bind(target.agent_id)
    .bind(target.connection_id)
    .bind(target.service_id)
    .bind(target.requester)
    .bind(anchor)
    .bind(reference)
    .bind(target.sender_id)
    .bind(target.agent_identity)
    .fetch_all(&mut **db)
    .await?;
    Ok(Some(match replies.pop() {
        Some(pending) if replies.is_empty() => Clarification(pending),
        _ => Unresolved,
    }))
}

pub(crate) async fn resolve(db: &mut Tx<'_>, id: Uuid, message: Uuid) -> Result<bool, sqlx::Error> {
    resolve_text(db, id, message, None).await
}

/// Bind the concealed reply to the exact admitted message. The display text
/// stays in the room. Only the version delivered to Work enters its receipt.
pub(crate) async fn resolve_referrer(
    db: &mut Tx<'_>,
    id: Uuid,
    message: Uuid,
    original: &str,
    delivered: &str,
) -> Result<bool, sqlx::Error> {
    resolve_text(db, id, message, Some((original, delivered))).await
}

async fn resolve_text(
    db: &mut Tx<'_>,
    id: Uuid,
    message: Uuid,
    reply: Option<(&str, &str)>,
) -> Result<bool, sqlx::Error> {
    let (source, delivered) = reply.unzip();
    let resolved=sqlx::query("WITH answer AS (
        UPDATE public.messenger_interactions i SET status='RESOLVED',resolved_at=clock_timestamp(),
            resolution=jsonb_build_object('text',coalesce($4::text,m.text),'message_id',m.id)
        FROM public.messenger_messages m
        WHERE i.id=$1 AND m.id=$2 AND m.messenger_room_id::text=i.room_id AND i.connection_id=m.connection_id
        AND i.service_id=m.service_id AND m.user_id=i.user_id AND m.direction='inbound' AND m.status='admitted'
        AND ($3::text IS NULL OR (i.kind='goal_referrer_question' AND m.text=$3))
        AND m.deleted_at IS NULL AND i.status='PENDING' AND (i.expires_at IS NULL OR i.expires_at>clock_timestamp())
        RETURNING i.reference)
        UPDATE public.messenger_messages SET metadata=metadata||jsonb_build_object('interaction_reference',answer.reference)
        FROM answer WHERE id=$2")
        .bind(id).bind(message).bind(source).bind(delivered).execute(&mut **db).await?;
    Ok(resolved.rows_affected() == 1)
}
