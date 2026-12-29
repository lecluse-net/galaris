//! A live classification owns one receipt per incoming Chat message. The
//! model can select only an existing topic. Creation is a separate action.
use crate::{
    app::{
        harness::{
            contracts::{
                InferenceError, InferenceOrigin, InferenceRequest, ModelParameters, Output,
            },
            inference::InferenceFacade,
        },
        llm::{
            self,
            model_admission::{
                contact_budget_blocked,
                decision::{DecisionProfileBinding, resolve_topic_in},
            },
            store::{InferenceAuthority, InferenceState, InferenceStore, StoreError},
        },
        messenger,
    },
    core::{authorize::lock_default_role, params::crypto::Encryption},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;
type Tx<'a> = Transaction<'a, Postgres>;
const PURPOSE: &str = "dream.topic_continuity";
const REUSE: &str = "dream.topic_reuse";
const DENIED: InferenceError = InferenceError::Forbidden;
mod scheduler;
pub(crate) use scheduler::tick;

// Only a successful projection from a previously unclassified input can
// explain a difference from the topic sealed at Chat admission. Keep the
// actual topic for all other changes, including explicit user selections.
macro_rules! topic_at_admission {
    ($topic:literal, $message:literal, $round:literal) => {
        concat!(
            "(CASE WHEN ", $topic, " IS NOT NULL AND EXISTS (
               SELECT FROM public.dream_receipts projection
               WHERE projection.mechanism_key='topic.classify_message'
                 AND projection.subject_kind='message' AND projection.subject_id=", $message, "::text
                 AND projection.status='success'
                 AND projection.prepared_payload->>'classification_trigger'='message_admission'
                 AND projection.prepared_payload->>'topic_id'=", $topic, "::text
                 AND projection.prepared_payload->'round_ids' ? (", $round, ")::text)
              THEN NULL ELSE ", $topic, " END)"
        )
    };
}
pub(crate) use topic_at_admission;

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Source {
    receipt: Uuid,
    room: Uuid,
    message: Uuid,
    topic: Option<Uuid>,
    agent: i32,
    requester: i32,
    role: i32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    reuse: bool,
}

fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

impl Source {
    fn id(&self) -> Uuid {
        Uuid::new_v5(&self.receipt, self.purpose().as_bytes())
    }

