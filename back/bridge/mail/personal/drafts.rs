//! A draft belongs to its human author and exact connection. It is never a
//! provider message or an approved agent submission.
use super::*;
use accounts::Page;
use crate::core::params::crypto::Encryption;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/connections/{id}/mail/drafts", get(list))
        .route(
            "/api/connections/{id}/mail/drafts/{draft}",
            get(detail)
                .patch(cancel)
                .put(save)
                .delete(remove)
                .layer(axum::extract::DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
}

/// Bind every query, including previews and optimistic writes, to the
/// same locked mailbox and the web user who owns the draft.
struct Drafts<'a> {
    tx: Transaction<'static, Postgres>,
    connection: i32,
    user: i32,
    key: &'a Encryption,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    revision: i32,
    content: Value,
}

fn conflict() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "Draft changed or removed")
}

async fn save(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, draft)): Path<(i32, Uuid)>,
    Json(input): Json<Save>,
) -> Result<Json<Value>, ApiError> {
    let c = &input.content;
    if input.revision < 0
        || !c["subject"].is_string()
        || !c["to"].is_string()
        || !c["body"].is_string()
        || !c["attachments"].is_array()
        || c["attachments"]
            .as_array()
            .is_some_and(|files| files.len() > 20)
    {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid draft",
        ));
    }
    let drafts = Drafts::for_writer(&state, &actor, &headers, id).await?;
    let revision = drafts.save(draft, input).await?;
    Ok(Json(json!({"id":draft,"revision":revision})))
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(page): Query<Page>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let drafts = Drafts::for_writer(&state, &actor, &headers, id).await?;
    Ok(Json(drafts.previews(page).await?))
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, draft)): Path<(i32, Uuid)>,
) -> Result<Json<Value>, ApiError> {
    let drafts = Drafts::for_writer(&state, &actor, &headers, id).await?;
    let (revision, content) = drafts.detail(draft).await?;
    Ok(Json(json!({"id":draft,"revision":revision,"content":content})))
}

#[derive(Deserialize)]
struct Version {
    revision: i32,
}

async fn cancel(
    State(state): State<AppState>, actor: Actor, headers: HeaderMap,
    Path((id, draft)): Path<(i32, Uuid)>, Query(q): Query<Version>,
) -> Result<Json<Value>, ApiError> {
    let mut drafts = Drafts::for_writer(&state, &actor, &headers, id).await?;
    let revision: i32 = sqlx::query_scalar(
        "UPDATE public.mail_drafts SET send_at=NULL,scheduled_envelope=NULL,send_state=NULL,
           revision=revision+1,updated_at=now()
         WHERE id=$1 AND connection_id=$2 AND user_id=$3 AND revision=$4 AND send_at IS NOT NULL
         RETURNING revision")
        .bind(draft).bind(id).bind(actor.user.id).bind(q.revision)
        .fetch_optional(&mut *drafts.tx).await?.ok_or_else(conflict)?;
    super::submission::scheduled::changed(&mut drafts.tx).await?;
    drafts.tx.commit().await?;
    Ok(Json(json!({"revision":revision})))
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, draft)): Path<(i32, Uuid)>,
    Query(q): Query<Version>,
) -> Result<StatusCode, ApiError> {
    let drafts = Drafts::for_writer(&state, &actor, &headers, id).await?;
    drafts.remove(draft, q.revision).await?;
    Ok(StatusCode::NO_CONTENT)
}

impl<'a> Drafts<'a> {
    async fn for_writer(
        state: &'a AppState,
        actor: &Actor,
        headers: &HeaderMap,
        connection: i32,
    ) -> Result<Self, ApiError> {
        let (tx, _, _) = Access::writer(state, actor, headers, connection).await?;
        let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
        Ok(Self { tx, connection, user: actor.user.id, key })
    }

    fn open(&self, encrypted: &str) -> Result<Value, ApiError> {
        let raw = self.key.decrypt(encrypted).map_err(|_| ApiError::internal())?;
        serde_json::from_str(&raw).map_err(|_| ApiError::internal())
    }

    async fn save(mut self, draft: Uuid, input: Save) -> Result<i32, ApiError> {
        let c = input.content;
        let preview = |name: &str| {
            c[name].as_str().unwrap_or_default().chars().take(240).collect::<String>()
        };
        let summary = json!({"to":preview("to"),"subject":preview("subject"),"body":preview("body"),
            "has_attachments":c["attachments"].as_array().is_some_and(|v|!v.is_empty())});
        let sql = if input.revision == 0 {
            "INSERT INTO public.mail_drafts(id,connection_id,user_id,preview,payload,revision)
             VALUES($1,$2,$3,$4,$5,$6+1) ON CONFLICT(id) DO NOTHING RETURNING revision"
        } else {
            "UPDATE public.mail_drafts SET preview=$4,payload=$5,send_state=NULL,revision=revision+1,updated_at=now()
             WHERE id=$1 AND connection_id=$2 AND user_id=$3 AND revision=$6 AND send_at IS NULL RETURNING revision"
        };
        let revision = sqlx::query_scalar::<_, i32>(sql)
            .bind(draft)
            .bind(self.connection)
            .bind(self.user)
            .bind(self.key.encrypt(&summary.to_string()))
            .bind(self.key.encrypt(&c.to_string()))
            .bind(input.revision)
            .fetch_optional(&mut *self.tx)
            .await?
            .ok_or_else(conflict)?;
        self.tx.commit().await?;
        Ok(revision)
    }

    async fn previews(mut self, page: Page) -> Result<Vec<Value>, ApiError> {
        let rows = sqlx::query_as::<_, (Uuid, i32, chrono::DateTime<chrono::Utc>, String, Option<chrono::DateTime<chrono::Utc>>, Option<String>)>(
            "SELECT id,revision,updated_at,preview,send_at,send_state FROM public.mail_drafts
             WHERE connection_id=$1 AND user_id=$2 ORDER BY updated_at DESC,id OFFSET $3 LIMIT $4",
        )
        .bind(self.connection)
        .bind(self.user)
        .bind(page.skip)
        .bind(page.size()?)
        .fetch_all(&mut *self.tx)
        .await?;
        let mut items = Vec::with_capacity(rows.len());
        for (id, revision, date, encrypted, send_at, send_state) in rows {
            let preview = self.open(&encrypted)?;
            items.push(json!({"id":id,"revision":revision,"updated_at":date,"preview":preview,"send_at":send_at,"send_state":send_state}));
        }
        self.tx.commit().await?;
        Ok(items)
    }

    async fn detail(mut self, draft: Uuid) -> Result<(i32, Value), ApiError> {
        let (revision, encrypted) = sqlx::query_as::<_, (i32, String)>(
            "SELECT revision,payload FROM public.mail_drafts
             WHERE id=$1 AND connection_id=$2 AND user_id=$3",
        )
        .bind(draft)
        .bind(self.connection)
        .bind(self.user)
        .fetch_optional(&mut *self.tx)
        .await?
        .ok_or_else(unavailable)?;
        let content = self.open(&encrypted)?;
        self.tx.commit().await?;
        Ok((revision, content))
    }

    async fn remove(mut self, draft: Uuid, revision: i32) -> Result<(), ApiError> {
        let changed = sqlx::query(
            "DELETE FROM public.mail_drafts WHERE id=$1 AND connection_id=$2 AND user_id=$3 AND revision=$4 AND send_at IS NULL",
        )
        .bind(draft)
        .bind(self.connection)
        .bind(self.user)
        .bind(revision)
        .execute(&mut *self.tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(conflict());
        }
        self.tx.commit().await?;
        Ok(())
    }
}
