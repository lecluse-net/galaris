//! One human question during a direct Goal cycle. Bind both Goal and Messenger
//! accounts for the complete wait, including reply and reminders.
use super::*;
use crate::app::{
    messenger::{
        self,
        process_choices::{Participant, Recipient},
    },
    services::native_capabilities as caps,
    orchestration::work::scheduled_admission::referrer,
};
use serde_json::Map;
use crate::app::messenger::referrer as external;
mod wait;

fn delivered_answer(text: &str) -> String {
    crate::core::util::redact_secrets(text).unwrap_or_else(|| "[redacted]".to_owned())
}
pub(crate) use wait::{advance, answer};

#[derive(sqlx::FromRow)]
struct Scope {
    cycle: Uuid,
    goal: Uuid,
    user: i32,
    title: String,
    account: i32,
    peer: String,
    platform: String,
    reminders: i32,
    active: bool,
    auto_paused: bool,
}
enum Destination {
    Chat(Recipient),
    External(external::Route),
}
pub(crate) struct Question {
    work: Uuid,
    agent: i32,
    scope: Scope,
    recipient: Destination,
    pub(crate) grant: (i32, i32),
}

impl Question {
    pub(crate) async fn admit(
        tx: &mut Tx<'_>,
        work: Uuid,
        agent: i32,
    ) -> Result<Self, InferenceError> {
        let q = Self::lock(tx, work, agent, true, 2).await?;
        if !q.scope.active {
            return Err(DENIED);
        }
        Ok(q)
    }
    async fn lock(
        tx: &mut Tx<'_>,
        work: Uuid,
        agent: i32,
        executing: bool,
        number: i32,
    ) -> Result<Self, InferenceError> {
        let scope:Scope=sqlx::query_as(
        "SELECT g.id AS goal,c.id AS cycle,g.title,g.referrer_connection_id AS account,
           g.referrer_user_id AS peer,g.referrer_platform AS platform,w.requester_user_id AS \"user\",g.referrer_max_reminders AS reminders,
           g.status='ACTIVE' AS active,coalesce(g.status='PAUSED' AND g.pause_reason='REFERRER_NO_RESPONSE',false) AS auto_paused
        FROM public.work w JOIN public.goals g ON g.id=w.goal_id AND g.agent_id=w.agent_id
        JOIN public.agents a ON a.id=w.agent_id
        JOIN public.goal_cycles c ON c.goal_id=g.id AND c.work_id=w.id
        WHERE w.id=$1 AND w.agent_id=$2 AND a.deleted_at IS NULL AND g.deleted_at IS NULL
          AND NOT g.is_weekly_retrospective AND g.process_definition_id IS NULL
          AND g.referrer_type='MESSENGER' AND (g.referrer_platform='internal' OR g.referrer_platform=ANY($6::text[])) AND g.requester_user_id=w.requester_user_id
          AND g.referrer_connection_id IS NOT NULL AND g.referrer_user_id IS NOT NULL
          AND w.deleted_at IS NULL AND NOT w.cancel_requested AND w.ai AND w.parent_id IS NULL
          AND w.source_work_id IS NULL AND w.plan IS NULL AND w.effort='standard'
          AND w.lease_owner=$4 AND w.attempt_count=$5 AND w.data->>'organization'='direct'
          AND w.dispatch_result#>'{decision_inference,inference_id}' IS NOT NULL
          AND (($3 AND w.status='EXEC' AND NOT w.paused AND w.lease_expires_at>clock_timestamp()) OR
              (NOT $3 AND w.status='DISPATCH' AND w.lease_token IS NULL AND w.data#>>'{input_request,status}'='pending'))
          AND c.status='RUNNING' AND c.verdict IS NULL AND w.data->'goal_cycle_id'=to_jsonb(c.id)
          AND w.data->'native_goal_admission'=jsonb_build_object('schema_version','galaris.goal-work-admission/v1','goal_id',g.id,'cycle_id',c.id)
        FOR SHARE OF a,c FOR NO KEY UPDATE OF g,w")
            .bind(work).bind(agent).bind(executing).bind(referrer::OWNER).bind(number).bind(external::PROTOCOLS).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
        let grant = caps::referrer_account(tx, agent).await?;
        let recipient = if scope.platform != "internal" {
            Destination::External(external::Route::lock(tx, agent, work, external::Recipient {
                account: scope.account, peer: &scope.peer, platform: &scope.platform, user: scope.user,
            }).await?)
        } else {
            if referrers::lock_requester(tx, agent, scope.account, &scope.peer)
                .await
                .map_err(storage)?
                != Some(scope.user)
            {
                return Err(DENIED);
            }
            let recipient = Recipient::admit(tx, agent, scope.user).await?;
            if recipient.identity().2 != scope.account {
                return Err(DENIED);
            }
            Destination::Chat(recipient)
        };
        Ok(Self {
            work,
            agent,
            scope,
            recipient,
            grant,
        })
    }
    pub(crate) async fn verify_resume(
        tx: &mut Tx<'_>,
        work: Uuid,
        agent: i32,
    ) -> Result<(), InferenceError> {
        let q = Self::lock(tx, work, agent, true, 3).await?;
        if !q.scope.active {
            return Err(DENIED);
        }
        let (room, original, delivered): (Uuid, String, String) = sqlx::query_as(
            "SELECT m.messenger_room_id,m.text,i.resolution->>'text' FROM public.messenger_interactions i
            JOIN public.messenger_messages m ON m.id=CASE WHEN pg_input_is_valid(i.resolution->>'message_id','uuid')
                THEN (i.resolution->>'message_id')::uuid END AND m.id::text=i.resolution->>'message_id'
            JOIN public.work w ON w.id=$1 AND w.data#>'{input_request,key}'=to_jsonb(i.id)
            WHERE i.status='RESOLVED' AND i.kind='goal_referrer_question' AND i.metadata->'native_referrer'=$2
              AND m.messenger_room_id::text=i.room_id AND m.deleted_at IS NULL AND m.user_id=i.user_id
              AND m.text IS NOT NULL AND i.resolution->>'text' IS NOT NULL
              AND i.service_id=m.service_id AND m.connection_id=i.connection_id
              AND m.direction='inbound' AND i.connection_id=$3 FOR SHARE OF i,m")
            .bind(work).bind(json!(q.signature())).bind(q.scope.account).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
        if delivered_answer(&original) != delivered {
            return Err(DENIED);
        }
        q.verify_room(tx, room).await
    }
    async fn verify_room(&self, tx: &mut Tx<'_>, room: Uuid) -> Result<(), InferenceError> {
        match &self.recipient {
            Destination::Chat(_) => {
                Participant::lock(tx, self.agent, self.scope.user, room)
                    .await?
                    .verify_recipient(tx, self.agent)
                    .await
            }
            Destination::External(route) if route.room == room => Ok(()),
            _ => Err(DENIED),
        }
    }
    pub(crate) fn signature(&self) -> [u8; 32] {
        Sha256::digest(
            json!([
                self.work,
                self.scope.cycle,
                self.scope.goal,
                self.agent,
                self.grant,
                self.scope.peer,
                match &self.recipient {
                    Destination::Chat(chat) => json!(chat.identity()),
                    Destination::External(route) => json!(route),
                },
            ])
            .to_string(),
        )
        .into()
    }
    pub(crate) async fn call(
        &self,
        tx: &mut Tx<'_>,
        args: &Map<String, Value>,
        operation: Uuid,
        dispatch: bool,
    ) -> Result<Value, InferenceError> {
        if args.len() != 1 {
            return Err(INVALID);
        }
        let body = args
            .get("question")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .and_then(crate::core::util::redact_secrets)
            .ok_or(INVALID)?;
        let body = body.as_str();
        let id = Uuid::new_v5(&self.work, format!("referrer:{operation}").as_bytes());
        let child = Uuid::new_v5(&id, b"await");
        let s = &self.scope;
        let metadata = json!({"goal_id":s.goal,"work_id":self.work,"await_work_id":child,"native_referrer":self.signature()});
        if dispatch {
            if sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.messenger_interactions WHERE kind='goal_referrer_question'
                AND status='PENDING' AND metadata->'goal_id'=to_jsonb($1::uuid))").bind(s.goal).fetch_one(&mut **tx).await.map_err(storage)?{return Err(DENIED)}
            let title = format!("Goal · {}", s.title);
            let room = match &self.recipient {
                Destination::Chat(chat) => {
                    crate::app::messenger::questions::publish(tx, crate::app::messenger::questions::Prompt::Goal(chat,id,&title,body,metadata.clone()))
                        .await?
                }
                Destination::External(route) => {
                    crate::app::messenger::questions::publish(tx,crate::app::messenger::questions::Prompt::ExternalGoal(route,id,&title,body,metadata.clone())).await?
                }
            };
            referrer::stage(
                tx,
                self.work,
                id,
                child,
                room,
                s.account,
                &s.peer,
                &s.platform,
                body,
            )
            .await?;
        }
        let stored=sqlx::query_scalar::<_,bool>("SELECT true FROM public.messenger_interactions i JOIN public.work c ON c.id=$2
          WHERE i.id=$1 AND i.kind='goal_referrer_question' AND i.status='PENDING' AND i.metadata @> $3 AND i.body=$4
          AND c.parent_id=$5 AND c.source_work_id=$5 AND c.objective=$4 AND c.status='DISPATCH' AND c.paused AND c.deleted_at IS NULL FOR SHARE OF i,c")
          .bind(id).bind(child).bind(metadata).bind(body).bind(self.work).fetch_optional(&mut **tx).await.map_err(storage)?;
        if stored != Some(true) {
            return Err(DENIED);
        }
        if matches!(self.recipient, Destination::External(_)) {
            return Ok(json!(
                "The question is queued for the Goal's human referrer. Wait for their answer."
            ));
        }
        Ok(json!(
            "The question has been sent to the Goal's human referrer. Wait for their answer."
        ))
    }
}

pub(crate) async fn serve(state: crate::core::http::AppState) {
    external::serve::<Question>(state).await
}

impl external::Handler for Question {
    async fn paused(tx: &mut Tx<'_>) -> Result<bool, sqlx::Error> {
        super::super::windows::paused(tx).await
    }

    async fn lock(tx: &mut Tx<'_>, work: Uuid, agent: i32) -> Result<external::Pending, InferenceError> {
        let q = Question::lock(tx, work, agent, false, 2).await?;
        let signature = q.signature();
        let Destination::External(route) = q.recipient else {
            return Err(DENIED);
        };
        Ok(external::Pending {
            route,
            signature,
            platform: q.scope.platform,
            active: q.scope.active,
        })
    }

    async fn answer(
        pool: &sqlx::PgPool,
        tx: &mut Tx<'_>,
        key: &crate::core::crypto::Encryption,
        id: Uuid,
        message: Uuid,
    ) -> Result<(), InferenceError> {
        wait::external_answer(pool, tx, key, id, message).await.map_err(|_| DENIED)
    }
}
