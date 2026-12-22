use crate::{app::connection, core::params};
use sqlx::PgConnection;

pub(crate) const WORK: &str = "ai.executor-system-prompt";
pub(crate) const CHAT: &str = "ai.conversation-executor-system-prompt";
pub(crate) const VOICE: &str = "ai.voice-executor-system-prompt";

pub(crate) async fn render(
    db: &mut PgConnection,
    agent: impl Into<Option<i32>>,
    stage: &str,
    names: &[&str],
) -> Result<String, sqlx::Error> {
    let source = params::prompts_in(db, names).await?;
    let services = match agent.into() {
        Some(agent) if source.contains("{{#if service:") => {
            connection::runtime::active_service_codes(db, agent).await?
        }
        _ => Vec::new(),
    };
    let text = params::prompt::render(&source, stage, &services)
        .map_err(|error| sqlx::Error::Protocol(error.to_owned()))?;
    Ok(text.trim().to_owned())
}
