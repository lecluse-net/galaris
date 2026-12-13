use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PlacementKind {
    Tag,
    Dataset,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlacementMove {
    kind: PlacementKind,
    identity: Uuid,
    parent_id: Option<Uuid>,
    anchor_kind: Option<PlacementKind>,
    anchor_id: Option<Uuid>,
    #[serde(default = "yes")]
    after: bool,
    #[serde(default)]
    at_root: bool,
}

fn yes() -> bool {
    true
}

#[derive(sqlx::FromRow)]
struct Placement {
    id: Uuid,
    identity: Uuid,
    folder: bool,
    position: i32,
}

impl Placement {
    fn kind(&self) -> PlacementKind {
        if self.folder {
            PlacementKind::Tag
        } else {
            PlacementKind::Dataset
        }
    }
}

async fn populate_root(db: &mut PgConnection, user: i32, global: bool) -> Result<(), sqlx::Error> {
    sqlx::query(&readable_query(
        "INSERT INTO public.dataset_appearances (id,dataset_id,user_id,position,at_root)
         SELECT gen_random_uuid(), readable.id, $2, 0, false FROM readable
         WHERE NOT EXISTS(
             SELECT FROM public.dataset_tag_assignments a
             JOIN public.dataset_tags t ON t.id=a.tag_id AND t.deleted_at IS NULL
             WHERE t.user_id=$2 AND a.dataset_id=readable.id
         )
         ON CONFLICT (user_id,dataset_id) DO NOTHING",
    ))
    .bind(None::<Uuid>)
    .bind(user)
    .bind(None::<i32>)
    .bind(false)
    .bind(global)
    .bind(true)
    .execute(db)
    .await?;
    Ok(())
}

async fn apply_positions(
    db: &mut PgConnection,
    user: i32,
    parent: Option<Uuid>,
    placements: &[Placement],
) -> Result<(), ApiError> {
    let mut ids = Vec::with_capacity(placements.len());
    let mut folders = Vec::with_capacity(placements.len());
    let mut positions = Vec::with_capacity(placements.len());
    for (index, item) in placements.iter().enumerate() {
        ids.push(item.id);
        folders.push(item.folder);
        positions.push(
            i32::try_from(index + 1)
                .map_err(|_| invalid("Dataset folder position is out of range"))?,
        );
    }
    sqlx::query(
        "WITH ordering AS (
            SELECT * FROM unnest($3::uuid[],$4::boolean[],$5::integer[]) r(id,folder,position)
        ), tags AS (
            UPDATE public.dataset_tags t SET position=w.position,updated_at=clock_timestamp(),updated_by=$1
            FROM ordering w WHERE w.folder AND t.id=w.id AND t.user_id=$1
              AND t.parent_id IS NOT DISTINCT FROM $2 AND t.deleted_at IS NULL AND t.position<>w.position
        ), assignments AS (
            UPDATE public.dataset_tag_assignments a SET position=w.position
            FROM ordering w WHERE NOT w.folder AND a.id=w.id AND a.tag_id=$2 AND a.position<>w.position
        )
        UPDATE public.dataset_appearances a SET position=w.position
        FROM ordering w WHERE $2::uuid IS NULL AND NOT w.folder AND a.id=w.id AND a.user_id=$1
          AND a.position<>w.position",
    ).bind(user).bind(parent).bind(ids).bind(folders).bind(positions).execute(db).await?;
    Ok(())
}

