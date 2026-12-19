use crate::modules::Module;

pub(crate) mod acquisition;
mod books;
mod carddav;
mod comparison;
mod coordinates;
pub(crate) use carddav::probe as test_carddav;
mod directory;
pub(crate) mod directory_resources;
mod discovery;
mod edits;
pub(crate) use edits::messenger::{canonical_contact_user_id, observe_messenger};
#[cfg(target_os = "linux")]
mod forget_http;
pub(crate) mod forgetting;
mod keys;
mod mail_key;
pub(crate) mod mcp;
mod merge;
mod models;
mod phone_key;
mod privileges;
pub(crate) mod reachable;
pub(crate) mod reconciliation;
pub(crate) mod reference;
pub(crate) mod resources;
mod router;
#[cfg(target_os = "linux")]
pub(crate) use forget_http::routes as forget_routes;
pub(crate) use router::{routes, unconfigured_forget};

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.contact")
};

/// A display name, another directory or an expired projection cannot authorize mail.
pub(crate) async fn is_known_mail_contact(
    db: &mut sqlx::PgConnection,
    agent: i32,
    address: &str,
) -> Result<bool, sqlx::Error> {
    let Some(address) = mail_key::address_book_input(address) else {
        return Ok(false);
    };
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.memory_contact_identities i
          JOIN public.memory_items m ON m.id=i.contact_item_id AND m.owner_agent_id=i.owner_agent_id
          WHERE i.owner_agent_id=$1 AND m.deleted_at IS NULL AND i.identity_kind='messenger'
            AND i.namespace='mail' AND lower(i.external_id)=$2)",
    )
    .bind(agent)
    .bind(address)
    .fetch_one(db)
    .await
}

/// Only a durable SMTP acceptance is an observation of these recipients.
pub(crate) async fn observe_sent_recipient(
    pool: &sqlx::PgPool,
    agent: i32,
    address: &str,
) -> Result<(), crate::core::http::ApiError> {
    let Some(address) = mail_key::address_book_input(address) else {
        return Ok(());
    };
    let mut tx = pool.begin().await?;
    edits::lock_directory(&mut tx, agent).await?;
    if !is_known_mail_contact(&mut tx, agent, &address).await? {
        edits::apply_observation(
            &mut tx,
            agent,
            None,
            &address,
            Some(address.clone()),
            None,
            coordinates::Coordinates::default(),
        ).await?;
    }
    tx.commit().await?;
    Ok(())
}
