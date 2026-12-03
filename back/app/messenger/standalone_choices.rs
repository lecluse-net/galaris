//! Canonical prompts and one journaled human answer. No domain work is
//! accepted here: the caller stages its owning receipt in the same transaction.

use galaris_database::{
    Error, PgConnection, PgRow, Postgres, Row, Settings, Transaction, query, query_scalar,
};
use serde::Serialize;
use serde_json::{Value, json};

use super::{
    standalone_room_read::native_chat_globally_enabled,
    standalone_room_write::{Target, lock_target, observe_contact},
};

type Tx<'a> = Transaction<'a, Postgres>;

const KIND: &str = "process_human_activity";
pub const TOPIC_APPROVAL_KIND: &str = "topic_creation_approval";
pub(super) const NATIVE_MARKER: &str = "standalone_process_binary_choice";
// Commit hints travel independently of Conversation round notifications.
const CHAT_CHOICE_CHANNEL: &str = "galaris_chat_choice_commit";

pub async fn eligible_binary_room(
    db: &mut PgConnection,
    agent: i32,
    user: i32,
) -> Result<Option<String>, Error> {
    if !native_chat_globally_enabled(db).await? {
        return Ok(None);
    }
    let room: Option<String> = query_scalar(
        "SELECT r.id::text FROM public.messenger_rooms r
         JOIN public.connections c ON c.id=r.connection_id AND c.active AND c.agent_id=$1
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         JOIN public.services s ON s.id=c.service_id AND s.code='chat'
         JOIN public.users account ON account.id=$2 AND account.is_active
         JOIN public.messenger_room_users member ON member.room_id=r.id AND member.role='owner' AND NOT member.archived
         JOIN public.messenger_users u ON u.id=member.user_id AND u.service_id=s.id AND u.galaris_user_id=$2
              AND u.external_id='user:' || $2::int::text AND NOT u.is_ai AND u.deleted_at IS NULL
         WHERE r.kind='direct' AND r.conversation_type='text' AND r.deleted_at IS NULL
           AND EXISTS (
               SELECT 1 FROM public.assignments assignment
               JOIN public.role_privileges rp ON rp.role_id=assignment.role_id
               JOIN public.privileges p ON p.id=rp.privilege_id
                  AND p.code IN ('CHAT_ACCESS','CHAT_SEND','AGENT_MANAGE_ALL')
               WHERE assignment.user_id=$2 AND assignment.deleted_at IS NULL
               GROUP BY assignment.role_id
               HAVING bool_or(p.code='CHAT_ACCESS') AND bool_or(p.code='CHAT_SEND')
                  AND (bool_or(p.code='AGENT_MANAGE_ALL') OR a.user_id=$2 OR EXISTS (
                       SELECT 1 FROM public.agent_teams am
                       JOIN public.agent_groups g ON g.id=am.team_id AND g.deleted_at IS NULL
                       JOIN public.team_users um ON um.team_id=g.id AND um.user_id=$2
                       WHERE am.agent_id=a.id
                  ))
           )
           AND 2=(SELECT count(*) FROM public.messenger_room_users WHERE room_id=r.id)
           AND EXISTS (
               SELECT 1 FROM public.messenger_room_users m JOIN public.messenger_users peer ON peer.id=m.user_id
               WHERE m.room_id=r.id AND peer.service_id=s.id AND peer.is_ai AND peer.agent_id=a.id
                 AND peer.deleted_at IS NULL
           )
         ORDER BY COALESCE(r.updated_at,r.created_at) DESC,r.id DESC LIMIT 1",
    )
    .bind(agent).bind(user).fetch_optional(&mut *db).await?;
    let Some(room) = room else { return Ok(None) };
    Ok(super::standalone_room_read::native_owner(db, user, &room)
        .await?
        .filter(|target| target.available)
        .map(|_| room))
}

pub async fn has_eligible_binary_room(
    db: &mut PgConnection,
    agent: i32,
    user: i32,
) -> Result<bool, Error> {
    Ok(eligible_binary_room(db, agent, user).await?.is_some())
}

