//! Materialize the exact current and preceding written journal evidence for
//! an already-classified native text round. This port cannot claim, submit,
//! publish a Memory, or turn an incomplete source into an empty extraction.

use galaris_database::{Error, Postgres, Row, Transaction, query};
use serde_json::{Value, json};

use crate::conversation_capture_claim::{Claim, MECHANISM};
use crate::conversation_capture_obligation::{self as obligation, LiveText, Obligation, Phase};

type Tx<'a> = Transaction<'a, Postgres>;

/// Ephemeral authorized source. It must not be logged or placed in a claim
/// to transfer across a concurrent authorization change. `lock` can be
/// repeated with the same scope before reserving inference and before apply.
pub struct ClassifiedText {
    pub round: String,
    pub agent: i32,
    pub requester: i32,
    pub contact: String,
    pub topic_memory: String,
    pub language: String,
    pub source_at: String,
    pub topic: Value,
    current: Vec<Written>,
    history: Vec<Written>,
}

struct Written {
    id: String,
    name: String,
    human: bool,
    at: String,
    text: String,
    sha256: String,
}

pub struct LeasedSource {
    pub source: ClassifiedText,
    pub prepared_payload: Option<Value>,
}

/// Recover live evidence and the exact durable checkpoint under the existing
/// Dream lease. A superseded lease or the old subject/revision's claim cannot
/// authorize application. `lock` remains available for the source preflight
/// before a claim is taken. Neither function creates or advances a lease.
pub async fn lock_claimed(
    tx: &mut Tx<'_>,
    scope: LiveText<'_>,
    claim: &Claim,
) -> Result<Option<LeasedSource>, Error> {
    if claim.subject_id != scope.round {
        return Ok(None);
    }
    let Some(source) = lock(tx, scope).await? else {
        return Ok(None);
    };
    let row = query("SELECT prepared_payload FROM public.dream_receipts
                     WHERE id=$1::text::uuid AND mechanism_key=$2 AND subject_kind='conversation_round'
                       AND subject_id=$3 AND lease_token=$4::text::uuid AND attempts=$5
                       AND status='running' AND lease_owner IS NOT NULL AND lease_expires_at>clock_timestamp()
                     FOR NO KEY UPDATE")
        .bind(&claim.receipt_id).bind(MECHANISM).bind(&claim.subject_id).bind(&claim.lease_token)
        .bind(claim.attempts).fetch_optional(&mut **tx).await?;
    row.map(|row| {
        Ok(LeasedSource {
            source,
            prepared_payload: row.try_get("prepared_payload")?,
        })
    })
    .transpose()
}

impl ClassifiedText {
    /// Historical written evidence only. The caller supplies the Memory
    /// owner's redactor and configured site timezone. Existing Memory
    /// candidates and model admission remain separate required proofs.
    pub fn evidence(
        &self,
        timezone: &str,
        redact: impl Fn(&str) -> Option<String>,
    ) -> Option<Value> {
        if timezone.trim().is_empty() || timezone.len() > 128 {
            return None;
        }
        let current = self
            .current
            .iter()
            .map(|message| message.render(&redact))
            .collect::<Option<Vec<_>>>()?;
        if current.len() != 2 || !self.current[0].human || self.current[1].human {
            return None;
        }
        let history = self
            .history
            .iter()
            .map(|message| message.render(&redact))
            .collect::<Option<Vec<_>>>()?;
        // Do not synthesize an empty existing_memories catalogue for the
        // caller. This is the source portion, not the complete prompt.
        Some(
            json!({"source_kind":"conversation_round", "source_at":self.source_at, "timezone":timezone,
            "topic":self.topic,"history":history,"current":current,"task_trace":null}),
        )
    }
}

impl Written {
    fn render(&self, redact: &impl Fn(&str) -> Option<String>) -> Option<Value> {
        let raw = self.text.trim_matches(python_whitespace);
        if raw.is_empty() || self.name.is_empty() || self.name.chars().count() > 500 {
            return None;
        }
        let safe = redact(raw).unwrap_or_else(|| "[sensitive content omitted]".into());
        let bounded = safe.chars().take(8000).collect::<String>();
        if bounded.is_empty() {
            return None;
        }
        Some(json!({
            "occurred_at":self.at,"speaker_name":self.name,"speaker_kind":if self.human {"human"} else {"AI"},
            "text":bounded,"evidence":[{"ref":format!("{}:written",self.id),"kind":"written","message_id":self.id,
            "uri":null,"text":bounded,"version":{"text_sha256":self.sha256},"coverage":{"complete":bounded==safe},"locator":null}],
        }))
    }
}

fn python_whitespace(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '\u{001c}'..='\u{001f}')
}

