use crate::core::{authorize, user::Actor, websocket::RoomPolicy};
use crate::modules::Module;
use futures_util::future::BoxFuture;
use sqlx::PgPool;

pub(crate) mod round_requests;
mod actions;
mod findings;
mod manual;
mod media;
mod structure;
mod thumbnail;
#[cfg(target_os = "linux")]
pub(crate) use thumbnail::{
    document_thumbnail as document_thumbnail_id,
    render::{document as render_document_thumbnail, screenshot as capture_thumbnail,
        settings as thumbnail_settings, target as thumbnail_url},
};
mod models;
mod monitoring;
pub(crate) mod live;
mod privileges;
mod receipts;
mod scheduler;
pub(crate) use scheduler::serve;

pub(crate) fn subscribe() -> crate::core::events::Subscription<()> {
    use crate::app::{process, signals};
    process::DEFINITION_SIGNALS.on(process::DEFINITION_CHANGED, |_| {
        // Online workers already receive the transactional PostgreSQL notice.
        if !signals::online() {
            signals::DREAM.wake();
        }
    })
}
mod source_admission;
use galaris_app_dream::classification;
mod topic;

pub(crate) use receipts::routes;
pub(crate) use source_admission::evidence_source_sql;

pub(crate) const ROOM: RoomPolicy = RoomPolicy {
    kind: "DreamRoom",
    subject: "dream",
    privileges: &["DREAM_ACCESS"],
    allow: realtime_scope,
    displayed_only: true,
    joined_only: false,
    joined_actions: &[],
};

fn realtime_scope<'a>(
    pool: &'a PgPool,
    actor: &'a Actor,
    resource: &'a str,
) -> BoxFuture<'a, Result<bool, sqlx::Error>> {
    Box::pin(async move {
        if resource != "monitoring" {
            return Ok(false);
        }
        authorize::check_any(pool, actor, &["AGENT_MANAGE_ALL"]).await
    })
}

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.dream")
};
