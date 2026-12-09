use sqlx::{PgConnection, types::Json};
use uuid::Uuid;

#[derive(sqlx::FromRow)]
pub(crate) struct TopicResource {
    pub(crate) topic_id: Uuid,
    pub(crate) id: Uuid,
    pub(crate) title: String,
    pub(crate) filename: Option<String>,
    pub(crate) keywords: Json<Vec<String>>,
    pub(crate) data: bool,
}

/// Discover only readable metadata without using the cache as an ACL.
/// `topic_ids = None` means all direct assignments for library navigation.
pub(crate) async fn list_topic_resources(
    db: &mut PgConnection,
    topic_ids: Option<&[Uuid]>,
    user: i32,
    global_agents: bool,
    process_admin: bool,
    include_memory_links: bool,
) -> Result<Vec<TopicResource>, sqlx::Error> {
    if topic_ids.is_some_and(<[Uuid]>::is_empty) {
        return Ok(Vec::new());
    }
    // Reuse the live grants/helpers from the exact Document ACL interpreter.
    // Only the input CTE changes, so preflighted legacy Dataset rows can use
    // those same rules without reviving a retired canonical row.
    let access = super::live_acl::candidate_subquery();
    let sql = include_str!("topic_catalogue.sql").replace("/* live document ACL */", &access);
    sqlx::query_as(&sql)
        .bind(topic_ids)
        .bind(user)
        .bind(None::<i32>)
        .bind(process_admin)
        .bind(global_agents)
        .bind(true)
        .bind(include_memory_links)
        .bind(topic_ids.is_none())
        .fetch_all(db)
        .await
}

/// Called while the owning Topic transaction holds the source and replacement
/// locks. Include historical resources so a restore cannot reintroduce a
/// retired classification. This does not change content or sharing.
pub(crate) async fn reassign_retired_topic(
    db: &mut PgConnection,
    source: Uuid,
    replacement: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    for sql in [
        "UPDATE public.documents SET topic_id=$2 WHERE topic_id=$1",
        "UPDATE public.datasets SET topic_id=$2 WHERE topic_id=$1",
    ] {
        sqlx::query(sql)
            .bind(source)
            .bind(replacement)
            .execute(&mut *db)
            .await?;
    }
    Ok(())
}
