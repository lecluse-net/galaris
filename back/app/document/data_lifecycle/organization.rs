//! Personal Data Document organization. A classification grants no resource access.

use std::collections::BTreeSet;

use serde::Deserialize;

use super::*;
use crate::app::{agent::share_directory, share::Kind};

mod icons;
pub(in crate::app::document) use icons::validated as validate_personal_icon;
mod order;
pub(crate) use order::{PlacementMove, move_placement, sort};

pub(crate) const MAX_REQUEST_BYTES: usize = icons::MAX_BYTES * 4 / 3 + 1024 * 1024;

#[derive(Serialize, sqlx::FromRow)]
pub(crate) struct Tag {
    id: Uuid,
    name: String,
    parent_id: Option<Uuid>,
    position: i32,
    icon: Option<String>,
}

#[derive(sqlx::FromRow)]
struct TreeEntry {
    id: Uuid,
    name: String,
    parent_id: Option<Uuid>,
    position: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TagCreate {
    name: String,
    parent_id: Option<Uuid>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TagUpdate {
    name: String,
    parent_id: Option<Uuid>,
    icon: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Classification {
    tags: Vec<Uuid>,
    icon: Option<String>,
    #[serde(default)]
    position: i32,
}

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Personal Dataset folder not found")
}

fn tag_name(value: &str) -> Result<&str, ApiError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || value.chars().count() > 100 || value.contains('\0') {
        return Err(invalid(
            "A Dataset folder requires a name of at most 100 characters",
        ));
    }
    Ok(trimmed)
}

async fn tree_write(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    // READ permits personal placements, even when the Document is read-only.
    // Lock account/grants before the personal tree so concurrent revocation
    // cannot commit in the middle of classification. PostgreSQL gives each
    // subsequent tree lookup a fresh snapshot once the tree lock is held.
    let mut tx = scoped_transaction(state, actor, headers, READ, true).await?;
    if !actor.web_session {
        actor.lock_identity(&mut tx, headers).await?;
    }
    sqlx::query("SELECT pg_advisory_xact_lock(1195656264, $1)")
        .bind(actor.user.id)
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

fn readable_query(suffix: &str) -> String {
    let access = super::super::live_acl::catalogue_rights();
    let mut query = include_str!("organization/readable.sql")
        .replace("/* access join */", &format!("JOIN ({access}) acl ON acl.share_id=candidate.share_id"));
    query.push_str(suffix);
    query
}

async fn global_agents(db: &mut PgConnection, actor: &Actor) -> Result<bool, ApiError> {
    Ok(authorize::check_any_in(db, actor, &["AGENT_MANAGE_ALL"]).await?)
}

async fn require_document(
    db: &mut PgConnection,
    user: i32,
    id: Uuid,
    global: bool,
) -> Result<(), ApiError> {
    let access = super::super::live_acl::candidate_subquery();
    let readable = include_str!("organization/readable.sql")
        .replace("/* access join */", &format!("JOIN LATERAL ({access}) acl ON acl.allowed"));
    sqlx::query_scalar::<_, Uuid>(&format!(
        "{readable} SELECT d.id FROM readable r JOIN public.documents d ON d.id=r.id
         JOIN public.share_configs s ON s.id=d.share_id
         WHERE d.deleted_at IS NULL AND s.deleted_at IS NULL FOR SHARE OF d,s",
    ))
    .bind(id)
    .bind(user)
    .bind(None::<i32>)
    .bind(false)
    .bind(global)
    .bind(true)
    .fetch_optional(db)
    .await?
    .ok_or_else(unavailable)?;
    Ok(())
}

async fn own_tree(db: &mut PgConnection, user: i32) -> Result<Vec<TreeEntry>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,name,parent_id,position FROM public.dataset_tags
         WHERE user_id = $1 AND deleted_at IS NULL",
    )
    .bind(user)
    .fetch_all(db)
    .await
}

fn tag(tree: &[TreeEntry], id: Uuid) -> Result<&TreeEntry, ApiError> {
    tree.iter().find(|item| item.id == id).ok_or_else(missing)
}

fn ensure_parent(tree: &[TreeEntry], parent: Option<Uuid>, moving: Uuid) -> Result<(), ApiError> {
    let mut visited = BTreeSet::from([moving]);
    let mut ancestor = parent;
    while let Some(node) = ancestor {
        if !visited.insert(node) {
            return Err(invalid("A folder cannot contain itself"));
        }
        ancestor = tag(tree, node)?.parent_id;
    }
    Ok(())
}

