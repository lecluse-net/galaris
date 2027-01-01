//! Exact participant binding for Process choices in internal direct rooms.
pub(crate) mod reminders;
pub(crate) use reminders::serve_reminders;
use crate::app::inference::contracts::InferenceError;
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
mod mail;
mod questions;
pub(crate) use questions::subscribe;
type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: InferenceError = InferenceError::Forbidden;
fn db(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

pub(crate) struct Participant {
    pub(crate) user: i32,
    agent: i32,
    room: Uuid,
    connection: i32,
    service: i32,
    external: String,
}
impl Participant {
    async fn post_prompt(
        &self,
        tx: &mut Tx<'_>,
        id: Uuid,
        key: &str,
        locator: &str,
        text: &str,
    ) -> Result<Uuid, InferenceError> {
        sqlx::query_scalar("INSERT INTO public.messenger_messages(
      id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id,
      messenger_user_id,sender_messenger_user_id,room_id,user_id,text,status,metadata)
      SELECT gen_random_uuid(),r.connection_id,$2,'internal',$3,'outbound',r.id,h.id,a.id,r.external_id,h.external_id,$4,'accepted',
       jsonb_build_object('sender_id',a.external_id,'sender_display_name',a.display_name,'sender_agent_id',a.agent_id,
        'sender_is_ai',true,'sender_profile','{}'::jsonb,'recipient_id',h.external_id,'recipient_display_name',h.display_name,
        'recipient_agent_id',NULL,'recipient_is_ai',false,$8::text,$7::uuid)
      FROM public.messenger_rooms r
      JOIN public.messenger_users a ON a.service_id=$2 AND a.agent_id=$5 AND a.is_ai AND a.deleted_at IS NULL
      JOIN public.messenger_users h ON h.service_id=$2 AND h.galaris_user_id=$6 AND NOT h.is_ai AND h.deleted_at IS NULL
      WHERE r.id=$1 AND a.external_id='agent:'||$5::integer::text AND h.external_id='user:'||$6::integer::text RETURNING id")
   .bind(self.room).bind(self.service).bind(locator).bind(text).bind(self.agent).bind(self.user).bind(id).bind(key)
   .fetch_one(&mut **tx).await.map_err(db)
    }

    pub(crate) async fn lock(
        tx: &mut Tx<'_>,
        agent: i32,
        user: i32,
        room: Uuid,
    ) -> Result<Self, InferenceError> {
        let (connection,service,external):(i32,i32,String)=sqlx::query_as(
        "SELECT c.id,c.service_id,u.external_id FROM public.messenger_rooms r
           JOIN public.connections c ON r.connection_id=c.id AND c.active AND c.agent_id=$2
           JOIN public.services s ON s.id=c.service_id AND s.code='chat'
           JOIN public.messenger_room_users m ON m.room_id=r.id
           JOIN public.messenger_users u ON u.id=m.user_id AND u.service_id=s.id AND u.galaris_user_id=$3
           WHERE r.id=$1 AND r.kind='direct' AND r.deleted_at IS NULL
             AND u.agent_id IS NULL AND NOT u.is_ai AND u.deleted_at IS NULL AND u.external_id=$4
           FOR SHARE OF r,c,s,m,u").bind(room).bind(agent).bind(user).bind(format!("user:{user}"))
             .fetch_optional(&mut **tx).await.map_err(db)?.ok_or(DENIED)?;
        Ok(Self {
            user,
            agent,
            room,
            connection,
            service,
            external,
        })
    }

    pub(crate) async fn pending(
        &self,
        tx: &mut Tx<'_>,
        offset: i64,
    ) -> Result<Vec<Choice>, InferenceError> {
        sqlx::query_as("SELECT reference,title,body,metadata FROM public.messenger_interactions
            WHERE agent_id=$1 AND connection_id=$2 AND service_id=$3 AND room_id=$4 AND (user_id IS NULL OR user_id=$5)
              AND kind='process_human_activity' AND status='PENDING' AND (expires_at IS NULL OR expires_at>clock_timestamp())
            ORDER BY created_at DESC,id DESC OFFSET $6 LIMIT 20 FOR SHARE")
           .bind(self.agent).bind(self.connection).bind(self.service).bind(self.room.to_string()).bind(&self.external)
           .bind(offset).fetch_all(&mut **tx).await.map_err(db)
    }
}

use crate::app::process::capabilities::answers::{Choice, Request};
impl Participant {
    /// Use the same input that established the participant and the current
    /// request. An unrelated prior message cannot complete this activity.
    pub(crate) async fn contribution(
        &self,
        tx: &mut Tx<'_>,
        round: Uuid,
    ) -> Result<Value, InferenceError> {
        sqlx::query_scalar(
            "SELECT jsonb_build_object('text',m.text,'attachments',coalesce(m.metadata->'resource_uris','[]'::jsonb))
             FROM public.conversation_round_messages l
             JOIN public.messenger_messages m ON l.message_id=m.id
             JOIN public.messenger_users u ON u.id=m.sender_messenger_user_id
             WHERE l.round_id=$1 AND l.role='input' AND m.messenger_room_id=$2
               AND m.requester_user_id=$3 AND m.connection_id=$4 AND m.service_id=$5
               AND m.direction='inbound' AND m.platform='internal' AND m.status='admitted'
               AND m.deleted_at IS NULL AND u.galaris_user_id=$3 AND NOT u.is_ai AND u.deleted_at IS NULL
             ORDER BY m.journal_position DESC LIMIT 1 FOR SHARE OF l,m,u",
        )
        .bind(round).bind(self.room).bind(self.user).bind(self.connection).bind(self.service)
        .fetch_optional(&mut **tx).await.map_err(db)?.ok_or(DENIED)
    }

    /// Keep a link to this participant's contribution, never an inferred
    /// answer. Only a later reply to this exact open activity can use it.
    pub(crate) async fn remember_contribution(
        &self,
        tx: &mut Tx<'_>,
        request: &Request,
        round: Uuid,
    ) -> Result<(), InferenceError> {
        let count = sqlx::query(
            "UPDATE public.messenger_interactions SET metadata=jsonb_set(metadata,'{reply_rounds}',
                CASE WHEN metadata->'reply_rounds' ? ($2::uuid)::text THEN metadata->'reply_rounds'
                     ELSE coalesce(metadata->'reply_rounds','[]'::jsonb)||to_jsonb($2::uuid) END)
             WHERE id=$1 AND status='PENDING' AND kind='process_human_activity' AND free_text
               AND metadata->'native_human'='true' AND metadata->'attempt_id'=to_jsonb($1::uuid)
               AND agent_id=$3 AND connection_id=$4 AND service_id=$5 AND room_id=$6 AND user_id=$7
               AND (expires_at IS NULL OR expires_at>clock_timestamp())",
        )
        .bind(request.id)
        .bind(round)
        .bind(self.agent)
        .bind(self.connection)
        .bind(self.service)
        .bind(self.room.to_string())
        .bind(&self.external)
        .execute(&mut **tx)
        .await
        .map_err(db)?
        .rows_affected();
        if count != 1 {
            return Err(DENIED);
        }
        Ok(())
    }

    pub(crate) async fn earlier_answers(
        &self,
        tx: &mut Tx<'_>,
        request: &Request,
        current: Uuid,
    ) -> Result<Vec<String>, InferenceError> {
        let Some(ids) = request.metadata.get("reply_rounds") else {
            return Ok(Vec::new());
        };
        let ids = serde_json::from_value::<Vec<Uuid>>(ids.clone()).map_err(|_| DENIED)?;
        sqlx::query_scalar(
            "SELECT m.text FROM public.conversation_round_messages l
             JOIN public.messenger_messages m ON l.message_id=m.id
             JOIN public.messenger_users u ON u.id=m.sender_messenger_user_id
             WHERE l.round_id=ANY($1) AND l.round_id<>$7 AND l.role='input' AND m.messenger_room_id=$2
               AND m.requester_user_id=$3 AND m.connection_id=$4 AND m.service_id=$5
               AND m.direction='inbound' AND m.platform='internal' AND m.status='admitted'
               AND m.deleted_at IS NULL AND u.galaris_user_id=$3 AND u.external_id=$6 AND u.service_id=$5
               AND NOT u.is_ai AND u.deleted_at IS NULL AND trim(m.text)<>''
             ORDER BY m.journal_position FOR SHARE OF l,m,u",
        ).bind(ids).bind(self.room).bind(self.user).bind(self.connection)
         .bind(self.service).bind(&self.external).bind(current)
         .fetch_all(&mut **tx).await.map_err(db)
    }

    pub(crate) async fn request(
        &self,
        tx: &mut Tx<'_>,
        reference: &str,
        round: Option<Uuid>,
    ) -> Result<Request, InferenceError> {
        // Context::lock serializes admissions. A new input arriving before
        // dispatch invalidates the interpretation of the prior human reply.
        let request=sqlx::query_as::<_,Request>("SELECT i.id,i.metadata,i.status,i.resolution,i.title,i.body,i.prompt_message_id
            FROM public.messenger_interactions i
            WHERE i.agent_id=$1 AND i.connection_id=$2 AND i.service_id=$3 AND i.room_id=$4 AND i.user_id=$5
              AND i.reference=$6 AND i.kind='process_human_activity' AND i.free_text AND i.metadata->'interpretation_required'='true'::jsonb
              AND (i.status='RESOLVED' OR (i.status='PENDING' AND (i.expires_at IS NULL OR i.expires_at>clock_timestamp())))
              AND ($7::uuid IS NULL OR EXISTS(
                  SELECT FROM public.conversation_round_messages l
                  JOIN public.messenger_messages m ON m.id=l.message_id AND m.messenger_room_id=$8
                  JOIN public.messenger_users u ON u.id=m.sender_messenger_user_id AND u.external_id=$5
                  WHERE l.round_id=$7 AND l.role='input' AND m.direction='inbound' AND m.deleted_at IS NULL
                    AND m.requester_user_id=$9 AND m.platform='internal' AND m.status='admitted'
                    AND m.connection_id=$2 AND m.service_id=$3 AND u.service_id=$3 AND NOT u.is_ai AND u.galaris_user_id=$9
                    AND NOT EXISTS(SELECT FROM public.messenger_messages n WHERE n.messenger_room_id=$8
                      AND n.direction='inbound' AND n.deleted_at IS NULL AND n.journal_position>m.journal_position)
                  FOR SHARE OF l,m,u))
            FOR UPDATE OF i").bind(self.agent).bind(self.connection).bind(self.service).bind(self.room.to_string())
            .bind(&self.external).bind(reference).bind(round).bind(self.room).bind(self.user)
            .fetch_optional(&mut **tx).await.map_err(db)?.ok_or(DENIED)?;
        if request.metadata["assigned_user_id"] != self.user {
            return Err(DENIED);
        }
        Ok(request)
    }

    /// Accept an upload from the current reply, or one explicitly associated
    /// with a previous incomplete answer to this same pending attempt.
    pub(crate) async fn reply_media(
        &self,
        tx: &mut Tx<'_>,
        round: Uuid,
        attempt: Uuid,
        uri: &str,
    ) -> Result<Option<String>, InferenceError> {
        let row: Option<(Uuid, String, Value)> = sqlx::query_as(
            "SELECT f.id,f.media_type,m.metadata#>'{process_upload,role}'
             FROM public.conversation_round_messages l
             JOIN public.messenger_messages m ON m.id=l.message_id
             JOIN public.messenger_users u ON u.id=m.sender_messenger_user_id
             JOIN public.messenger_message_files a ON a.message_id=m.id
             JOIN public.files f ON f.id=a.file_id
             JOIN public.file_aliases alias ON alias.file_id=f.id AND alias.uri=$7
             WHERE l.role='input' AND m.messenger_room_id=$2
               AND m.connection_id=$3 AND m.service_id=$4 AND m.requester_user_id=$5
               AND m.platform='internal' AND m.direction='inbound' AND m.status='admitted'
               AND m.deleted_at IS NULL AND u.galaris_user_id=$5 AND u.service_id=$4
               AND NOT u.is_ai AND u.deleted_at IS NULL AND m.metadata ? 'rust_chat_file'
               AND m.metadata#>'{process_upload,request}'=to_jsonb($6::uuid)
               AND m.metadata->'resource_uris' ? $7
               AND (l.round_id=$1 OR EXISTS(
                   SELECT FROM public.messenger_interactions i WHERE i.id=$6 AND i.status='PENDING'
                     AND i.agent_id=$8 AND i.connection_id=$3 AND i.service_id=$4 AND i.room_id=$2::uuid::text
                     AND i.metadata->'reply_rounds' ? l.round_id::text AND i.metadata->'assigned_user_id'=to_jsonb($5::integer)
                     AND i.metadata->'native_human'='true' AND i.metadata->'attempt_id'=to_jsonb(i.id)))
               AND EXISTS (SELECT FROM public.conversation_round_messages cur
                   JOIN public.messenger_messages latest ON latest.id=cur.message_id
                   WHERE cur.round_id=$1 AND cur.role='input' AND latest.direction='inbound'
                     AND latest.messenger_room_id=$2 AND latest.deleted_at IS NULL AND latest.requester_user_id=$5
                     AND latest.journal_position>=m.journal_position
                     AND NOT EXISTS (SELECT FROM public.messenger_messages newer
                        WHERE newer.messenger_room_id=$2 AND newer.direction='inbound'
                        AND newer.deleted_at IS NULL AND newer.journal_position>latest.journal_position))
             FOR SHARE OF l,m,u,a,f,alias",
        )
        .bind(round).bind(self.room).bind(self.connection).bind(self.service)
        .bind(self.user).bind(attempt).bind(uri).bind(self.agent)
        .fetch_optional(&mut **tx).await.map_err(db)?;
        let Some((file, media, role)) = row else {
            return Ok(None);
        };
        let role = serde_json::from_value(role).map_err(|_| DENIED)?;
        let resolved = super::native_resources::resolve_chat_file(
            tx, self.room, self.agent, self.user, role, uri,
        )
        .await?;
        Ok(resolved.filter(|(id, _)| *id == file).map(|_| media))
    }

    pub(crate) async fn resolve(
        &self,
        tx: &mut Tx<'_>,
        request: &Request,
        data: &Value,
    ) -> Result<(), InferenceError> {
        let changed=sqlx::query("UPDATE public.messenger_interactions SET status='RESOLVED',resolved_at=clock_timestamp(),
           resolution=jsonb_build_object('data',$2::jsonb) WHERE id=$1 AND status='PENDING'
           AND (expires_at IS NULL OR expires_at>clock_timestamp())")
        .bind(request.id).bind(data).execute(&mut **tx).await.map_err(db)?.rows_affected();
        if changed != 1 {
            return Err(DENIED);
        }
        if let Some(message) = request
            .prompt_message_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok())
        {
            super::notify_message(tx, self.room, message, false)
                .await
                .map_err(db)?;
        }
        Ok(())
    }
}

enum Purpose {
    Question(Value, Option<Uuid>),
    Process,
    Goal,
    Approval(Uuid, Value, Option<Uuid>),
    Remembered(Value),
}

pub(crate) struct Recipient {
    agent: i32,
    user: i32,
    connection: super::native_room::DirectConnection,
}
impl Recipient {
    /// The Agent requests consent from its responsible human. No user is
    /// sending a Chat message on another person's behalf.
    pub(crate) async fn permission_manager(
        tx: &mut Tx<'_>,
        agent: i32,
        user: i32,
    ) -> Result<Option<Self>, sqlx::Error> {
        if !super::native_input::channel_enabled(tx).await?
            || !crate::app::agent::dialogue::lock_human_dialogue(tx, agent, user).await?
        {
            return Ok(None);
        }
        Ok(super::native_room::lock_connection(tx, agent)
            .await?
            .map(|connection| Self {
                agent,
                user,
                connection,
            }))
    }

    pub(crate) async fn admit(
        tx: &mut Tx<'_>,
        agent: i32,
        user: i32,
    ) -> Result<Self, InferenceError> {
        if !super::native_input::channel_enabled(tx).await.map_err(db)?
            || !crate::core::authorize::lock_any(tx, user, None, &["CHAT_SEND"])
                .await
                .map_err(db)?
            || !crate::app::agent::dialogue::lock_human_dialogue(tx, agent, user)
                .await
                .map_err(db)?
        {
            return Err(DENIED);
        }
        let connection = super::native_room::lock_connection(tx, agent)
            .await
            .map_err(db)?
            .ok_or(DENIED)?;
        Ok(Self {
            agent,
            user,
            connection,
        })
    }
    pub(crate) fn identity(&self) -> (i32, i32, i32) {
        (
            self.user,
            self.connection.service_id(),
            self.connection.connection_id(),
        )
    }

    pub(crate) async fn send(
        &self,
        tx: &mut Tx<'_>,
        id: Uuid,
        title: &str,
        body: &str,
        metadata: Value,
    ) -> Result<Uuid, InferenceError> {
        self.send_inner(tx, id, title, body, metadata, Purpose::Process)
            .await
    }

    pub(crate) async fn send_goal(
        &self,
        tx: &mut Tx<'_>,
        id: Uuid,
        title: &str,
        body: &str,
        metadata: Value,
    ) -> Result<Uuid, InferenceError> {
        self.send_inner(tx, id, title, body, metadata, Purpose::Goal)
            .await
    }

    // Permission prompts must stay between this agent and its reviewer.
    // The source wins over recency. A previously delivered prompt is pinned.
    async fn private_recipient_room(
        &self,
        tx: &mut Tx<'_>,
        preferred: Option<Uuid>,
        pinned: bool,
    ) -> Result<Option<Uuid>, InferenceError> {
        let (_, service, connection) = self.identity();
        sqlx::query_scalar(
            "SELECT r.id FROM public.messenger_rooms r
             JOIN public.messenger_room_users m ON m.room_id=r.id AND NOT m.archived
             JOIN public.messenger_users u ON u.id=m.user_id AND NOT u.is_ai AND u.deleted_at IS NULL
             JOIN public.messenger_room_users peer ON peer.room_id=r.id
             JOIN public.messenger_users a ON a.id=peer.user_id AND a.is_ai AND a.deleted_at IS NULL
             WHERE r.connection_id=$1 AND r.kind='direct' AND r.conversation_type='text'
               AND r.deleted_at IS NULL AND (NOT $8 OR r.id=$2::uuid)
               AND u.service_id=$3 AND u.galaris_user_id=$4 AND u.external_id=$5 AND u.agent_id IS NULL
               AND a.service_id=$3 AND a.agent_id=$6 AND a.external_id=$7 AND a.galaris_user_id IS NULL
               AND NOT EXISTS(SELECT FROM public.messenger_room_users extra
                              WHERE extra.room_id=r.id AND extra.user_id NOT IN (m.user_id,peer.user_id))
             ORDER BY (r.id=$2) DESC NULLS LAST, coalesce(r.updated_at,r.created_at) DESC,r.id DESC LIMIT 1
             FOR UPDATE OF r FOR SHARE OF m,u,peer,a"
        ).bind(connection).bind(preferred).bind(service).bind(self.user).bind(format!("user:{}",self.user))
            .bind(self.agent).bind(format!("agent:{}",self.agent))
            .bind(pinned)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db)
    }

    async fn permission_room(
        &self,
        tx: &mut Tx<'_>,
        preferred: Option<Uuid>,
    ) -> Result<Option<Uuid>, InferenceError> {
        if let Some(room) = self.private_recipient_room(tx, preferred, false).await? {
            return Ok(Some(room));
        }
        // Two independent decisions can arrive before the first private
        // thread exists. Recheck after the creator commits, keeping the lock
        // through insertion of the room and the prompt.
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended(
                 'galaris-permission-room:' || $1::integer::text || ':' || $2::integer::text, 0))",
        )
        .bind(self.connection.connection_id())
        .bind(self.user)
        .execute(&mut **tx)
        .await
        .map_err(db)?;
        self.private_recipient_room(tx, preferred, false).await
    }

    pub(super) async fn ask_once(
        &self,
        tx: &mut Tx<'_>,
        request: Uuid,
        title: &str,
        detail: &str,
        room: Option<Uuid>,
    ) -> Result<Uuid, InferenceError> {
        let id = Uuid::new_v4();
        let reference = id.simple().to_string()[..12].to_ascii_uppercase();
        let body = format!(
            "{detail}\nPermanent choices apply to this function on this connection. For a one-time decision, reply exactly: allow #{reference} / deny #{reference}"
        );
        self.send_inner(
            tx,
            id,
            title,
            &body,
            serde_json::json!({"native_decision":true,"authorization_request_id":request}),
            Purpose::Approval(request, super::choices::options(), room),
        )
        .await?;
        Ok(id)
    }

    /// Button-only decisions use the Services journal. They must not enable
    /// the separate, text-based directory approval capability.
    pub(crate) async fn ask_authorization(
        &self,
        tx: &mut Tx<'_>,
        request: Uuid,
        title: &str,
        body: &str,
        language: &str,
        options: Value,
        room: Option<Uuid>,
    ) -> Result<Uuid, InferenceError> {
        let (_, service, connection) = self.identity();
        if !super::native_input::connection_channel_enabled(tx, service, connection)
            .await
            .map_err(db)?
        {
            return Err(DENIED);
        }
        // A previous worker may have committed the prompt before linking it
        // to the journal. Recover only the exact, still private delivery.
        let prior: Option<(Uuid, Option<String>, bool)> = sqlx::query_as(
            "SELECT i.id,i.room_id,coalesce(i.user_id=$3 AND i.connection_id=$4 AND i.service_id=$5
               AND i.metadata->>'authorization_request_id'=$6 AND i.status='PENDING' AND NOT i.free_text
               AND (i.expires_at IS NULL OR i.expires_at>clock_timestamp()) AND EXISTS (
                 SELECT FROM public.messenger_messages p WHERE p.id::text=i.prompt_message_id
                   AND p.messenger_room_id::text=i.room_id AND p.connection_id=i.connection_id
                   AND p.service_id=i.service_id AND p.platform='internal' AND p.direction='outbound'
                   AND p.deleted_at IS NULL
               ),false)
             FROM public.messenger_interactions i WHERE i.agent_id=$1 AND i.kind='tool_action_authorization'
               AND i.metadata->>'idempotency_key'=$2 ORDER BY i.created_at DESC LIMIT 1 FOR UPDATE",
        )
        .bind(self.agent).bind(format!("authorization:{request}")).bind(format!("user:{}",self.user))
        .bind(connection).bind(service).bind(request.to_string())
        .fetch_optional(&mut **tx).await.map_err(db)?;
        if let Some((id, room, valid)) = prior {
            let room = room.filter(|_| valid).and_then(|v| Uuid::parse_str(&v).ok()).ok_or(DENIED)?;
            self.private_recipient_room(tx, Some(room), true).await?.ok_or(DENIED)?;
            return Ok(id);
        }
        let id = Uuid::new_v4();
        self.send_inner(
            tx,
            id,
            title,
            body,
            serde_json::json!({"authorization_request_id":request,
                "language":language,"interpretation_required":false}),
            Purpose::Approval(request, options, room),
        )
        .await?;
        Ok(id)
    }

    pub(super) async fn ask_permission(
        &self,
        tx: &mut Tx<'_>,
        id: Uuid,
        title: &str,
        body: &str,
        metadata: Value,
        options: Value,
    ) -> Result<Uuid, InferenceError> {
        self.send_inner(tx, id, title, body, metadata, Purpose::Remembered(options))
            .await
    }

    pub(super) async fn ask(
        &self, tx: &mut Tx<'_>, id: Uuid, title: &str, body: &str,
        metadata: Value, options: Value, room: Option<Uuid>,
    ) -> Result<Uuid, InferenceError> {
        self.send_inner(tx, id, title, body, metadata, Purpose::Question(options, room)).await
    }

    async fn send_inner(
        &self,
        tx: &mut Tx<'_>,
        id: Uuid,
        title: &str,
        body: &str,
        metadata: Value,
        purpose: Purpose,
    ) -> Result<Uuid, InferenceError> {
        use serde_json::json;
        let (kind, key, locator) = if matches!(purpose, Purpose::Remembered(_)) {
            (
                "remembered_permission",
                "native_permission",
                format!("permission:{id}"),
            )
        } else if let Purpose::Approval(request, _, _) = &purpose {
            (
                "tool_action_authorization",
                "native_decision",
                format!("authorization:{request}"),
            )
        } else if matches!(purpose, Purpose::Question(..)) {
            ("question", "native_question", format!("question:{id}"))
        } else if matches!(purpose, Purpose::Goal) {
            (
                "goal_referrer_question",
                "native_goal_question",
                format!("goal-referrer:{id}"),
            )
        } else {
            (
                "process_human_activity",
                "native_process_question",
                format!("process-human:{id}"),
            )
        };
        let reference = id.simple().to_string()[..12].to_ascii_uppercase();
        let existing = match &purpose {
            Purpose::Approval(_, _, preferred) | Purpose::Question(_, preferred) =>
                self.permission_room(tx, *preferred).await?,
            Purpose::Remembered(_) => self.permission_room(tx, None).await?,
            _ => None,
        };
        let room = match existing {
            Some(room) => room,
            None => self
                .connection
                .create(tx, self.user, Some(title), None, true)
                .await
                .map_err(db)?
                .ok_or(DENIED)?,
        };
        let confirmed = Participant::lock(tx, self.agent, self.user, room).await?;
        let text = format!("{title} · #{reference}\n{body}");
        let message = confirmed.post_prompt(tx, id, key, &locator, &text).await?;
        let mut metadata = metadata;
        let decision = matches!(purpose, Purpose::Process) && metadata["decision"] == true;
        if matches!(purpose, Purpose::Process) && !decision {
            metadata["interpretation_required"] = json!(true);
            if metadata["question_id"] == json!(id) {
                reminders::schedule(&mut metadata, 24, 48);
            }
        }
        let choice = decision || matches!(purpose, Purpose::Approval(..) | Purpose::Remembered(_))
            || matches!(&purpose, Purpose::Question(options, _) if options != &json!([]));
        let options = match purpose {
            Purpose::Question(options, _) | Purpose::Remembered(options) | Purpose::Approval(_, options, _) => options,
            Purpose::Process if decision => {
                let (yes,no) = match metadata["language"].as_str(){
                    Some("fr")=>("Oui","Non"),Some("zh")=>("是","否"),_=>("Yes","No")
                };
                json!([{"id":"true","label":yes},{"id":"false","label":no}])
            }
            _ => json!([]),
        };
        metadata["idempotency_key"] = json!(locator);
        sqlx::query("INSERT INTO public.messenger_interactions(id,reference,kind,agent_id,connection_id,service_id,room_id,user_id,
      title,body,options,free_text,metadata,prompt_message_id,expires_at)
      VALUES($1,$2,$12,$3,$4,$5,$6,$7,$8,$9,$13,$14,$10,$11,NULL)")
    .bind(id).bind(reference).bind(self.agent).bind(confirmed.connection).bind(confirmed.service).bind(room.to_string()).bind(confirmed.external)
    .bind(title).bind(body).bind(metadata).bind(message.to_string()).bind(kind).bind(options).bind(!choice).execute(&mut **tx).await.map_err(db)?;
        super::notify_message(tx, room, message, true)
            .await
            .map_err(db)?;
        Ok(room)
    }
}

