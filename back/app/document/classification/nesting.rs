use super::*;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/documents/{document_id}/parent", put(move_under))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    parent_document_id: Option<Uuid>,
}

async fn move_under(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    body: Result<Json<Input>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    let Json(input) = body.map_err(|_| invalid_placement(&headers))?;
    let user = actor.user.id;
    let (mut tx, global) = tree_write(&state, &actor, &headers).await?;
    let mut ids = vec![id];
    ids.extend(input.parent_document_id.filter(|parent| *parent != id));
    require_documents(&mut tx, user, global, &ids, &headers).await?;
    if let Some(parent) = input.parent_document_id {
        order_placements::validate_ancestry(&mut tx, user, parent, &[id], &headers).await?;
    }
    let facts = replace_placement(
        &mut tx,
        user,
        id,
        Placement {
            tag_id: None,
            at_root: false,
        },
        input.parent_document_id,
    )
    .await?;
    crate::core::events::commit(tx, facts).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn append(
    db: &mut PgConnection,
    user: i32,
    document: Uuid,
    parent: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH siblings AS MATERIALIZED (
           SELECT n.id, row_number() OVER (ORDER BY n.position,lower(d.title),n.document_id)::integer AS rank
           FROM public.document_nesting n JOIN public.documents d ON d.id=n.document_id
           WHERE n.user_id=$1 AND n.parent_document_id=$2 AND d.deleted_at IS NULL
         ), positions AS (
           UPDATE public.document_nesting n SET position=s.rank FROM siblings s
           WHERE n.id=s.id AND n.position<>s.rank
         )
         INSERT INTO public.document_nesting(id,user_id,document_id,parent_document_id,position)
         SELECT gen_random_uuid(),$1,$3,$2,COALESCE(max(rank),0)+1 FROM siblings",
    ).bind(user).bind(parent).bind(document).execute(db).await?;
    Ok(())
}
