use sqlx::PgConnection;

// Both counters inherit the same refusal closure, including archived Work.
pub(super) async fn counts(db: &mut PgConnection) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as(concat!(
        "WITH RECURSIVE ",
        include_str!("blocked.sql"),
        " SELECT (",
        include_str!("work.sql"),
        " AND (r.id IS NULL OR ",
        include_str!("unverified.sql"),
        ")), (WITH RECURSIVE ",
        include_str!("conversation.sql"),
        " OR ",
        include_str!("unverified.sql"),
        ")"
    ))
    .fetch_one(db)
    .await
}

#[cfg(test)]
async fn count(db: &mut PgConnection) -> Result<i64, sqlx::Error> {
    Ok(counts(db).await?.1)
}

#[cfg(test)]
#[path = "../../tests/scheduler/publisher/conversation/mod.rs"]
mod tests;