/// Acquire the room before Process acquires its attempt. The stronger room
/// lock also fences creation of another membership during dispatch.
pub async fn lock_private_target(
    tx: &mut Tx<'_>,
    user: i32,
    room: &str,
) -> Result<Option<Target>, Error> {
    let Some(target) = lock_target(tx, user, room).await? else {
        return Ok(None);
    };
    query("SELECT id FROM public.messenger_rooms WHERE id=$1::text::uuid FOR UPDATE")
        .bind(room)
        .execute(&mut **tx)
        .await?;
    let private: bool = query_scalar(
        "SELECT count(*)=2 AND count(*) FILTER (WHERE user_id=$2::text::uuid AND NOT archived)=1
         FROM public.messenger_room_users WHERE room_id=$1::text::uuid",
    )
    .bind(room)
    .bind(&target.human_id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(private.then_some(target))
}

/// Resolve server-side delivery authority without an interactive selected
/// role. Both Chat grants must come from the same live assignment.
pub async fn lock_delivery_target(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    room: &str,
) -> Result<Option<Target>, Error> {
    let Some(target) = lock_private_target(tx, user, room).await? else {
        return Ok(None);
    };
    if target.agent != agent || !target.active || !native_chat_globally_enabled(tx).await? {
        return Ok(None);
    }
    let direct =
        galaris_agent::dialogue::lock_human_dialogue_for_choice(tx, agent, user, false).await?;
    let granted: Option<i32> = query_scalar(
        "SELECT assignment.role_id FROM public.assignments assignment
         JOIN public.users account ON account.id=assignment.user_id AND account.is_active
         JOIN public.role_privileges read ON read.role_id=assignment.role_id
         JOIN public.privileges p_read ON p_read.id=read.privilege_id AND p_read.code='CHAT_ACCESS'
         JOIN public.role_privileges send ON send.role_id=assignment.role_id
         JOIN public.privileges p_send ON p_send.id=send.privilege_id AND p_send.code='CHAT_SEND'
         WHERE assignment.user_id=$1 AND assignment.deleted_at IS NULL AND ($2 OR EXISTS(
             SELECT 1 FROM public.role_privileges rp JOIN public.privileges p ON p.id=rp.privilege_id
             WHERE rp.role_id=assignment.role_id AND p.code='AGENT_MANAGE_ALL'
         ))
         ORDER BY assignment.id LIMIT 1 FOR SHARE OF account,assignment,read,send,p_read,p_send",
    )
    .bind(user)
    .bind(direct)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(role) = granted else { return Ok(None) };
    if direct {
        return Ok(Some(target));
    }
    let global: Option<bool> = query_scalar(
        "SELECT true FROM public.role_privileges rp
         JOIN public.privileges p ON p.id=rp.privilege_id AND p.code='AGENT_MANAGE_ALL'
         WHERE rp.role_id=$1 FOR SHARE OF rp,p",
    )
    .bind(role)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(global.map(|_| target))
}

#[derive(Clone, Serialize)]
pub struct OptionLabel {
    pub id: String,
    pub label: String,
}

#[derive(Serialize)]
pub struct Snapshot {
    pub id: String,
    pub reference: String,
    pub title: String,
    pub body: String,
    pub body_html: Option<String>,
    pub process_diagram: Option<Value>,
    pub options: Vec<OptionLabel>,
    pub free_text: bool,
    pub status: String,
    pub expires_at: Option<String>,
    pub selected_option_id: Option<String>,
    pub can_answer: bool,
    pub is_authorization: bool,
}

pub struct Stored {
    pub snapshot: Snapshot,
    pub kind: String,
    pub metadata: Value,
    pub processing_expired: bool,
    prompt_external: String,
}

impl Stored {
    pub fn native_binary(&self) -> bool {
        self.kind == KIND
            && self.metadata[NATIVE_MARKER].as_bool() == Some(true)
            && self.metadata["decision"].as_bool() == Some(true)
            && self.metadata["question_id"].is_null()
    }

    pub fn public(mut self, can_answer: bool, may_view_body: bool) -> Snapshot {
        self.snapshot.can_answer = can_answer && self.snapshot.status == "PENDING";
        if !may_view_body {
            self.snapshot.body_html = None;
            self.snapshot.process_diagram = None;
        }
        self.snapshot
    }
}

pub(crate) fn authorization_process_diagram<'a>(kind: &str, metadata: &'a Value) -> Option<&'a Value> {
    if kind != "tool_action_authorization" {
        return None;
    }
    metadata.get("_authorization_process_diagram").filter(|value| value.is_object())
}