/// Call inside the same transaction that will claim or apply. The authorized
/// Room and Dialogue must already be locked by the orchestrator. Topic
/// approval may create the first eligible source after the round finished.
pub async fn lock(tx: &mut Tx<'_>, scope: LiveText<'_>) -> Result<Option<ClassifiedText>, Error> {
    if !matches!(scope.phase, Phase::Published)
        || obligation::live_text(
            tx,
            LiveText {
                phase: Phase::Published,
                ..scope
            },
        )
        .await?
            != Obligation::Required
    {
        return Ok(None);
    }
    let head = query(HEAD)
        .bind(scope.round)
        .bind(scope.room)
        .bind(scope.anchor)
        .bind(scope.agent)
        .bind(scope.requester)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(head) = head else {
        return Ok(None);
    };
    let reply: String = head.try_get("reply")?;
    let human: String = head.try_get("human")?;
    let assistant: String = head.try_get("assistant")?;
    let rows = query(JOURNAL)
        .bind(scope.room)
        .bind(scope.anchor)
        .bind(&reply)
        .bind(scope.requester)
        .bind(&human)
        .bind(&assistant)
        .bind(head.try_get::<i32, _>("connection")?)
        .bind(head.try_get::<i32, _>("service")?)
        .fetch_all(&mut **tx)
        .await?;
    let mut current = Vec::new();
    let mut history = Vec::new();
    for row in rows {
        if !row.try_get::<bool, _>("qualified")? {
            return Ok(None);
        }
        let name: String = row.try_get("name")?;
        let written = Written {
            id: row.try_get("id")?,
            name: name.trim_matches(python_whitespace).into(),
            human: row.try_get("human")?,
            at: row.try_get("at")?,
            text: row.try_get("text")?,
            sha256: row.try_get("sha256")?,
        };
        match row.try_get::<i32, _>("slice")? {
            0 => history.push(written),
            _ => current.push(written),
        }
    }
    if current.len() != 2 || current[0].id != scope.anchor || current[1].id != reply {
        return Ok(None);
    }
    Ok(Some(ClassifiedText {
        round: scope.round.into(),
        agent: scope.agent,
        requester: scope.requester,
        contact: head.try_get("contact")?,
        topic_memory: head.try_get("topic_memory")?,
        language: head.try_get("language")?,
        source_at: head.try_get("source_at")?,
        topic: head.try_get("topic")?,
        current,
        history,
    }))
}