async fn next_position(
    db: &mut PgConnection,
    user: i32,
    parent_id: Option<Uuid>,
) -> Result<i32, ApiError> {
    let max: i32 = sqlx::query_scalar(
        "SELECT greatest(
            COALESCE((SELECT max(position) FROM public.dataset_tags
                WHERE user_id=$1 AND parent_id IS NOT DISTINCT FROM $2 AND deleted_at IS NULL),0),
            COALESCE((SELECT max(position) FROM public.dataset_tag_assignments WHERE tag_id=$2),0)
        )",
    )
    .bind(user)
    .bind(parent_id)
    .fetch_one(db)
    .await?;
    max.checked_add(1)
        .ok_or_else(|| invalid("Dataset folder position is out of range"))
}

pub(crate) async fn tags(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<Vec<Tag>, ApiError> {
    let mut tx = transaction(state, actor, headers, false).await?;
    let result = sqlx::query_as(
        "SELECT id,name,parent_id,position,icon FROM public.dataset_tags
         WHERE user_id=$1 AND deleted_at IS NULL ORDER BY position,id LIMIT 500",
    )
    .bind(actor.user.id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(result)
}

pub(crate) async fn create(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    input: TagCreate,
) -> Result<Value, ApiError> {
    let name = tag_name(&input.name)?;
    let mut tx = tree_write(state, actor, headers).await?;
    let user = actor.user.id;
    let tree = own_tree(&mut tx, user).await?;
    if tree.len() >= 500 {
        return Err(invalid("At most 500 personal Dataset tags are supported"));
    }
    let icon = if let Some(parent) = input.parent_id {
        tag(&tree, parent)?;
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT icon FROM public.dataset_tags WHERE user_id=$1 AND id=$2",
        )
        .bind(user)
        .bind(parent)
        .fetch_one(&mut *tx)
        .await?
    } else {
        None
    };
    let position = next_position(&mut tx, user, input.parent_id).await?;
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.dataset_tags (id,user_id,name,parent_id,position,icon,created_by)
         VALUES($1,$2,$3,$4,$5,$6,$2)",
    )
    .bind(id)
    .bind(user)
    .bind(name)
    .bind(input.parent_id)
    .bind(position)
    .bind(icon)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(json!({"id": id, "name": name, "parent_id": input.parent_id}))
}

pub(crate) async fn update(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    input: TagUpdate,
) -> Result<(), ApiError> {
    let name = tag_name(&input.name)?;
    let icon = icons::validated(input.icon).await?;
    let mut tx = tree_write(state, actor, headers).await?;
    let user = actor.user.id;
    let tree = own_tree(&mut tx, user).await?;
    let entry = tag(&tree, id)?;
    ensure_parent(&tree, input.parent_id, id)?;
    let position = if entry.parent_id != input.parent_id {
        next_position(&mut tx, user, input.parent_id).await?
    } else {
        entry.position
    };
    sqlx::query(
        "UPDATE public.dataset_tags SET name=$3,parent_id=$4,icon=$5,position=$6,
        updated_at=clock_timestamp(),updated_by=$1 WHERE user_id=$1 AND id=$2",
    )
    .bind(user)
    .bind(id)
    .bind(name)
    .bind(input.parent_id)
    .bind(icon)
    .bind(position)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn remove(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    confirmed: bool,
) -> Result<Value, ApiError> {
    let mut tx = tree_write(state, actor, headers).await?;
    let user = actor.user.id;
    let tree = own_tree(&mut tx, user).await?;
    tag(&tree, id)?;
    let mut branch = BTreeSet::from([id]);
    loop {
        let count = branch.len();
        let children: Vec<_> = tree
            .iter()
            .filter(|item| {
                item.parent_id
                    .is_some_and(|parent| branch.contains(&parent))
            })
            .map(|item| item.id)
            .collect();
        branch.extend(children);
        if branch.len() == count {
            break;
        }
    }
    let branch: Vec<_> = branch.into_iter().collect();
    let affected: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT dataset_id FROM public.dataset_tag_assignments WHERE tag_id=ANY($1)",
    )
    .bind(&branch)
    .fetch_all(&mut *tx)
    .await?;
    let deleted = confirmed || (affected.is_empty() && branch.len() == 1);
    if deleted {
        // A confirmed branch removal unclassifies every affected Dataset from
        // all of this caller's folders, but never changes another user's tree.
        sqlx::query(
            "DELETE FROM public.dataset_tag_assignments a USING public.dataset_tags t
            WHERE a.tag_id=t.id AND t.user_id=$1 AND a.dataset_id=ANY($2)",
        )
        .bind(user)
        .bind(&affected)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE public.dataset_tags SET deleted_at=clock_timestamp(),deleted_by=$1
            WHERE user_id=$1 AND id=ANY($2)",
        )
        .bind(user)
        .bind(&branch)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(json!({"deleted": deleted, "tag_count": branch.len(), "dataset_count": affected.len()}))
}

