//! Native Chat attachment proofs for the authorized File Share browser.
//! Stable UUIDs and legacy filenames follow the journal's rules.
use super::{native_input, native_room};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) struct Room {
    pub id: Uuid,
    pub connection: i32,
    pub service: i32,
    pub locator: String,
}

#[derive(sqlx::FromRow)]
pub(crate) struct Attachment {
    pub id: Uuid,
    pub name: String,
    pub media_type: String,
    pub size: Option<i64>,
}

pub(crate) async fn room(
    db: &mut Tx<'_>,
    agent: i32,
    locator: &str,
) -> Result<Option<Room>, sqlx::Error> {
    if !native_input::channel_enabled(db).await? {
        return Ok(None);
    }
    let Some(account) = native_room::lock_connection(db, agent).await? else {
        return Ok(None);
    };
    let local = Uuid::parse_str(locator).ok();
    // A UUID always names a local room. Only non-UUID locators match external IDs.
    let Some((id, external)) = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT r.id,r.external_id FROM public.messenger_rooms r
         JOIN public.services s ON s.id=$2
         WHERE r.connection_id=$1 AND r.deleted_at IS NULL
           AND CASE WHEN $3::uuid IS NULL THEN r.external_id=$4 ELSE r.id=$3 END
           AND s.messenger_config->>'service'='internal'
           AND nullif(s.mail_config,'null'::jsonb) IS NULL
           AND (nullif(s.file_share_config,'null'::jsonb) IS NULL OR r.external_id=$4)
           AND (SELECT count(*) FROM public.connections c
                WHERE c.agent_id=$5 AND c.service_id=$2 AND c.active)=1
         FOR SHARE OF r",
    )
    .bind(account.connection_id())
    .bind(account.service_id())
    .bind(local)
    .bind(locator)
    .bind(agent)
    .fetch_optional(&mut **db)
    .await?
    else {
        return Ok(None);
    };
    if matches!(external.as_str(), "" | "." | "..")
        || external.starts_with("messenger:")
        || external.contains(['/', '\\'])
        || external.chars().any(char::is_control)
        || external.trim() != external
    {
        return Ok(None);
    }
    Ok(Some(Room {
        id,
        connection: account.connection_id(),
        service: account.service_id(),
        locator: external,
    }))
}

pub(crate) async fn attachment(
    db: &mut Tx<'_>,
    agent: i32,
    room: &Room,
    uri: &str,
) -> Result<Option<Attachment>, sqlx::Error> {
    // Share the same account, pending-output and legacy filename proof as
    // media admission throughout the published history.
    let sql = format!(
        "WITH requested AS MATERIALIZED (SELECT $2::text AS uri)
         SELECT f.id,stored.name,coalesce(nullif(f.mime_type,''),'application/octet-stream') AS media_type,
                f.size_bytes AS size
         FROM requested source
         CROSS JOIN LATERAL ({}) proof
         JOIN public.messenger_files f ON f.id=proof.file_id AND f.connection_id=$3
         JOIN public.files stored ON stored.id=f.id
         JOIN public.messenger_message_files link ON link.file_id=f.id
         JOIN public.messenger_messages m ON m.id=link.message_id
         WHERE m.messenger_room_id=$4 AND m.connection_id=$3 AND m.deleted_at IS NULL
           AND m.platform='internal' AND (m.service_id=$5 OR m.service_id IS NULL)
           AND m.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
         LIMIT 1 FOR SHARE OF f,stored,link,m",
        super::agent_chat_attachment_sql()
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(agent)
        .bind(uri)
        .bind(room.connection)
        .bind(room.id)
        .bind(room.service)
        .fetch_optional(&mut **db)
        .await
}

/// Filter hidden outputs before paging. Text-only messages do not hide earlier files.
pub(crate) async fn recent(
    db: &mut Tx<'_>,
    agent: i32,
    room: &Room,
    offset: usize,
    limit: Option<usize>,
) -> Result<Vec<Attachment>, sqlx::Error> {
    let requested = limit.and_then(|n| i64::try_from(n.saturating_add(1)).ok());
    sqlx::query_as(include_str!("file_browser/recent.sql"))
        .bind(room.connection)
        .bind(&room.locator)
        .bind(room.id)
        .bind(room.service)
        .bind(i64::try_from(offset).unwrap_or(i64::MAX))
        .bind(requested)
        .bind(agent)
        .fetch_all(&mut **db)
        .await
}

/// The caller checks the archive account in this same transaction for
/// external files. Chat resolves its URI and metadata in one live statement.
#[cfg(target_os = "linux")]
pub(crate) async fn metadata(
    db: &mut Tx<'_>,
    agent: i32,
    connection: i32,
    uri: &str,
) -> Result<Option<Attachment>, sqlx::Error> {
    const COLUMNS: &str = "m.id,coalesce(f.name,m.name) AS name,
        coalesce(nullif(m.mime_type,''),'application/octet-stream') AS media_type,
        m.size_bytes::bigint AS size";
    if uri.starts_with("chat://") {
        let sql = format!(
            "WITH requested AS MATERIALIZED (SELECT $2::text AS uri)
             SELECT {COLUMNS} FROM requested source
             CROSS JOIN LATERAL ({}) proof
             JOIN public.messenger_files m ON m.id=proof.file_id AND m.connection_id=$3 AND m.deleted_at IS NULL
             JOIN public.files f ON f.id=m.id AND f.deleted_at IS NULL",
            super::agent_chat_attachment_sql()
        );
        return sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(agent)
            .bind(uri)
            .bind(connection)
            .fetch_optional(&mut **db)
            .await;
    }
    let Some(id) = uri
        .rsplit('/')
        .next()
        .and_then(|part| Uuid::parse_str(part).ok())
    else {
        return Ok(None);
    };
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM public.messenger_files m
         LEFT JOIN public.files f ON f.id=m.id AND f.deleted_at IS NULL
         WHERE m.id=$1 AND m.connection_id=$2 AND m.deleted_at IS NULL"
    )))
    .bind(id)
    .bind(connection)
    .fetch_optional(&mut **db)
    .await
}
