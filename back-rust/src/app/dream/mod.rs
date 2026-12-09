use crate::core::{authorize, user::Actor, websocket::RoomPolicy};
use crate::modules::Module;
use futures_util::future::BoxFuture;
use sqlx::PgPool;

mod models;
mod privileges;
mod source_admission;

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
