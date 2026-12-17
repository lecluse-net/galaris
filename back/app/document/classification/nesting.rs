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
    let mut tx = tree_write(&state, &actor, &headers).await?;
    require_document(&mut tx, &actor, &headers, id).await?;
    if let Some(parent) = input.parent_document_id {
        require_document(&mut tx, &actor, &headers, parent).await?;
        let cycle: bool = sqlx::query_scalar(
            "WITH RECURSIVE ancestors(id) AS (
               SELECT $1::uuid
               UNION ALL SELECT n.parent_document_id FROM public.document_nesting n
               JOIN ancestors a ON a.id=n.document_id WHERE n.user_id=$2
             ) CYCLE id SET cyclic USING path
             SELECT EXISTS (SELECT FROM ancestors WHERE id=$3 OR cyclic)",
        )
        .bind(parent)
        .bind(user)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if cycle {
            return Err(invalid_placement(&headers));
        }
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