    fn purpose(&self) -> &'static str {
        if self.reuse { REUSE } else { PURPOSE }
    }
    fn authority(&self) -> InferenceAuthority {
        InferenceAuthority {
            requester_user_id: Some(self.requester),
            source_kind: Some("message".into()),
            source_id: Some(self.message.to_string()),
            origin_claim: Some(json!(self)),
            messenger_origin: true,
            ..Default::default()
        }
    }

    async fn request(
        &self,
        tx: &mut Tx<'_>,
        binding: &DecisionProfileBinding,
    ) -> Result<InferenceRequest, InferenceError> {
        if binding.dream_agent() != Some(self.agent)
            || lock_default_role(tx, self.requester).await.map_err(storage)? != Some(self.role)
            || messenger::native_resources::lock_chat_target(
                tx,
                self.room,
                self.agent,
                self.requester,
                self.role,
            )
            .await?
            .is_none()
        {
            return Err(DENIED);
        }
        let context:Value=sqlx::query_scalar(
            concat!("SELECT jsonb_build_object('topic',t.title,'description',t.description,
                    'previous',previous.text,'current',m.text)
             FROM messenger_messages m JOIN messenger_rooms r ON r.id=m.messenger_room_id
             JOIN connections c ON c.id=r.connection_id AND c.id=m.connection_id AND c.agent_id=$3 AND c.active
             JOIN agents agent ON agent.id=$3 AND agent.user_id=$4 AND agent.deleted_at IS NULL
             JOIN messenger_users sender ON sender.id=m.sender_messenger_user_id AND sender.galaris_user_id=$4
               AND sender.deleted_at IS NULL AND NOT sender.is_ai AND sender.service_id=c.service_id
             LEFT JOIN LATERAL (SELECT h.topic_id,h.text FROM messenger_messages h WHERE h.messenger_room_id=r.id
                   AND h.connection_id=c.id AND h.deleted_at IS NULL AND btrim(h.text)<>''
                   AND (h.created_at,h.id)<(m.created_at,m.id)
                   AND ((h.direction='inbound' AND h.sender_messenger_user_id=sender.id AND h.status='admitted')
                         OR (h.direction='outbound' AND h.status IN ('accepted','sent') AND EXISTS(
                             SELECT FROM messenger_users u WHERE u.id=h.sender_messenger_user_id
                             AND u.agent_id=$3 AND u.deleted_at IS NULL AND u.is_ai)))
                   ORDER BY h.created_at DESC,h.id DESC LIMIT 1 FOR SHARE OF h) previous ON true
             LEFT JOIN LATERAL (SELECT id,title,description FROM topics
                WHERE id=previous.topic_id AND deleted_at IS NULL FOR SHARE) t ON true
             WHERE m.id=$1 AND r.id=$2 AND r.kind='direct' AND r.topic_id IS NULL
              AND previous.topic_id IS NOT DISTINCT FROM $5 AND t.id IS NOT DISTINCT FROM $5
              AND m.requester_user_id=$4 AND m.direction='inbound' AND m.status='admitted' AND m.platform='internal'
              AND m.deleted_at IS NULL AND m.topic_id IS NULL AND NOT m.topic_overridden AND btrim(m.text)<>''
              AND NOT EXISTS(SELECT FROM messenger_interactions i WHERE i.connection_id=c.id
                 AND i.room_id=r.id::text AND i.kind='topic_creation_approval'
                 AND (i.status='PROCESSING' OR (i.status='PENDING' AND i.expires_at>now())))
              AND NOT EXISTS(SELECT FROM params WHERE name='DREAM_ENABLED' AND lower(btrim(value)) IN ('false','0','off'))
             ",include_str!("live/eligible.sql")," FOR SHARE OF m,r,c,sender,agent"))
            .bind(self.message).bind(self.room).bind(self.agent).bind(self.requester).bind(self.topic)
            .fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
        let parameter = if self.reuse {
            "ai.topic-resolution-system-prompt"
        } else {
            "ai.topic-continuity-system-prompt"
        };
        let system_prompt = crate::app::agent::prompts::render(tx, self.agent, "topic", &[parameter]).await.map_err(storage)?;
        let questions=if self.reuse{
            let mut candidates=crate::app::topic::shortlist(tx,context["current"].as_str().ok_or(DENIED)?).await.map_err(storage)?;
            if candidates.is_empty(){return Err(DENIED)}
            candidates.insert("new".to_owned(),"No existing topic covers this durable subject.".to_owned());
            serde_json::from_value(json!({"topic":{
                "instructions":"Topic",
                "criteria":candidates
            }}))
        }else{serde_json::from_value(json!({"continuity":{
            "instructions":"Topic continuity",
            "criteria":{"same":"The marked message continues this subject.","different":"The marked message changes subject."}
        }}))}.map_err(|_|DENIED)?;
        Ok(InferenceRequest{run_id:self.id(),llm_id:binding.primary_llm_id(),origin:InferenceOrigin::Standalone,
            purpose:self.purpose().into(),system_prompt,
            history:vec![],prompt:context.to_string(),parameters:ModelParameters::default(),output:Output::Decision{questions},deadline_seconds:None})
    }
}

fn source(auth: &InferenceAuthority) -> Result<Source, InferenceError> {
    let s: Source =
        serde_json::from_value(auth.origin_claim.clone().ok_or(DENIED)?).map_err(|_| DENIED)?;
    if json!(auth) != json!(s.authority()) {
        return Err(DENIED);
    }
    Ok(s)
}

pub(crate) fn owns(
    id: Uuid,
    request: &InferenceRequest,
    auth: &InferenceAuthority,
    binding: &DecisionProfileBinding,
) -> bool {
    matches!(request.purpose.as_str(), PURPOSE | REUSE)
        && request.run_id == id
        && request.llm_id == binding.primary_llm_id()
        && source(auth).is_ok_and(|s| {
            request.purpose == s.purpose() && s.id() == id && binding.dream_agent() == Some(s.agent)
        })
}

pub(crate) async fn authorize(
    tx: &mut Tx<'_>,
    id: Uuid,
    request: &InferenceRequest,
    auth: &InferenceAuthority,
    binding: &DecisionProfileBinding,
) -> Result<(), InferenceError> {
    let s = source(auth)?;
    if !owns(id, request, auth, binding) {
        return Err(DENIED);
    }
    let mut live = s.request(tx, binding).await?;
    live.deadline_seconds = request.deadline_seconds;
    if json!(live) != json!(request) {
        return Err(DENIED);
    }
    sqlx::query_scalar::<_,Uuid>("SELECT id FROM dream_receipts WHERE id=$1 AND subject_kind='message'
        AND mechanism_key='topic.classify_message' AND subject_id=$2 AND status='running'
        AND lease_owner='rust:live' AND lease_token=$3 FOR SHARE")
        .bind(s.receipt).bind(s.message.to_string()).bind(id).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    Ok(())
}