pub(crate) async fn move_placement(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    input: PlacementMove,
) -> Result<(), ApiError> {
    if input.at_root && (input.kind != PlacementKind::Dataset || input.parent_id.is_some()) {
        return Err(invalid(
            "Root placement only accepts Datasets without a folder",
        ));
    }
    let mut tx = tree_write(state, actor, headers).await?;
    let user = actor.user.id;
    let tree = own_tree(&mut tx, user).await?;
    if let Some(parent) = input.parent_id {
        tag(&tree, parent)?;
    }
    let global = global_agents(&mut tx, actor).await?;
    if let (Some(anchor), Some(PlacementKind::Dataset)) = (input.anchor_id, input.anchor_kind) {
        require_document(&mut tx, user, anchor, global).await?;
    }
    let position = next_position(&mut tx, user, input.parent_id).await?;
    let (id, folder) = if input.kind == PlacementKind::Tag {
        tag(&tree, input.identity)?;
        ensure_parent(&tree, input.parent_id, input.identity)?;
        sqlx::query(
            "UPDATE public.dataset_tags SET parent_id=$3,position=$4,
            updated_at=clock_timestamp(),updated_by=$1 WHERE user_id=$1 AND id=$2",
        )
        .bind(user)
        .bind(input.identity)
        .bind(input.parent_id)
        .bind(position)
        .execute(&mut *tx)
        .await?;
        (input.identity, true)
    } else {
        require_document(&mut tx, user, input.identity, global).await?;
        clear_assignments(&mut tx, user, input.identity).await?;
        if let Some(parent) = input.parent_id {
            sqlx::query("UPDATE public.dataset_appearances SET at_root=false WHERE user_id=$1 AND dataset_id=$2 AND at_root")
                .bind(user).bind(input.identity).execute(&mut *tx).await?;
            (
                set_tag(&mut tx, input.identity, parent, position).await?,
                false,
            )
        } else {
            let id = sqlx::query_scalar(
                "INSERT INTO public.dataset_appearances (id,dataset_id,user_id,position,at_root)
                VALUES($1,$2,$3,$4,$5) ON CONFLICT (user_id,dataset_id)
                DO UPDATE SET position=EXCLUDED.position,at_root=EXCLUDED.at_root RETURNING id",
            )
            .bind(Uuid::new_v4())
            .bind(input.identity)
            .bind(user)
            .bind(position)
            .bind(input.at_root)
            .fetch_one(&mut *tx)
            .await?;
            (id, false)
        }
    };
    if input.parent_id.is_none() {
        populate_root(&mut tx, user, global).await?;
    }
    let mut siblings: Vec<Placement> = sqlx::query_as(
        "SELECT id,identity,folder,position FROM (
            SELECT id,id AS identity,true AS folder,position FROM public.dataset_tags
            WHERE user_id=$1 AND parent_id IS NOT DISTINCT FROM $2 AND deleted_at IS NULL
            UNION ALL
            SELECT id,dataset_id,false,position FROM public.dataset_tag_assignments WHERE tag_id=$2
            UNION ALL
            SELECT id,dataset_id,false,position FROM public.dataset_appearances WHERE $2::uuid IS NULL AND user_id=$1
        ) siblings WHERE (id,folder)<>($3,$4) ORDER BY position,id",
    ).bind(user).bind(input.parent_id).bind(id).bind(folder).fetch_all(&mut *tx).await?;
    let index = if let Some(anchor) = input.anchor_id {
        siblings
            .iter()
            .position(|item| item.identity == anchor && Some(item.kind()) == input.anchor_kind)
            .map(|index| index + usize::from(input.after))
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Folder placement not found"))?
    } else {
        siblings.len()
    };
    siblings.insert(
        index,
        Placement {
            id,
            identity: input.identity,
            folder,
            position,
        },
    );
    apply_positions(&mut tx, user, input.parent_id, &siblings).await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn sort(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    tag_id: Uuid,
    descending: bool,
) -> Result<(), ApiError> {
    let mut tx = tree_write(state, actor, headers).await?;
    let user = actor.user.id;
    let tree = own_tree(&mut tx, user).await?;
    tag(&tree, tag_id)?;
    let global = global_agents(&mut tx, actor).await?;
    let rows = sqlx::query_as::<_, (Uuid, Uuid, i32, String)>(&readable_query(
        "SELECT a.id,a.dataset_id,a.position,d.title FROM public.dataset_tag_assignments a
         JOIN readable d ON d.id=a.dataset_id WHERE a.tag_id=$7",
    ))
    .bind(None::<Uuid>)
    .bind(user)
    .bind(None::<i32>)
    .bind(false)
    .bind(global)
    .bind(true)
    .bind(tag_id)
    .fetch_all(&mut *tx)
    .await?;
    let mut placements: Vec<_> = tree
        .iter()
        .filter(|item| item.parent_id == Some(tag_id))
        .map(|item| {
            (
                false,
                caseless::default_case_fold_str(&item.name),
                item.id,
                Placement {
                    id: item.id,
                    identity: item.id,
                    folder: true,
                    position: item.position,
                },
            )
        })
        .collect();
    placements.extend(rows.into_iter().map(|(id, identity, position, title)| {
        (
            true,
            caseless::default_case_fold_str(&title),
            id,
            Placement {
                id,
                identity,
                folder: false,
                position,
            },
        )
    }));
    placements.sort_unstable_by(|a, b| {
        let order = (&a.0, &a.1, &a.2).cmp(&(&b.0, &b.1, &b.2));
        if descending { order.reverse() } else { order }
    });
    let ordered: Vec<_> = placements.into_iter().map(|(_, _, _, item)| item).collect();
    apply_positions(&mut tx, user, Some(tag_id), &ordered).await?;
    tx.commit().await?;
    Ok(())
}
