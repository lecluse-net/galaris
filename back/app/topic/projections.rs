//! Each projection request borrows the caller's locked database connection.
//! The responder completes before the topic transaction can commit.
use crate::core::events::{Reply, Request};
use sqlx::PgConnection;
use uuid::Uuid;

#[derive(sqlx::FromRow, serde::Serialize)]
pub(crate) struct LinkedMemory {
    id: Uuid,
    title: String,
    pub(crate) excerpt: String,
    owner_agent_id: Option<i32>,
    visibility: String,
    #[serde(skip)]
    pub(crate) total: i64,
}

pub(crate) enum MemoriesError {
    MissingProjection,
    Storage(sqlx::Error),
}
impl From<sqlx::Error> for MemoriesError {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

pub(crate) enum ProjectionError {
    Conflict,
    Storage(sqlx::Error),
}

impl From<sqlx::Error> for ProjectionError {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

pub(crate) struct TopicProjection<'a> {
    pub(crate) author: i32,
    pub(crate) topic: Uuid,
    pub(crate) current: Option<Uuid>,
    pub(crate) title: &'a str,
    pub(crate) html: &'a str,
    pub(crate) search_text: &'a str,
    pub(crate) keywords: &'a [String],
    pub(crate) language: &'a str,
}

type Linked<'a> = (&'a mut PgConnection, Uuid, Option<Uuid>, i32, bool, &'a [Uuid], Option<i64>);
type Sync<'a> = (&'a mut PgConnection, TopicProjection<'a>);
type Move<'a> = (&'a mut PgConnection, (Uuid, Uuid), (Uuid, Uuid), Option<&'a [Uuid]>);
type Purge<'a> = (&'a mut PgConnection, Uuid, Option<Uuid>, bool);

pub(crate) static LINKED: Request<for<'a> fn(Linked<'a>) -> Reply<'a, Result<(Vec<LinkedMemory>, i64), MemoriesError>>> =
    Request::new("topic.linked_memories");
pub(crate) static CHANGED: Request<for<'a> fn(Sync<'a>) -> Reply<'a, Result<Uuid, ProjectionError>>> =
    Request::new("topic.projection_changed");
pub(crate) static MOVED: Request<for<'a> fn(Move<'a>) -> Reply<'a, Result<u64, ProjectionError>>> =
    Request::new("topic.links_moved");
pub(crate) static RETIRED: Request<for<'a> fn(Purge<'a>) -> Reply<'a, Result<(), ProjectionError>>> =
    Request::new("topic.projection_retired");

fn unhandled(error: crate::core::events::Unhandled) -> sqlx::Error {
    sqlx::Error::Protocol(error.to_string())
}

pub(crate) async fn linked_memories(
    db: &mut PgConnection,
    topic: Uuid,
    projection: Option<Uuid>,
    user: i32,
    global: bool,
    visible_documents: &[Uuid],
    limit: Option<i64>,
) -> Result<(Vec<LinkedMemory>, i64), MemoriesError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    LINKED.emit((db, topic, projection, user, global, visible_documents, limit)).await.map_err(unhandled)?
}

pub(crate) async fn sync_topic_projection(
    db: &mut PgConnection,
    projection: TopicProjection<'_>,
) -> Result<Uuid, ProjectionError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    CHANGED.emit((db, projection)).await.map_err(unhandled)?
}

pub(crate) async fn move_topic_links(
    db: &mut PgConnection,
    source: (Uuid, Uuid),
    target: (Uuid, Uuid),
    selected: Option<&[Uuid]>,
) -> Result<u64, ProjectionError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    MOVED.emit((db, source, target, selected)).await.map_err(unhandled)?
}

pub(crate) async fn purge_topic_projection(
    db: &mut PgConnection,
    topic: Uuid,
    current: Option<Uuid>,
    cleanup_available: bool,
) -> Result<(), ProjectionError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    RETIRED.emit((db, topic, current, cleanup_available)).await.map_err(unhandled)?
}
