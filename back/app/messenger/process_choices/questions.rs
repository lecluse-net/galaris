use super::*;
use crate::app::process::capabilities::{
    DESTINATION, DeliveryError, QUESTION, Question, QuestionKind, WITHDRAW,
};
use serde_json::json;

fn delivery(error: InferenceError) -> DeliveryError {
    match error {
        InferenceError::Storage => DeliveryError::Storage,
        _ => DeliveryError::Denied,
    }
}

pub(crate) fn subscribe() {
    use crate::app::process::capabilities::answers::{PENDING, RESOLUTION};
    PENDING.subscribe(|(tx, id, agent, user, binary, run, room)| Box::pin(async move {
        Ok(sqlx::query("SELECT id FROM public.messenger_interactions i
          WHERE i.id=$1 AND i.status='PENDING' AND (i.expires_at IS NULL OR i.expires_at>clock_timestamp())
          AND i.kind='process_human_activity' AND i.agent_id=$2 AND i.user_id='user:'||$3::integer::text
          AND i.room_id=$6 AND i.metadata->'native_human'='true' AND i.metadata->'attempt_id'=to_jsonb(i.id)
          AND i.metadata->'assigned_user_id'=to_jsonb($3::integer) AND i.metadata->'run_id'=to_jsonb($5::uuid)
          AND i.metadata->'decision'=to_jsonb($4::boolean) AND i.free_text<>$4 FOR UPDATE OF i")
          .bind(id).bind(agent).bind(user).bind(binary).bind(run).bind(room)
          .fetch_optional(&mut **tx).await?.is_some())
    })).expect("unique pending question responder");
    RESOLUTION.subscribe(|(db, id, user, binary, run)| Box::pin(async move {
        sqlx::query_scalar("SELECT resolution FROM public.messenger_interactions
            WHERE id=$1 AND status='RESOLVED' AND resolution IS NOT NULL AND kind='process_human_activity'
              AND metadata->'assigned_user_id'=to_jsonb($2::integer) AND metadata->'run_id'=to_jsonb($4::uuid)
              AND metadata->'attempt_id'=to_jsonb(id) AND metadata->'decision'=to_jsonb($3::boolean)
            FOR SHARE").bind(id).bind(user).bind(binary).bind(run).fetch_optional(db).await
    })).expect("unique question resolution responder");
    DESTINATION.subscribe(|(tx, agent, user)| Box::pin(async move {
        Ok(Recipient::admit(tx, agent, user).await.map_err(delivery)?.identity())
    })).expect("unique question destination responder");
    QUESTION.subscribe(|(tx, question)| Box::pin(send(tx, question)))
        .expect("unique question responder");
    WITHDRAW.subscribe(|(tx, q)| Box::pin(withdraw_human(
        tx, q.id, q.agent, q.attempt, q.run, q.room,
    ))).expect("unique question withdrawal responder");
}

async fn send(tx: &mut Tx<'_>, q: Question<'_>) -> Result<Uuid, DeliveryError> {
    let recipient = Recipient::admit(tx, q.agent, q.user).await.map_err(delivery)?;
    let mut metadata = json!({"assigned_user_id":q.user,"attempt_id":q.attempt,
        "run_id":q.run,"outputs":q.outputs,"files":[],"partial":false,
        "decision":false,"question_id":null,"input":{}});
    let (id, body) = match q.kind {
        QuestionKind::Activity { id, destination } => {
            if recipient.identity() != destination {
                return Err(DeliveryError::Denied);
            }
            metadata["question_id"] = json!(id);
            (id, q.prompt.to_owned())
        }
        QuestionKind::Human { binary, input } => {
            let language = crate::core::user::lock_active_language(tx, q.user)
                .await.map_err(DeliveryError::Language)?
                .ok_or(DeliveryError::Language(sqlx::Error::RowNotFound))?;
            metadata["language"] = json!(language);
            metadata["native_human"] = json!(true);
            metadata["input"] = input.clone();
            metadata["decision"] = json!(binary);
            metadata["partial"] = json!(!binary && !q.outputs.is_null());
            let mut body = q.prompt.to_owned();
            if !binary {
                body.push_str(match language.as_str() {
                    "fr" => "\n\nRépondez dans cette conversation.",
                    "zh" => "\n\n请在此对话中回复。",
                    _ => "\n\nReply in this conversation.",
                });
            }
            (q.attempt, body)
        }
    };
    crate::app::messenger::questions::publish(tx,crate::app::messenger::questions::Prompt::Process(&recipient,id,q.title,&body,metadata)).await.map_err(delivery)
}

use crate::app::process::capabilities::answers;

impl Participant {
    pub(crate) fn into_session(self) -> answers::Participant {
        let session = answers::Participant::new(self.user);
        let participant = std::sync::Arc::new(self);
        let owner = participant.clone();
        session.pending.subscribe(Box::new(move |(tx, offset)| {
            let owner = owner.clone();
            Box::pin(async move { owner.pending(tx, offset).await.map_err(Into::into) })
        })).unwrap_or_else(|_| unreachable!("new reply session"));
        let owner = participant.clone();
        session.request.subscribe(Box::new(move |(tx, reference, round)| {
            let owner = owner.clone();
            Box::pin(async move { owner.request(tx, reference, round).await.map_err(Into::into) })
        })).unwrap_or_else(|_| unreachable!("new reply session"));
        let owner = participant.clone();
        session.verify_recipient.subscribe(Box::new(move |(tx, agent)| {
            let owner = owner.clone();
            Box::pin(async move { owner.verify_recipient(tx, agent).await.map_err(Into::into) })
        })).unwrap_or_else(|_| unreachable!("new reply session"));
        let owner = participant.clone();
        session.resolve.subscribe(Box::new(move |(tx, request, data)| {
            let owner = owner.clone();
            Box::pin(async move { owner.resolve(tx, request, data).await.map_err(Into::into) })
        })).unwrap_or_else(|_| unreachable!("new reply session"));
        let owner = participant.clone();
        session.reply_media.subscribe(Box::new(move |(tx, round, attempt, uri)| {
            let owner = owner.clone();
            Box::pin(async move { owner.reply_media(tx, round, attempt, uri).await.map_err(Into::into) })
        })).unwrap_or_else(|_| unreachable!("new reply session"));
        let owner = participant.clone();
        session.contribution.subscribe(Box::new(move |(tx, round)| {
            let owner = owner.clone();
            Box::pin(async move { owner.contribution(tx, round).await.map_err(Into::into) })
        })).unwrap_or_else(|_| unreachable!("new reply session"));
        let owner = participant.clone();
        session.remember_contribution.subscribe(Box::new(move |(tx, request, round)| {
            let owner = owner.clone();
            Box::pin(async move { owner.remember_contribution(tx, request, round).await.map_err(Into::into) })
        })).unwrap_or_else(|_| unreachable!("new reply session"));
        let owner = participant.clone();
        session.earlier_answers.subscribe(Box::new(move |(tx, request, current)| {
            let owner = owner.clone();
            Box::pin(async move { owner.earlier_answers(tx, request, current).await.map_err(Into::into) })
        })).unwrap_or_else(|_| unreachable!("new reply session"));
        session
    }
}
