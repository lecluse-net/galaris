use sqlx::PgConnection;

pub(super) async fn count(db: &mut PgConnection) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(concat!(
        "WITH RECURSIVE ",
        include_str!("blocked.sql"),
        ", ",
        include_str!("conversation.sql"),
        " OR ",
        include_str!("unverified.sql")
    ))
    .fetch_one(db)
    .await
}

#[cfg(test)]
mod tests;
