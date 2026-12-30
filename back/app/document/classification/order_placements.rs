//! Set-based placement operations shared by personal ordering routes.

use super::*;
use crate::app::document::live_acl;

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    Document,
    Tag,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Node {
    pub(super) kind: Kind,
    pub(super) id: Uuid,
}

#[derive(Clone, Copy)]
pub(super) enum Branch {
    Folder(Uuid),
    Document(Uuid),
    List,
}

pub(super) async fn validate_ancestry(
    db: &mut PgConnection,
    user: i32,
    parent: Uuid,
    selection: &[Uuid],
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let cycle: bool = sqlx::query_scalar(
        "WITH RECURSIVE ancestors(id) AS (
           SELECT $1::uuid
           UNION ALL SELECT n.parent_document_id FROM public.document_nesting n
           JOIN ancestors a ON a.id=n.document_id WHERE n.user_id=$2
         ) CYCLE id SET cyclic USING path
         SELECT EXISTS (SELECT FROM ancestors WHERE id=ANY($3) OR cyclic)",
    )
    .bind(parent)
    .bind(user)
    .bind(selection)
    .fetch_one(db)
    .await?;
    if cycle {
        return Err(invalid_placement(headers));
    }
    Ok(())
}

pub(super) async fn detach_documents(
    db: &mut PgConnection,
    user: i32,
    selection: &[Uuid],
    to_list: bool,
) -> Result<(Vec<Uuid>, Vec<Uuid>, bool), sqlx::Error> {
    // Data-changing CTEs share one snapshot. The final EXISTS observes
    // the previous root assignment even when the update clears it.
    sqlx::query_as(
        "WITH folders AS (
            DELETE FROM public.document_tag_assignments a USING public.document_tags t
            WHERE a.tag_id=t.id AND t.user_id=$1 AND a.document_id=ANY($2) RETURNING a.tag_id
         ), nesting AS (
            DELETE FROM public.document_nesting
            WHERE user_id=$1 AND document_id=ANY($2) RETURNING parent_document_id
         ), positions AS (
            UPDATE public.document_list_positions SET at_root=false
            WHERE NOT $3 AND user_id=$1 AND document_id=ANY($2) AND at_root
         )
         SELECT ARRAY(SELECT tag_id FROM folders),ARRAY(SELECT parent_document_id FROM nesting),
                EXISTS(SELECT FROM public.document_list_positions
                       WHERE user_id=$1 AND document_id=ANY($2) AND at_root)",
    )
    .bind(user)
    .bind(selection)
    .bind(to_list)
    .fetch_one(db)
    .await
}

pub(super) async fn visible(
    db: &mut PgConnection,
    user: i32,
    global: bool,
    requested: Option<&[Uuid]>,
    excluded: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    // Match the ordinary library placement scope without reading contents.
    // The preflight locks only the selection, destination and anchor.
    let locking = if requested.is_some() {
        "ORDER BY d.id FOR SHARE OF d"
    } else {
        ""
    };
    let acl = live_acl::candidate_subquery();
    let sql = format!(
        "WITH candidate AS MATERIALIZED (
           SELECT d.id,d.title,d.document_format,d.owner_user_id,d.owner_agent_id,d.share_id,
                  d.read_only,s.global_access,s.group_access,false AS orphan_process
           FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
           WHERE d.deleted_at IS NULL AND s.deleted_at IS NULL AND s.resource_kind='document'
             AND d.document_format NOT IN ('dataset','process')
             AND ($1::uuid[] IS NULL OR d.id=ANY($1)) AND NOT (d.id=ANY($7))
           {locking}
         )
         SELECT candidate.id FROM candidate
         JOIN LATERAL ({acl}) acl ON acl.allowed
         LEFT JOIN public.document_list_positions p ON p.user_id=$2 AND p.document_id=candidate.id
         ORDER BY COALESCE(p.position,0),lower(candidate.title),candidate.id"
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(requested)
        .bind(user)
        .bind(None::<i32>)
        .bind(false)
        .bind(global)
        .bind(true)
        .bind(excluded)
        .fetch_all(db)
        .await
}

pub(super) fn stale_anchor() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "The anchor is no longer in this folder",
    )
}

pub(super) enum ListPlacement<'a> {
    OrderOnly,
    Move { ids: &'a [Uuid], at_root: bool },
}

pub(super) async fn store_folders(
    db: &mut PgConnection,
    ordered: &[Uuid],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.document_tags t SET position=entry.rank::integer
         FROM unnest($1::uuid[]) WITH ORDINALITY AS entry(id,rank)
         WHERE t.id=entry.id AND t.position<>entry.rank",
    )
    .bind(ordered)
    .execute(db)
    .await?;
    Ok(())
}

pub(super) async fn store_order(
    db: &mut PgConnection,
    user: i32,
    branch: Branch,
    ordered: &[Uuid],
    start: i64,
    placement: ListPlacement<'_>,
) -> Result<(), sqlx::Error> {
    match branch {
        Branch::Folder(tag) => sqlx::query(
            "INSERT INTO public.document_tag_assignments AS a(id,tag_id,document_id,position)
             SELECT gen_random_uuid(),$1,entry.id,($3::bigint+entry.rank)::integer
             FROM unnest($2::uuid[]) WITH ORDINALITY AS entry(id,rank)
             ON CONFLICT (tag_id,document_id) DO UPDATE SET position=excluded.position
             WHERE a.position<>excluded.position",
        ).bind(tag).bind(ordered).bind(start).execute(db).await?,
        Branch::Document(parent) => sqlx::query(
            "INSERT INTO public.document_nesting AS n(id,user_id,document_id,parent_document_id,position)
             SELECT gen_random_uuid(),$1,entry.id,$2,($4::bigint+entry.rank)::integer
             FROM unnest($3::uuid[]) WITH ORDINALITY AS entry(id,rank)
             ON CONFLICT (user_id,document_id) DO UPDATE SET position=excluded.position
             WHERE n.position<>excluded.position",
        ).bind(user).bind(parent).bind(ordered).bind(start).execute(db).await?,
        Branch::List => {
            let (order_only, at_root, selection) = match placement {
                ListPlacement::OrderOnly => (true, false, &[][..]),
                ListPlacement::Move { ids, at_root } => (false, at_root, ids),
            };
            sqlx::query(
            "INSERT INTO public.document_list_positions AS p(id,user_id,document_id,position,at_root)
             SELECT gen_random_uuid(),$1,entry.id,($3::bigint+entry.rank)::integer,
                    NOT $4 AND $5 AND entry.id=ANY($6)
             FROM unnest($2::uuid[]) WITH ORDINALITY AS entry(id,rank)
             ON CONFLICT (user_id,document_id) DO UPDATE SET position=excluded.position,
               at_root=CASE WHEN NOT $4 AND p.document_id=ANY($6) THEN excluded.at_root ELSE p.at_root END
             WHERE p.position<>excluded.position
                OR (NOT $4 AND p.document_id=ANY($6) AND p.at_root<>excluded.at_root)",
        ).bind(user).bind(ordered).bind(start).bind(order_only).bind(at_root)
            .bind(selection).execute(db).await?
        }
    };
    Ok(())
}