fn stored(row: PgRow) -> Result<Stored, Error> {
    let kind: String = row.try_get("kind")?;
    let metadata: Value = row.try_get("metadata")?;
    let options: Value = row.try_get("options")?;
    let resolution: Option<Value> = row.try_get("resolution")?;
    let expiry: Option<String> = row.try_get("expires")?;
    let snapshot = Snapshot {
        id: row.try_get("id")?,
        reference: row.try_get("reference")?,
        title: row.try_get("title")?,
        body: row.try_get("body")?,
        body_html: metadata["_body_html"].as_str().map(str::to_owned),
        process_diagram: authorization_process_diagram(&kind, &metadata).cloned(),
        options: options
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|option| {
                Some(OptionLabel {
                    id: option["id"].as_str()?.to_owned(),
                    label: option["label"].as_str()?.to_owned(),
                })
            })
            .collect(),
        free_text: row.try_get("free_text")?,
        status: row.try_get("status")?,
        expires_at: expiry.map(|value| value.replace(".000000Z", "Z")),
        selected_option_id: resolution
            .as_ref()
            .and_then(|value| value["option_id"].as_str())
            .map(str::to_owned),
        can_answer: false,
        is_authorization: matches!(
            kind.as_str(),
            "remembered_permission" | "tool_action_authorization" | "mail_approval"
        ),
    };
    Ok(Stored {
        snapshot,
        kind,
        metadata,
        processing_expired: row.try_get("processing_expired")?,
        prompt_external: row.try_get("prompt_external")?,
    })
}

/// The prompt must be visible and genuinely belong to the owning room and
/// agent. A supplied Choice ID is never itself an access proof.
pub async fn load(
    db: &mut PgConnection,
    user: i32,
    room: &str,
    choice: &str,
    lock: bool,
) -> Result<Option<Stored>, Error> {
    let sql = format!(
        r#"SELECT i.id::text,i.reference,i.kind,i.title,i.body,i.options,i.metadata,i.free_text,i.resolution,
                  (i.status='PROCESSING' AND (i.processing_expires_at IS NULL
                   OR i.processing_expires_at<=clock_timestamp())) AS processing_expired,
                  p.remote_message_id AS prompt_external,
                  CASE WHEN i.status='PENDING' AND i.expires_at<=clock_timestamp() THEN 'EXPIRED' ELSE i.status END AS status,
                  to_char(i.expires_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS expires
           FROM public.messenger_rooms r
           JOIN public.connections c ON c.id=r.connection_id
           JOIN public.services s ON s.id=c.service_id AND s.code='chat'
           JOIN public.messenger_room_users member ON member.room_id=r.id AND member.role='owner'
           JOIN public.messenger_users u ON u.id=member.user_id AND u.service_id=s.id AND u.external_id='user:' || $1::int::text
                AND NOT u.is_ai AND u.deleted_at IS NULL
           JOIN public.messenger_interactions i ON i.room_id=r.id::text AND i.connection_id=c.id AND i.service_id=s.id
                AND i.agent_id=c.agent_id AND (i.user_id IS NULL OR i.user_id=u.external_id)
           JOIN public.messenger_messages p ON p.id::text=i.prompt_message_id AND p.messenger_room_id=r.id
                AND p.connection_id=c.id AND p.service_id=s.id AND p.platform='internal' AND p.direction='outbound'
                AND p.deleted_at IS NULL AND p.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
           JOIN public.messenger_users sender ON sender.id=p.sender_messenger_user_id AND sender.service_id=s.id
                AND sender.is_ai AND sender.agent_id=c.agent_id AND sender.deleted_at IS NULL
           WHERE r.id=$2::text::uuid AND r.kind='direct' AND r.conversation_type='text' AND r.deleted_at IS NULL
                AND i.id=$3::text::uuid {}"#,
        if lock {
            "FOR UPDATE OF i FOR SHARE OF p,sender"
        } else {
            ""
        },
    );
    query(&sql)
        .bind(user)
        .bind(room)
        .bind(choice)
        .try_map(stored)
        .fetch_optional(db)
        .await
}

pub struct BinaryPrompt<'a> {
    pub run: &'a str,
    pub attempt: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    pub language: &'a str,
    pub yes: &'a str,
    pub no: &'a str,
    pub input: &'a Value,
}