impl Participant {
    pub(crate) async fn verify_recipient(
        &self,
        tx: &mut Tx<'_>,
        agent: i32,
    ) -> Result<(), InferenceError> {
        if agent != self.agent
            || Recipient::admit(tx, agent, self.user).await?.identity()
                != (self.user, self.service, self.connection)
        {
            return Err(DENIED);
        }
        Ok(())
    }
}

pub(crate) async fn withdraw_human(
    tx: &mut Tx<'_>,
    id: Uuid,
    agent: i32,
    attempt: Uuid,
    run: Uuid,
    room: Option<&str>,
) -> Result<bool, sqlx::Error> {
    // A Chat submission may hold this row while waiting for the run.
    // Retry a busy or missing row on the next tick.
    let locked: Option<bool> = sqlx::query_scalar(
        "SELECT status='PENDING' FROM public.messenger_interactions
         WHERE id=$1 AND agent_id=$2 AND kind='process_human_activity'
           AND metadata->'attempt_id'=to_jsonb($3::uuid)
           AND metadata->'run_id'=to_jsonb($4::uuid) AND room_id=$5
         FOR UPDATE SKIP LOCKED",
    )
    .bind(id)
    .bind(agent)
    .bind(attempt)
    .bind(run)
    .bind(room)
    .fetch_optional(&mut **tx)
    .await?;
    if locked == Some(true) {
        close(tx, id).await?;
    }
    Ok(locked.is_some())
}