// Current evidence is the same pair seen at publication, under the exact
// classified Topic and its live Memory projection. An unowned reply, lost
// Contact identity, pending output, or media/task evidence is not discarded
// to make the round look like written input.
const HEAD: &str = "
SELECT r.contact_memory_item_id::text AS contact, t.memory_item_id::text AS topic_memory,
       r.language, to_char(r.created_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS')
         || CASE WHEN date_trunc('second', r.created_at)=r.created_at THEN ''
                 ELSE to_char(r.created_at AT TIME ZONE 'UTC','.US') END || 'Z' AS source_at,
       jsonb_build_object('id',t.id::text,'title',t.title,'description',t.description,'keywords',t.keywords) AS topic,
       c.id AS connection,c.service_id AS service,input.sender_messenger_user_id::text AS human,
       sender.id::text AS assistant,output.id::text AS reply
  FROM public.conversation_rounds r
  JOIN public.messenger_rooms room ON room.id=r.room_id
  JOIN public.connections c ON c.id=room.connection_id AND c.active AND c.agent_id=$4
  JOIN public.topics t ON t.id=r.topic_id AND t.deleted_at IS NULL
  JOIN public.memory_items projection ON projection.id=t.memory_item_id AND projection.topic_id=t.id
       AND projection.source_managed AND projection.managed_source_kind='topic'
       AND projection.managed_source_ref='topic:'||t.id::text AND projection.deleted_at IS NULL
       AND projection.owner_agent_id IS NULL AND projection.owner_user_id IS NULL
  JOIN public.memory_items contact ON contact.id=r.contact_memory_item_id AND contact.owner_agent_id=c.agent_id
       AND contact.managed_source_kind='messenger_contact' AND contact.source_managed AND contact.deleted_at IS NULL
  JOIN public.memory_contact_identities identity ON identity.contact_item_id=contact.id AND identity.owner_agent_id=c.agent_id
       AND identity.identity_kind='galaris_user' AND identity.namespace='galaris' AND identity.galaris_user_id=$5
       AND identity.external_id=$5::integer::text
  JOIN public.messenger_messages input ON input.id=$3::text::uuid AND input.topic_id=t.id AND input.contact_memory_item_id=contact.id
  JOIN public.conversation_round_messages l ON l.round_id=r.id AND l.role='output' AND l.sequence=1 AND l.response_sequence=1
  JOIN public.messenger_messages output ON output.id=l.message_id AND output.topic_id=t.id
       AND output.contact_memory_item_id=contact.id AND output.reply_to=input.remote_message_id
       AND output.messenger_room_id=room.id AND output.connection_id=c.id AND output.service_id=c.service_id
       AND output.direction='outbound' AND output.platform='internal' AND output.status IN ('accepted','sent')
       AND output.deleted_at IS NULL AND NOT output.metadata ? 'conversation_output_pending'
       AND output.metadata->>'conversation_round_id'=r.id::text
       AND r.execution_result->>'result'=output.text AND r.execution_result->'success'='true'::jsonb
  JOIN public.messenger_users sender ON sender.id=output.sender_messenger_user_id AND sender.service_id=c.service_id
       AND sender.is_ai AND sender.agent_id=c.agent_id AND sender.deleted_at IS NULL
  JOIN public.messenger_room_users membership ON membership.room_id=room.id AND membership.user_id=sender.id
 WHERE r.id=$1::text::uuid AND r.room_id=$2::text::uuid AND r.requester_user_id=$5
   AND NOT EXISTS (SELECT FROM public.conversation_round_messages extra WHERE extra.round_id=r.id
                   AND extra.message_id NOT IN (input.id,output.id))
   AND NOT EXISTS (SELECT FROM public.conversation_task_links link WHERE link.round_id=r.id)
   AND NOT EXISTS (SELECT FROM public.conversation_process_links link WHERE link.round_id=r.id)
 FOR SHARE OF t,projection,contact,identity,l,output,sender,membership";

// Select the same five pre-input rows as Python, using (created_at,id), not
// the Contact or room feed cursor used for conversational recall. Only then
// validate that every selected row fits the written direct Chat cohort.
const JOURNAL: &str = "
WITH selected AS MATERIALIZED (
   SELECT m.id,CASE WHEN m.id=$2::text::uuid THEN 1 ELSE 2 END AS slice
   FROM public.messenger_messages m WHERE m.id IN ($2::text::uuid,$3::text::uuid)
   UNION ALL
   (SELECT older.id,0 FROM public.messenger_messages older
    JOIN public.messenger_messages anchor ON anchor.id=$2::text::uuid
    WHERE older.messenger_room_id=$1::text::uuid AND (older.created_at,older.id)<(anchor.created_at,anchor.id)
      AND (length(btrim(older.text))>0 OR older.metadata ? 'conversation_audio_transcripts')
    ORDER BY older.created_at DESC,older.id DESC LIMIT 5)
)
SELECT m.id::text, selected.slice,m.direction='inbound' AS human,
       CASE WHEN m.direction='outbound' THEN coalesce(nullif(m.metadata->>'sender_display_name',''),nullif(m.metadata->>'sender_id',''),'Agent')
            ELSE coalesce(nullif(person.display_name,''),nullif(person.external_id,''),
                  nullif(m.metadata->>'sender_display_name',''),nullif(m.metadata->>'sender_id',''),nullif(m.user_id,''),'Participant') END AS name,
       to_char(m.created_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS')
           || CASE WHEN date_trunc('second',m.created_at)=m.created_at THEN ''
                   ELSE to_char(m.created_at AT TIME ZONE 'UTC','.US') END || 'Z' AS at,
       m.text, encode(sha256(convert_to(m.text,'UTF8')),'hex') AS sha256,
       coalesce(m.deleted_at IS NULL AND m.connection_id=$7 AND m.service_id=$8 AND m.platform='internal'
       AND m.messenger_room_id=$1::text::uuid AND m.messenger_user_id=$5::text::uuid AND person.id IS NOT NULL
       AND octet_length(m.text) BETWEEN 1 AND 65536 AND m.attachments='[]'::jsonb
       AND NOT m.metadata ?| ARRAY['resource_uris','conversation_audio_transcripts','conversation_output_pending']
       AND NOT EXISTS(SELECT FROM public.messenger_message_files f WHERE f.message_id=m.id)
       AND ((m.direction='inbound' AND m.sender_messenger_user_id=$5::text::uuid AND m.requester_user_id=$4 AND m.status='admitted')
         OR (m.direction='outbound' AND m.sender_messenger_user_id=$6::text::uuid AND m.status IN ('accepted','sent'))),false) AS qualified
  FROM selected JOIN public.messenger_messages m ON m.id=selected.id
  LEFT JOIN LATERAL (SELECT p.id,p.display_name,p.external_id FROM public.messenger_users p
                     WHERE p.id=m.messenger_user_id AND p.deleted_at IS NULL FOR SHARE OF p) person ON true
 ORDER BY selected.slice,m.created_at,m.id FOR SHARE OF m";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written_evidence_redacts_before_a_character_bound_without_changing_provenance() {
        let id = "00000000-0000-4000-8000-000000000001";
        let word = "é".repeat(8001);
        let mut written = Written {
            id: id.into(),
            name: "Synthetic Human".into(),
            human: true,
            at: "2026-01-02T03:04:05.001000Z".into(),
            text: format!("\u{001f} {word} "),
            sha256: "digest-of-original".into(),
        };
        let sample = written.render(&|value| Some(value.into())).unwrap();
        assert_eq!(sample["occurred_at"], written.at);
        assert_eq!(sample["speaker_kind"], "human");
        assert_eq!(sample["text"].as_str().unwrap().chars().count(), 8000);
        assert_eq!(sample["evidence"][0]["ref"], format!("{id}:written"));
        assert_eq!(
            sample["evidence"][0]["version"]["text_sha256"],
            "digest-of-original"
        );
        assert_eq!(sample["evidence"][0]["coverage"], json!({"complete":false}));
        written.text = "Synthetic restricted raw text".into();
        let sample = written.render(&|_| None).unwrap();
        assert_eq!(sample["text"], "[sensitive content omitted]");
        assert!(!sample.to_string().contains(&written.text));
    }
}
