use super::*;
use sha2::{Digest, Sha256};

#[derive(sqlx::FromRow)]
pub(super) struct Message {
    pub current_message: bool,
    pub ai: bool,
    pub id: Uuid,
    pub created_at: DateTime<Utc>,
    pub text: String,
    pub context: Value,
    pub files: Value,
}

impl Message {
    pub(super) fn extract(&self) -> Option<Value> {
        let written = clean(&self.text);
        let files = self.files.as_array()?;
        let limit = if files.is_empty() { 8000 } else { 4000 };
        let mut sections = Vec::new();
        let mut evidence = Vec::new();
        let mut remaining = 8000;
        if !written.is_empty() {
            let text = clip(&written, limit);
            remaining -= text.chars().count();
            evidence.push(json!({"ref":format!("{}:written",self.id),"kind":"written",
                "message_id":self.id,"uri":null,"text":text,"locator":null,
                "coverage":{"complete":written.chars().count()<=limit},
                "version":{"text_sha256":hex::encode(Sha256::digest(self.text.as_bytes()))}}));
            sections.push(text);
        }
        let scheme = first(&self.context, &["service"]);
        let room = first(&self.context, &["room"]);
        for file in files.iter().take(20) {
            if room.is_empty()
                || !scheme.starts_with(|c: char| c.is_ascii_lowercase())
                || !scheme
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"+.-".contains(&b))
                || matches!(
                    scheme.as_str(),
                    "console" | "document" | "galaris" | "memory" | "messenger" | "workspace"
                )
            {
                continue;
            }
            let id = file["id"].as_str()?;
            let locator = crate::app::messenger::native_history::encode_locator(&room);
            let uri = format!("{scheme}://{locator}/{id}");
            let raw = self.context["transcripts"][id]
                .as_str()
                .unwrap_or_default()
                .trim();
            let transcript = if file["kind"] == "audio" {
                clean(raw)
            } else {
                String::new()
            };
            let text = clip(&transcript, remaining);
            let acquired = !transcript.is_empty();
            evidence.push(json!({"ref":format!("{}:{id}",self.id),
                "kind":if acquired{"transcription"}else{"attachment"},"message_id":self.id,
                "uri":uri,"text":text,"locator":null,
                "coverage":{"status":if acquired{"acquired"}else{"not_analyzed"},
                   "complete":acquired && transcript.chars().count()<=remaining},
                "version":{"attestation":"unknown","text_sha256":hex::encode(Sha256::digest(raw.as_bytes()))}}));
            if acquired {
                remaining -= text.chars().count();
                sections.push(format!(
                    "[Audio transcript: {}]\n{text}",
                    file["name"].as_str().unwrap_or_default()
                ));
            }
        }
        if sections.is_empty() {
            if evidence.is_empty() {
                return None;
            }
            sections.push("[Attachments available; no acquired text evidence.]".to_owned());
        }
        let mut name = if self.ai {
            first(&self.context, &["sender_display_name", "sender_id"])
        } else {
            first(
                &self.context,
                &[
                    "display",
                    "external",
                    "sender_display_name",
                    "sender_id",
                    "user",
                ],
            )
        };
        if name.is_empty() {
            name = if self.ai { "Agent" } else { "Participant" }.to_owned();
        }
        Some(
            json!({"speaker_kind":if self.ai {"AI"} else {"human"},"speaker_name":name,
            "occurred_at":timestamp(self.created_at),"text":clip(&sections.join("\n\n"),8000),
            "evidence":evidence}),
        )
    }
}

pub(super) async fn context(tx: &mut Tx, id: Uuid, agent: i32) -> Result<Value, ApiError> {
    let rows = sqlx::query_as::<_, Message>(include_str!("messages.sql"))
        .bind(id)
        .fetch_all(&mut **tx)
        .await?;
    let mut history = vec![];
    let mut current = vec![];
    for row in rows {
        if let Some(message) = row.extract() {
            if row.current_message {
                current.push(message);
            } else {
                history.push(message);
            }
        }
    }
    history.drain(..history.len().saturating_sub(5));
    let uris: Vec<_> = current
        .iter()
        .flat_map(|m| m["evidence"].as_array().into_iter().flatten())
        .filter_map(|e| e["uri"].as_str())
        .collect();
    if !uris.is_empty() {
        // An acquired analysis is separate evidence. Never claim an exact
        // capture when its provider version cannot be checked here.
        let analyzed:bool = sqlx::query_scalar(
            "WITH RECURSIVE tree AS (
               SELECT work_id AS id FROM conversation_work_links WHERE round_id=$1
               UNION SELECT w.id FROM work w JOIN tree t ON w.parent_id=t.id OR w.source_work_id=t.id
               WHERE w.deleted_at IS NULL)
             SELECT EXISTS(SELECT FROM llm_document_analyses a JOIN tree t ON t.id=a.work_id
                WHERE a.agent_id=$2 AND a.status='success' AND a.input->>'uri'=ANY($3))")
            .bind(id).bind(agent).bind(&uris).fetch_one(&mut **tx).await?;
        if analyzed {
            return Err(invalid());
        }
    }
    Ok(
        json!({"source_kind":"conversation_round","history":history,"current":current,"work_trace":null}),
    )
}
