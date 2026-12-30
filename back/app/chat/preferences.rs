//! Personal Chat choices stay in PostgreSQL. Readers and membership are
//! resolved in the same transaction as the choice and never shared.

use crate::{
    app::messenger::native_preferences,
    core::{http::ApiError, user::Actor},
};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

pub(super) struct Conversation {
    user: i32,
    document: Option<Uuid>,
    object: Option<String>,
    readers: Vec<i32>,
}

impl Conversation {
    pub(super) async fn resolve(
        db: &mut Tx<'_>,
        actor: &Actor,
        uri: String,
    ) -> Result<Option<Self>, ApiError> {
        // Preserve the Document foreign key and share one preference across
        // both spellings of a project task.
        let document = uri.strip_prefix("document://").unwrap_or(&uri).parse().ok();
        let object =
            document
                .is_none()
                .then(|| match uri.strip_prefix("galaris://project_task/") {
                    Some(id) => format!("galaris://task/{id}"),
                    None => uri,
                });
        let readers = super::context::readers(db, actor, object.as_deref(), document).await?;
        Ok(readers.map(|readers| Self {
            user: actor.user.id,
            document,
            object,
            readers,
        }))
    }

    async fn allowed(&self, db: &mut Tx<'_>, room: Uuid) -> Result<bool, sqlx::Error> {
        Ok(native_preferences::conversation_agent(db, room, self.user)
            .await?
            .is_some_and(|agent| self.readers.contains(&agent)))
    }

    pub(super) async fn selected(&self, db: &mut Tx<'_>) -> Result<Option<Uuid>, sqlx::Error> {
        if self.readers.is_empty() {
            return Ok(None);
        }
        let legacy = self
            .object
            .as_deref()
            .and_then(|uri| uri.strip_prefix("galaris://task/"))
            .map(|id| format!("galaris://project_task/{id}"));
        let stored = sqlx::query_scalar::<_, Option<Uuid>>(
            "SELECT room_id FROM public.chat_document_conversations
             WHERE user_id=$1 AND (document_id=$2 OR object_uri=$3 OR object_uri=$4)
             ORDER BY (object_uri=$3) DESC LIMIT 1",
        )
        .bind(self.user)
        .bind(self.document)
        .bind(self.object.as_deref())
        .bind(legacy)
        .fetch_optional(&mut **db)
        .await?
        .flatten();
        if let Some(room) = stored
            && !self.allowed(db, room).await?
        {
            return Ok(None);
        }
        Ok(stored)
    }

    pub(super) async fn select(
        &self,
        db: &mut Tx<'_>,
        room: Option<Uuid>,
    ) -> Result<bool, sqlx::Error> {
        if let Some(room) = room
            && !self.allowed(db, room).await?
        {
            return Ok(false);
        }
        let column = if self.document.is_some() {
            "document_id"
        } else {
            "object_uri"
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO public.chat_document_conversations (user_id,document_id,object_uri,room_id)
             VALUES ($1,$2,$3,$4) ON CONFLICT ({column},user_id) DO UPDATE SET room_id=excluded.room_id
             WHERE chat_document_conversations.room_id IS DISTINCT FROM excluded.room_id"
        )))
        .bind(self.user)
        .bind(self.document)
        .bind(self.object.as_deref())
        .bind(room)
        .execute(&mut **db)
        .await?;
        Ok(true)
    }
}

pub(super) const EMOJI_LIMIT: i64 = 25;

pub(super) async fn frequent_emoji(
    db: &mut PgConnection,
    user: i32,
    used: Option<&str>,
) -> Result<Vec<String>, sqlx::Error> {
    let Some(emoji) = used else {
        return sqlx::query_scalar(
            "SELECT emoji FROM public.chat_emoji_usages WHERE user_id=$1
             ORDER BY usage_count DESC, last_used_at DESC, emoji LIMIT $2",
        )
        .bind(user)
        .bind(EMOJI_LIMIT)
        .fetch_all(db)
        .await;
    };
    // A data-modifying CTE and its query share a snapshot. Replace the old
    // ranking entry with RETURNING, including after a concurrent increment.
    sqlx::query_scalar(
        "WITH changed AS (
           INSERT INTO public.chat_emoji_usages AS usage (user_id,emoji)
           VALUES ($1,$2) ON CONFLICT (user_id,emoji)
           DO UPDATE SET usage_count=usage.usage_count+1, last_used_at=now()
           RETURNING emoji,usage_count,last_used_at
         )
         SELECT emoji FROM (
           SELECT * FROM changed UNION ALL
           SELECT emoji,usage_count,last_used_at FROM public.chat_emoji_usages
           WHERE user_id=$1 AND emoji<>$2
         ) ranked ORDER BY usage_count DESC,last_used_at DESC,emoji LIMIT $3",
    )
    .bind(user)
    .bind(emoji)
    .bind(EMOJI_LIMIT)
    .fetch_all(db)
    .await
}
