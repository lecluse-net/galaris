//! Published questions actionable by the current role on enabled channels.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::core::{params, user::Actor};

pub(crate) fn enabled_channels(configured: Option<&str>) -> Vec<String> {
    let mut enabled = super::super::catalogue::enabled(configured);
    if !enabled.contains(&"mail") {
        enabled.push("mail");
    }
    enabled.into_iter().map(str::to_owned).collect()
}

pub(crate) async fn summary(
    db: &mut PgConnection,
    actor: &Actor,
) -> Result<(i64, Option<DateTime<Utc>>), sqlx::Error> {
    let raw = params::stored_value_in(&mut *db, super::super::catalogue::CHANNELS).await?;
    let channels = enabled_channels(raw.as_deref());
    let rights = super::interactions::rights(db, actor).await?;
    sqlx::query_as(concat!(
        "SELECT count(DISTINCT question.id), min(question.expires_at) ",
        include_str!("pending.sql")
    ))
    .bind(actor.user.id)
    .bind(channels)
    .bind(rights.decide)
    .bind(rights.edit_mail)
    .fetch_one(db)
    .await
}

/// Each projected room has one chosen membership. A missing key means no
/// question, while a null deadline means at least one never expires.
pub(in crate::app::messenger) async fn deadlines(
    db: &mut PgConnection,
    actor: &Actor,
    rooms: &[Uuid],
    identities: &[Uuid],
    channels: &[String],
) -> Result<HashMap<Uuid, Option<DateTime<Utc>>>, sqlx::Error> {
    if rooms.is_empty() {
        return Ok(HashMap::new());
    }
    let rights = super::interactions::rights(db, actor).await?;
    let rows = sqlx::query_as::<_, (Uuid, Option<DateTime<Utc>>)>(concat!(
        "SELECT membership.room_id, CASE WHEN bool_or(question.expires_at IS NULL)
            THEN NULL ELSE max(question.expires_at) END ",
        include_str!("pending.sql"),
        " AND (membership.room_id, membership.user_id) IN
            (SELECT * FROM unnest($5::uuid[], $6::uuid[]))
          GROUP BY membership.room_id"
    ))
    .bind(actor.user.id)
    .bind(channels)
    .bind(rights.decide)
    .bind(rights.edit_mail)
    .bind(rooms)
    .bind(identities)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().collect())
}
