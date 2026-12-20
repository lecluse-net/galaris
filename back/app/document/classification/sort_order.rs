//! Persist an alphabetical order for the caller's direct folder children.

use caseless::Caseless;
use unicode_normalization::{UnicodeNormalization, char::canonical_combining_class};

use super::{order_placements::store_folders, *};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/documents/order/sort", put(sort))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sort {
    parent_id: Option<Uuid>,
    #[serde(default)]
    descending: bool,
}

async fn sort(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Sort>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    let Json(input) = body.map_err(|_| invalid_placement(&headers))?;
    let (mut tx, _) = tree_write(&state, &actor, &headers).await?;
    let user = actor.user.id;
    if let Some(parent) = input.parent_id {
        folder_parent(&mut tx, user, parent, &headers).await?;
    }
    sort_children(&mut tx, user, input.parent_id, input.descending).await?;
    publish_change(
        &mut tx,
        user,
        input.parent_id.into_iter().collect(),
        Vec::new(),
        true,
        false,
        false,
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn sort_children(
    db: &mut PgConnection,
    user: i32,
    parent: Option<Uuid>,
    descending: bool,
) -> Result<(), ApiError> {
    let folders = sqlx::query_as(
        "SELECT id,name FROM public.document_tags
         WHERE user_id=$1 AND parent_id IS NOT DISTINCT FROM $2 AND deleted_at IS NULL",
    )
    .bind(user)
    .bind(parent)
    .fetch_all(&mut *db)
    .await?;
    let documents = if let Some(parent) = parent {
        // Sorting is a personal placement edit. Keep all existing active
        // siblings, including any document the caller can only read.
        sqlx::query_as(
            "SELECT d.id,d.title FROM public.document_tag_assignments a
             JOIN public.documents d ON d.id=a.document_id
             WHERE a.tag_id=$1 AND d.deleted_at IS NULL",
        )
        .bind(parent)
        .fetch_all(&mut *db)
        .await?
    } else {
        // The root sort lists folders, not the global personal document order.
        Vec::new()
    };
    if i32::try_from(folders.len() + documents.len()).is_err() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Document positions are full",
        ));
    }
    let folders = alphabetical_ids(folders, descending);
    if !folders.is_empty() {
        store_folders(db, &folders).await?;
    }
    if let Some(parent) = parent
        && !documents.is_empty()
    {
        let documents = alphabetical_ids(documents, descending);
        sqlx::query(
            "UPDATE public.document_tag_assignments a SET position=(entry.rank+$3::bigint)::integer
             FROM unnest($2::uuid[]) WITH ORDINALITY AS entry(id,rank)
             WHERE a.tag_id=$1 AND a.document_id=entry.id AND a.position<>entry.rank+$3",
        )
        .bind(parent)
        .bind(documents)
        .bind(folders.len() as i64)
        .execute(db)
        .await?;
    }
    Ok(())
}

fn alphabetical_ids(mut rows: Vec<(Uuid, String)>, descending: bool) -> Vec<Uuid> {
    rows.sort_by_cached_key(|(id, title)| {
        let canonical: String = title
            .chars()
            .default_case_fold()
            .nfkd()
            .filter(|&ch| canonical_combining_class(ch) == 0)
            .collect();
        (canonical, *id)
    });
    if descending {
        rows.reverse();
    }
    rows.into_iter().map(|(id, _)| id).collect()
}
