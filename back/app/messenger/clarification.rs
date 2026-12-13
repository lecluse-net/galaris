//! Native free-text questions. The room, recipient, inbound anchor and prompt
//! are joined again before accepting a reply, even for an explicit reply ID.
use super::{
    native_input::Target,
    native_reply::{self, Reply, ReplySource},
};
use crate::app::harness::contracts::InferenceError;
use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) struct Question<'a> {
    pub room: Uuid,
    pub anchor: Uuid,
    pub work: Uuid,
    pub attempt: Uuid,
    pub agent: i32,
    pub requester: i32,
    pub number: i32,
    pub language: &'a str,
    pub body: &'a str,
}

pub(crate) async fn ask(db: &mut Tx<'_>, question: Question<'_>) -> Result<Uuid, InferenceError> {
    let title = match question.language {
        "fr" => "Précision nécessaire",
        "zh" => "需要补充说明",
        _ => "Clarification needed",
    };
    let id = Uuid::new_v4();
    let reference = id.simple().to_string()[..12].to_owned();
    let text = format!("{title}\n{}", question.body);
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
            m.user_id,$4,$5,'[]',true,$6,m.id::text,clock_timestamp()+interval '72 hours'
        FROM public.messenger_messages m
        WHERE m.id=$7 AND m.user_id='user:'||$8::integer::text AND m.messenger_room_id=$9")
        .bind(id).bind(reference).bind(question.agent).bind(title).bind(question.body)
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

pub(crate) async fn pending(
    db: &mut Tx<'_>,
    target: &Target,
    anchor: Option<Uuid>,
) -> Result<Option<Pending>, sqlx::Error> {
    // Implicit replies are safe only for one unambiguous first question.
    let mut replies = sqlx::query_as::<_, Pending>(
        "SELECT i.id, w.id AS work,a.id AS attempt,w.attempt_count AS number,a.phase='PLAN' AS planner
       FROM public.messenger_interactions i
       JOIN public.messenger_messages m ON i.prompt_message_id=m.id::text AND m.direction='outbound'
         AND m.messenger_room_id=$1 AND m.status='accepted' AND m.deleted_at IS NULL
         AND m.connection_id=i.connection_id AND m.service_id=i.service_id
         AND m.metadata->'native_clarification'=to_jsonb(i.id)
       JOIN public.work w ON i.metadata->'work_id'=to_jsonb(w.id)
         AND w.data->'native_clarification'=to_jsonb(i.id) AND w.agent_id=i.agent_id
       JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
         AND i.metadata->'native_dispatch_attempt'=to_jsonb(a.id)
         AND i.metadata->'clarification_round'=to_jsonb(CASE WHEN a.phase='PLAN' THEN 0 ELSE a.attempt_number-1 END)
       WHERE i.room_id=$1::uuid::text AND i.agent_id=$2 AND i.connection_id=$3 AND i.service_id=$4
         AND i.user_id='user:'||$5::integer::text AND w.requester_user_id=$5 AND i.status='PENDING'
         AND i.kind='planner_clarification' AND i.free_text AND i.expires_at>clock_timestamp()
         AND ($6::uuid IS NULL OR m.id=$6 OR EXISTS (
           SELECT FROM public.messenger_messages reminder WHERE reminder.id=$6
           AND reminder.messenger_room_id=$1 AND reminder.connection_id=i.connection_id
           AND reminder.service_id=i.service_id AND reminder.direction='outbound'
           AND reminder.status='accepted' AND reminder.deleted_at IS NULL
           AND reminder.reply_to=m.remote_message_id AND reminder.metadata->'native_clarification'=to_jsonb(i.id)
           AND reminder.metadata->'interaction_reminder_prompt'=to_jsonb(m.id))) LIMIT 2",
    )
    .bind(target.room_id)
    .bind(target.agent_id)
    .bind(target.connection_id)
    .bind(target.service_id)
    .bind(target.requester)
    .bind(anchor)
    .fetch_all(&mut **db)
    .await?;
    if replies.len() != 1 || (anchor.is_none() && replies[0].number != 1 && !replies[0].planner) {
        return Ok(None);
    }
    Ok(replies.pop())
}

pub(crate) async fn resolve(db: &mut Tx<'_>, id: Uuid, message: Uuid) -> Result<bool, sqlx::Error> {
    let resolved=sqlx::query("WITH answer AS (
        UPDATE public.messenger_interactions i SET status='RESOLVED',resolved_at=clock_timestamp(),
            resolution=jsonb_build_object('text',m.text,'message_id',m.id)
        FROM public.messenger_messages m
        WHERE i.id=$1 AND m.id=$2 AND m.messenger_room_id::text=i.room_id AND i.connection_id=m.connection_id
        AND i.service_id=m.service_id AND m.user_id=i.user_id AND m.direction='inbound' AND m.status='admitted'
        AND m.deleted_at IS NULL AND i.status='PENDING' AND i.expires_at>clock_timestamp()
        RETURNING i.reference)
        UPDATE public.messenger_messages SET metadata=metadata||jsonb_build_object('interaction_reference',answer.reference)
        FROM answer WHERE id=$2")
        .bind(id).bind(message).execute(&mut **db).await?;
    Ok(resolved.rows_affected() == 1)
}