/// Called once under the owning Process attempt lock. Both journal rows are
/// tentative until the owner records delivery of this exact room.
pub async fn stage_binary_prompt(
    tx: &mut Tx<'_>,
    target: &Target,
    prompt: BinaryPrompt<'_>,
    render: impl FnOnce(&str) -> String,
) -> Result<String, Error> {
    let key = format!("process-human:{}", prompt.attempt);
    let exists: bool = query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.messenger_interactions
        WHERE kind=$1 AND metadata->>'idempotency_key'=$2)",
    )
    .bind(KIND)
    .bind(&key)
    .fetch_one(&mut **tx)
    .await?;
    if exists {
        return Err(Error::Protocol(
            "Process binary Choice already has a Messenger delivery".into(),
        ));
    }
    let reference: String =
        query_scalar("SELECT upper(substring(replace(gen_random_uuid()::text,'-','') for 8))")
            .fetch_one(&mut **tx)
            .await?;
    let rendered = render(&reference);
    let sender = json!({
        "sender_id":target.recipient_external,"sender_display_name":target.recipient_name,
        "sender_agent_id":target.agent,"sender_is_ai":true,"recipient_id":target.human_external,
    });
    let message: String = query_scalar(
        "INSERT INTO public.messenger_messages
         (id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id,messenger_user_id,
          sender_messenger_user_id,room_id,user_id,text,status,metadata)
         VALUES(gen_random_uuid(),$1,$2,'internal',$3,'outbound',$4::text::uuid,$5::text::uuid,
                $6::text::uuid,$7,$8,$9,'accepted',$10) RETURNING id::text",
    ).bind(target.connection).bind(target.service).bind(format!("{key}:prompt"))
        .bind(&target.room).bind(&target.human_id).bind(&target.recipient_id)
        .bind(&target.room_locator).bind(&target.human_external).bind(rendered).bind(sender)
        .fetch_one(&mut **tx).await?;
    let metadata = json!({
        (NATIVE_MARKER):true,"decision":true,"assigned_user_id":target.requester,
        "attempt_id":prompt.attempt,"run_id":prompt.run,"question_id":null,"input":prompt.input,
        "language":prompt.language,"interpretation_required":false,"idempotency_key":key,
    });
    let options = json!([{"id":"true","label":prompt.yes,"aliases":[]},{"id":"false","label":prompt.no,"aliases":[]}]);
    let id: String = query_scalar(
        "INSERT INTO public.messenger_interactions
         (id,reference,kind,agent_id,connection_id,service_id,room_id,user_id,title,body,options,metadata,prompt_message_id,expires_at)
         VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,
                clock_timestamp()+interval '3650 days') RETURNING id::text",
    ).bind(&reference).bind(KIND).bind(target.agent).bind(target.connection).bind(target.service).bind(&target.room)
        .bind(&target.human_external).bind(prompt.title).bind(prompt.body).bind(options).bind(metadata).bind(&message)
        .fetch_one(&mut **tx).await?;
    query("UPDATE public.messenger_rooms SET updated_at=clock_timestamp() WHERE id=$1::text::uuid")
        .bind(&target.room)
        .execute(&mut **tx)
        .await?;
    notify(tx, "prompt", &target.room, &id, &message).await?;
    Ok(id)
}

pub async fn answer_receipt(
    tx: &mut Tx<'_>,
    target: &Target,
    choice: &Stored,
    option: &str,
) -> Result<bool, Error> {
    Ok(answer_message(tx, target, choice, option).await?.is_some())
}

async fn answer_message(
    tx: &mut Tx<'_>,
    target: &Target,
    choice: &Stored,
    option: &str,
) -> Result<Option<String>, Error> {
    query_scalar(
        "SELECT id::text FROM public.messenger_messages
         WHERE connection_id=$1 AND service_id=$2 AND messenger_room_id=$3::text::uuid
           AND remote_message_id=$4 AND direction='inbound' AND platform='internal' AND status='admitted'
           AND sender_messenger_user_id=$5::text::uuid AND requester_user_id=$6
           AND metadata->>'interaction_reference'=$7 AND metadata->>'selected_option_id'=$8
           AND reply_to=$9 AND deleted_at IS NULL",
    ).bind(target.connection).bind(target.service).bind(&target.room).bind(format!("interaction:{}:answer",choice.snapshot.id))
        .bind(&target.human_id).bind(target.requester).bind(&choice.snapshot.reference).bind(option).bind(&choice.prompt_external)
        .fetch_optional(&mut **tx).await
}