pub(crate) async fn close(tx: &mut Tx<'_>, id: Uuid) -> Result<(), sqlx::Error> {
    let pending:Option<(String,Option<String>)>=sqlx::query_as("UPDATE public.messenger_interactions SET status='CANCELLED',resolved_at=clock_timestamp()
 WHERE id=$1 AND kind IN ('process_human_activity','goal_referrer_question') AND status='PENDING' RETURNING room_id,prompt_message_id")
 .bind(id).fetch_optional(&mut **tx).await?;
    if let Some((room, Some(message))) = pending
        && let (Ok(room), Ok(message)) = (Uuid::parse_str(&room), Uuid::parse_str(&message))
    {
        super::notify_message(tx, room, message, false).await?;
    }
    Ok(())
}

pub(crate) async fn remind(
    tx: &mut Tx<'_>,
    prompt: Uuid,
    interaction: Uuid,
    number: i32,
) -> Result<(), InferenceError> {
    let (room,message):(Uuid,Uuid)=sqlx::query_as("INSERT INTO public.messenger_messages(
      id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id,
      messenger_user_id,sender_messenger_user_id,room_id,user_id,text,status,metadata,reply_to,
      topic_id,topic_overridden,contact_memory_item_id)
      SELECT gen_random_uuid(),connection_id,service_id,platform,$3,direction,messenger_room_id,messenger_user_id,
      sender_messenger_user_id,room_id,user_id,text,status,
      metadata||jsonb_build_object('reminder_number',$4::integer,'interaction_reminder_prompt',id),
      remote_message_id,topic_id,topic_overridden,contact_memory_item_id
      FROM public.messenger_messages WHERE id=$1 AND metadata->'native_goal_question'=to_jsonb($2::uuid)
          AND direction='outbound' AND status='accepted' AND deleted_at IS NULL
      RETURNING messenger_room_id,id")
      .bind(prompt).bind(interaction).bind(format!("goal-referrer:{interaction}:{number}")).bind(number)
      .fetch_optional(&mut **tx).await.map_err(db)?.ok_or(DENIED)?;
    sqlx::query("UPDATE public.messenger_rooms SET updated_at=clock_timestamp() WHERE id=$1")
        .bind(room)
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    super::notify_message(tx, room, message, true)
        .await
        .map_err(db)?;
    Ok(())
}