async fn clear_assignments(
    db: &mut PgConnection,
    user: i32,
    document: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM public.dataset_tag_assignments a USING public.dataset_tags t
        WHERE a.tag_id=t.id AND t.user_id=$1 AND a.dataset_id=$2",
    )
    .bind(user)
    .bind(document)
    .execute(db)
    .await?;
    Ok(())
}

async fn set_tag(
    db: &mut PgConnection,
    document: Uuid,
    tag: Uuid,
    position: i32,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.dataset_tag_assignments (id,dataset_id,tag_id,position) VALUES($1,$2,$3,$4)",
    ).bind(id).bind(document).bind(tag).bind(position).execute(db).await?;
    Ok(id)
}

pub(crate) async fn classify(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    input: Classification,
) -> Result<(), ApiError> {
    let choices: BTreeSet<Uuid> = input.tags.iter().copied().collect();
    if input.tags.len() > 100 || choices.len() != input.tags.len() {
        return Err(invalid("Select at most 100 distinct personal tags"));
    }
    let icon = icons::validated(input.icon).await?;
    let mut tx = tree_write(state, actor, headers).await?;
    let user = actor.user.id;
    let global = global_agents(&mut tx, actor).await?;
    require_document(&mut tx, user, id, global).await?;
    if !choices.is_empty() {
        let tree = own_tree(&mut tx, user).await?;
        for selected in &choices {
            tag(&tree, *selected)?;
        }
    }
    clear_assignments(&mut tx, user, id).await?;
    if !input.tags.is_empty() {
        let ids: Vec<_> = input.tags.iter().map(|_| Uuid::new_v4()).collect();
        sqlx::query("INSERT INTO public.dataset_tag_assignments (id,dataset_id,tag_id,position)
            SELECT item.assignment_id,$1,item.tag_id,0 FROM unnest($2::uuid[],$3::uuid[]) item(assignment_id,tag_id)")
            .bind(id).bind(ids).bind(input.tags).execute(&mut *tx).await?;
    }
    sqlx::query("INSERT INTO public.dataset_appearances (id,dataset_id,user_id,icon,position,at_root)
        VALUES($1,$2,$3,$4,$5,false)
        ON CONFLICT (user_id,dataset_id) DO UPDATE SET icon=EXCLUDED.icon,position=EXCLUDED.position,at_root=false")
        .bind(Uuid::new_v4()).bind(id).bind(user).bind(icon).bind(input.position).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn facets(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    let mut tx = transaction(state, actor, headers, false).await?;
    let user = actor.user.id;
    let global = global_agents(&mut tx, actor).await?;
    let selectors: (Value, Vec<String>) = sqlx::query_as(&readable_query(
        "SELECT COALESCE((SELECT jsonb_agg(DISTINCT jsonb_build_array(owner_agent_id,owner_user_id)) FROM readable),'[]'::jsonb),
            ARRAY(SELECT DISTINCT word FROM readable CROSS JOIN LATERAL jsonb_array_elements_text(keywords) word ORDER BY word)",
    )).bind(None::<Uuid>).bind(user).bind(None::<i32>).bind(false).bind(global).bind(true)
        .fetch_one(&mut *tx).await?;
    let owners: Vec<(Option<i32>, Option<i32>)> =
        serde_json::from_value(selectors.0).map_err(|_| ApiError::internal())?;
    let choices: BTreeSet<_> = owners
        .into_iter()
        .filter_map(|(agent, human)| {
            agent
                .map(|id| (Kind::Agent, id))
                .or_else(|| human.map(|id| (Kind::User, id)))
        })
        .collect();
    let mut directory = if choices.is_empty() {
        vec![]
    } else {
        share_directory::directory(&mut tx).await?
    };
    directory.retain(|person| choices.contains(&(person.kind, person.id)));
    if let Some(position) = directory
        .iter()
        .position(|person| person.kind == Kind::User && person.id == user)
    {
        let me = directory.remove(position);
        directory.push(me);
    }
    let mut keywords = selectors.1;
    keywords.sort_unstable();
    tx.commit().await?;
    Ok(json!({"owners": directory, "keywords": keywords, "current_user_id": user}))
}