/// Rendered text is a presentation of the exact selected persisted label;
/// neither the language nor the selected label comes from the user's POST.
pub async fn finish_answer(
    tx: &mut Tx<'_>,
    settings: &Settings,
    target: &Target,
    choice: &Stored,
    option: &OptionLabel,
    rendered: &str,
) -> Result<(), Error> {
    let contact = observe_contact(tx, target, settings).await?;
    let metadata = json!({
        "sender_id":target.human_external,"sender_display_name":target.human_name,"sender_is_ai":false,
        "interaction_reference":choice.snapshot.reference,"selected_option_id":option.id,
    });
    let answer: String = query_scalar("INSERT INTO public.messenger_messages
         (id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id,messenger_user_id,
          sender_messenger_user_id,requester_user_id,contact_memory_item_id,room_id,user_id,text,reply_to,status,metadata)
         VALUES(gen_random_uuid(),$1,$2,'internal',$3,'inbound',$4::text::uuid,$5::text::uuid,
                $5::text::uuid,$6,$7::text::uuid,$8,$9,$10,$11,'admitted',$12) RETURNING id::text")
        .bind(target.connection).bind(target.service).bind(format!("interaction:{}:answer",choice.snapshot.id))
        .bind(&target.room).bind(&target.human_id).bind(target.requester).bind(contact)
        .bind(&target.room_locator).bind(&target.human_external).bind(rendered).bind(&choice.prompt_external)
        .bind(metadata).fetch_one(&mut **tx).await?;
    let mut metadata = choice.metadata.clone();
    if let Some(fields) = metadata.as_object_mut() {
        for key in ["_body_html", "_reminder_due", "_reminder_delays"] {
            fields.remove(key);
        }
    }
    let resolution = json!({
        "interaction_id":choice.snapshot.id,"kind":choice.kind,"option_id":option.id,
        "metadata":metadata,"text":option.label.trim(),
    });
    let updated = query("UPDATE public.messenger_interactions SET status='RESOLVED',resolution=$2,
                          resolved_at=clock_timestamp(),processing_token=NULL,processing_expires_at=NULL
                         WHERE id=$1::text::uuid AND status='PENDING'")
        .bind(&choice.snapshot.id).bind(resolution).execute(&mut **tx).await?.rows_affected();
    if updated != 1 {
        return Err(Error::Protocol(
            "Chat Choice lost its resolution fence".into(),
        ));
    }
    query("UPDATE public.messenger_rooms SET updated_at=clock_timestamp(),updated_by=$2 WHERE id=$1::text::uuid")
        .bind(&target.room).bind(target.requester).execute(&mut **tx).await?;
    notify(tx, "answer", &target.room, &choice.snapshot.id, &answer).await
}

/// Complete the Topic owner action for a response previously captured by
/// Python. A live handler keeps its lease. The old journal stays the receipt
/// and no new observation, answer message or inference occurs here.
pub async fn reconcile_topic_answer(
    tx: &mut Tx<'_>,
    target: &Target,
    choice: &Stored,
    option: &str,
) -> Result<(), Error> {
    if choice.kind != TOPIC_APPROVAL_KIND
        || choice.snapshot.status != "PROCESSING"
        || !choice.processing_expired
        || !matches!(option, "create" | "reject")
        || choice.snapshot.selected_option_id.as_deref() != Some(option)
    {
        return Err(Error::Protocol("invalid captured Topic answer".into()));
    }
    let Some(answer) = answer_message(tx, target, choice, option).await? else {
        return Err(Error::Protocol(
            "captured Topic answer has no receipt".into(),
        ));
    };
    let updated = query(
        "UPDATE public.messenger_interactions SET status='RESOLVED',resolved_at=clock_timestamp(),
               processing_token=NULL,processing_expires_at=NULL
         WHERE id=$1::text::uuid AND kind=$2 AND status='PROCESSING'
           AND resolution->>'interaction_id'=$1 AND resolution->>'kind'=$2
           AND resolution->>'option_id'=$3
           AND (processing_expires_at IS NULL OR processing_expires_at<=clock_timestamp())",
    )
    .bind(&choice.snapshot.id)
    .bind(TOPIC_APPROVAL_KIND)
    .bind(option)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if updated != 1 {
        return Err(Error::Protocol(
            "captured Topic answer lost its resolution fence".into(),
        ));
    }
    notify(tx, "answer", &target.room, &choice.snapshot.id, &answer).await?;
    Ok(())
}

pub(super) async fn notify(
    tx: &mut Tx<'_>,
    stage: &str,
    room: &str,
    choice: &str,
    message: &str,
) -> Result<(), Error> {
    query("SELECT pg_catalog.pg_notify($1,$2)")
        .bind(CHAT_CHOICE_CHANNEL)
        .bind(format!("{stage}:{room}:{choice}:{message}"))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Recheck the committed journal/Choice binding after NOTIFY. Authorization
/// of the browser is separate and runs in this same read-only snapshot.
pub async fn visible_choice_wakeup(
    db: &mut PgConnection,
    room: &str,
    choice: &str,
    message: &str,
    is_answer: bool,
) -> Result<Option<String>, Error> {
    query_scalar(
        "SELECT p.id::text FROM public.messenger_interactions i
         JOIN public.messenger_messages p ON p.id::text=i.prompt_message_id
           AND p.messenger_room_id=$1::text::uuid AND p.connection_id=i.connection_id AND p.service_id=i.service_id
           AND p.platform='internal' AND p.direction='outbound' AND p.status IN ('accepted','sent')
           AND p.deleted_at IS NULL AND p.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
         JOIN public.messenger_users sender ON sender.id=p.sender_messenger_user_id AND sender.service_id=i.service_id
           AND sender.agent_id=i.agent_id AND sender.is_ai AND sender.deleted_at IS NULL
         WHERE i.room_id=$1 AND i.id=$2::text::uuid
           AND ((i.kind=$5 AND i.metadata->($6::text)='true'::jsonb)
            OR (i.kind=$7 AND i.metadata->>'subject_kind'='message' AND EXISTS (
              SELECT FROM public.messenger_messages m
              JOIN public.messenger_users human ON human.id=m.sender_messenger_user_id
                 AND human.service_id=m.service_id AND human.external_id=i.user_id
                 AND human.galaris_user_id=m.requester_user_id AND NOT human.is_ai AND human.deleted_at IS NULL
              WHERE m.id::text=i.metadata->>'subject_id' AND m.messenger_room_id=p.messenger_room_id
                AND m.connection_id=i.connection_id AND m.service_id=i.service_id
                AND m.direction='inbound' AND m.platform='internal' AND m.status='admitted'
                AND m.remote_message_id=p.reply_to AND m.deleted_at IS NULL
            )))
           AND CASE WHEN $4 THEN i.status='RESOLVED' AND EXISTS (
              SELECT 1 FROM public.messenger_messages a
              JOIN public.messenger_users actor ON actor.id=a.sender_messenger_user_id AND actor.service_id=i.service_id
                 AND actor.external_id=i.user_id AND actor.galaris_user_id=a.requester_user_id AND NOT actor.is_ai
              WHERE a.id=$3::text::uuid AND a.messenger_room_id=p.messenger_room_id
                 AND a.connection_id=i.connection_id AND a.service_id=i.service_id
                 AND a.platform='internal' AND a.direction='inbound' AND a.status='admitted'
                 AND a.remote_message_id='interaction:' || i.id::text || ':answer'
                 AND a.deleted_at IS NULL AND a.metadata->>'interaction_reference'=i.reference
                 AND a.metadata->>'selected_option_id'=i.resolution->>'option_id'
                 AND a.reply_to=p.remote_message_id
                 AND ((i.kind=$5 AND a.requester_user_id::text=i.metadata->>'assigned_user_id')
                   OR (i.kind=$7 AND i.resolution->>'option_id' IN ('create','reject')))
           ) ELSE p.id=$3::text::uuid END",
    )
    .bind(room).bind(choice).bind(message).bind(is_answer).bind(KIND).bind(NATIVE_MARKER).bind(TOPIC_APPROVAL_KIND)
    .fetch_optional(db).await
}
