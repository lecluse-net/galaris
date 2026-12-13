//! Published questions actionable by the current role on enabled channels.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::core::{params, user::Actor};

pub(crate) fn enabled_channels(configured: Option<&str>) -> Vec<String> {
    let enabled =
        serde_json::from_str::<Vec<serde_json::Value>>(configured.unwrap_or(r#"["internal"]"#))
            .unwrap_or_default();
    // Keep retired channel names from making an old prompt actionable.
    crate::app::messenger::bridge_protocols()
        .into_iter()
        .filter(|(kind, _)| {
            *kind == "mail" || enabled.iter().any(|entry| entry.as_str() == Some(*kind))
        })
        .map(|(kind, _)| kind.to_owned())
        .collect()
}

struct Scope {
    channels: Vec<String>,
    decide: bool,
    edit_mail: bool,
}

async fn scope(db: &mut PgConnection, actor: &Actor) -> Result<Scope, sqlx::Error> {
    let configured = params::stored_value_in(&mut *db, "MESSENGER_ENABLED_CHANNELS").await?;
    let channels = enabled_channels(configured.as_deref());
    let super::interactions::Rights { decide, edit_mail } =
        super::interactions::rights(db, actor).await?;
    Ok(Scope {
        channels,
        decide,
        edit_mail,
    })
}

pub(crate) async fn summary(
    db: &mut PgConnection,
    actor: &Actor,
) -> Result<(i64, Option<DateTime<Utc>>), sqlx::Error> {
    let scope = scope(db, actor).await?;
    sqlx::query_as(concat!(
        "SELECT count(DISTINCT question.id), min(question.expires_at) ",
        include_str!("pending.sql")
    ))
    .bind(actor.user.id)
    .bind(scope.channels)
    .bind(scope.decide)
    .bind(scope.edit_mail)
    .fetch_one(db)
    .await
}

/// Each projected room has one chosen membership. A missing key means no
/// question, while a null deadline means at least one never expires.
pub(crate) async fn deadlines(
    db: &mut PgConnection,
    actor: &Actor,
    rooms: &[Uuid],
    identities: &[Uuid],
) -> Result<HashMap<Uuid, Option<DateTime<Utc>>>, sqlx::Error> {
    if rooms.is_empty() {
        return Ok(HashMap::new());
    }
    let scope = scope(db, actor).await?;
    let rows = sqlx::query_as::<_, (Uuid, Option<DateTime<Utc>>)>(concat!(
        "SELECT membership.room_id, CASE WHEN bool_or(question.expires_at IS NULL)
            THEN NULL ELSE max(question.expires_at) END ",
        include_str!("pending.sql"),
        " AND (membership.room_id, membership.user_id) IN
            (SELECT * FROM unnest($5::uuid[], $6::uuid[]))
          GROUP BY membership.room_id"
    ))
    .bind(actor.user.id)
    .bind(scope.channels)
    .bind(scope.decide)
    .bind(scope.edit_mail)
    .bind(rooms)
    .bind(identities)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().collect())
}
