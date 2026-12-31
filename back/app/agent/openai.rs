//! OpenAI-compatible Agent and Janus catalogues, dialogue routing and wire format.
//! Admission of actual requests belongs to the scheduler in Work.
use crate::core::authorize::ActorGrants as _;
use super::dialogue::{self, RoutingAgent as Agent, lock_human_dialogue_for_role};
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
mod janus;
mod response;
pub(crate) use response::Completion;
type Tx<'a> = Transaction<'a, Postgres>;
pub(crate) const PRIVILEGE: &[&str] = &["AGENT_API_ACCESS"];

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/agent/openai/models", get(agents))
        .route("/api/janus/openai/models", get(aliases))
}

async fn model_aliases(db: &mut Tx<'_>) -> Result<Vec<String>, ApiError> {
    let raw = crate::core::params::lock_stored_values(db, &["janus.aliases"])
        .await?
        .remove("janus.aliases")
        .flatten()
        .unwrap_or_default();
    Ok(std::iter::once("janus")
        .chain(raw.split(',').map(str::trim).filter(|s| !s.is_empty()))
        .map(str::to_owned)
        .collect())
}

fn models(codes: impl Iterator<Item = String>) -> Json<Value> {
    Json(
        json!({"object":"list","data":codes.map(|code|json!({"id":code,"object":"model","created":0,"owned_by":"galaris"})).collect::<Vec<_>>()}),
    )
}
async fn agents(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let grants = actor.lock_grants(&mut tx, &headers, PRIVILEGE, &["AGENT_MANAGE_ALL"]).await?;
    let codes = dialogue::model_codes(&mut tx, actor.user.id, grants.contains("AGENT_MANAGE_ALL")).await?;
    tx.commit().await?;
    Ok(models(codes.into_iter()))
}
async fn aliases(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, &headers, PRIVILEGE).await?;
    let rows = model_aliases(&mut tx).await?;
    tx.commit().await?;
    Ok(models(rows.into_iter()))
}

/// Return true only for technical system messages to omit from the dialogue.
pub(crate) trait SystemContext {
    fn consume(&mut self, content: &str) -> Result<bool, ApiError>;
}

#[derive(Deserialize)]
pub(crate) struct Request<C> {
    model: String,
    #[serde(default)]
    pub messages: Vec<Message>,
    user_message: Option<Value>,
    conversation_id: Option<String>,
    #[serde(default)]
    stream: bool,
    // Agent selection delegates sampling to the selected profile. Extra
    // client sampling fields do not affect admission or override that profile.
    #[serde(flatten)]
    pub context: C,
}
#[derive(Deserialize)]
pub(crate) struct Message {
    pub role: String,
    #[serde(default)]
    content: Value,
    name: Option<String>,
    tool_call_id: Option<String>,
}

impl Message {
    pub fn text(&self, sep: &str) -> String {
        match &self.content {
            Value::String(s) => s.clone(),
            Value::Array(a) => a
                .iter()
                .filter_map(|s| s["text"].as_str())
                .collect::<Vec<_>>()
                .join(sep),
            _ => String::new(),
        }
    }
    pub fn canonical(&self, index: usize, time: i64) -> Value {
        let sender = match self.role.as_str() {
            "assistant" => "galaris-bot".to_owned(),
            "tool" => self
                .tool_call_id
                .clone()
                .unwrap_or_else(|| format!("tool-{index}")),
            _ => self.name.clone().unwrap_or_else(|| format!("user-{index}")),
        };
        json!({"external_message_id":format!("openai-{index}"),"timestamp":time,"text":self.text("").trim(),
        "sender_external_id":sender,"sender_display_name":self.name.as_ref().unwrap_or(&self.role),
        "sender_is_ai":self.role=="assistant"})
    }
}

pub(crate) enum Selection {
    Control(Response),
    Run(i32, String, Completion),
}

impl<C: SystemContext> Request<C> {
    fn prepare_messages(&mut self) -> Result<(), ApiError> {
        if self.messages.is_empty()
            && let Some(Value::Object(mut message)) = self.user_message.take()
        {
            message.entry("role").or_insert(json!("user"));
            self.messages
                .push(serde_json::from_value(Value::Object(message)).map_err(|_| {
                    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid chat message")
                })?);
        }
        let mut clean = Vec::new();
        for message in self.messages.drain(..) {
            if message.role == "system"
                && let Some(content) = message.content.as_str()
                && self.context.consume(content)?
            {
                continue;
            }
            clean.push(message);
        }
        self.messages = clean;
        if self.messages.is_empty()
            || self.messages.iter().any(|m| {
                !matches!(m.role.as_str(), "user" | "system" | "assistant" | "tool")
                    || !(m.content.is_string()
                        || m.content.is_null()
                        || m.content
                            .as_array()
                            .is_some_and(|parts| parts.iter().all(Value::is_object)))
            })
        {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid chat completion",
            ));
        }
        Ok(())
    }

    pub(crate) async fn select(
        &mut self,
        db: &mut Tx<'_>,
        actor: &Actor,
        janus: bool,
    ) -> Result<Selection, ApiError> {
        self.prepare_messages()?;
        let mut reply = Completion::new(
            self.stream,
            janus,
            self.model.clone(),
            self.conversation_id.take(),
        );
        let rows = dialogue::routing_candidates(
            db, actor.user.id, actor.role_id, (!janus).then_some(self.model.as_str()),
        ).await?;
        let french = actor.user.language.as_deref() == Some("fr");
        let selected = if janus {
            if !model_aliases(db).await?.contains(&self.model) {
                let message = if french {
                    format!("Modèle Janus « {} » introuvable", self.model)
                } else {
                    format!("Janus model '{}' not found", self.model)
                };
                return Ok(Selection::Control(
                    (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({"detail":{"error":{"type":"janus_error","message":message}}})),
                    )
                        .into_response(),
                ));
            }
            match janus::select(
                &rows,
                &mut self.messages,
                actor.user.id,
                &reply.conversation,
                french,
            ) {
                Ok(agent) => agent,
                Err(text) => return Ok(Selection::Control(reply.control(&text))),
            }
        } else if let Some(agent) = rows.iter().find(|row| row.code == self.model) {
            agent
        } else {
            let message = if french {
                format!("Agent de code « {} » introuvable", self.model)
            } else {
                format!("Agent with code '{}' not found", self.model)
            };
            return Ok(Selection::Control(
                (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({"error":{"type":"agent_error","message":message}})),
                )
                    .into_response(),
            ));
        };
        if !lock_human_dialogue_for_role(db, selected.id, actor.user.id, actor.role_id).await? {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Agent access was revoked",
            ));
        }
        reply.model = selected.code.clone();
        Ok(Selection::Run(selected.id, selected.driver.clone(), reply))
    }
}

#[cfg(test)]
#[path = "tests/openai/context.rs"]
mod context_tests;
