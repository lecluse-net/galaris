use super::*;
use std::collections::BTreeSet;

pub(super) async fn associate(
    db: &mut PgConnection,
    entry: &Entry,
    node: Uuid,
    uri: &str,
) -> Result<(), sqlx::Error> {
    // All associations of an existing node hold the Memory item lock.
    let url: Uuid = sqlx::query_scalar(
        "WITH inserted AS (INSERT INTO public.memory_urls(id,memory_node_id,url)
         VALUES(gen_random_uuid(),$1,$2) ON CONFLICT(memory_node_id,url) DO NOTHING RETURNING id)
         SELECT id FROM inserted UNION ALL
         SELECT id FROM public.memory_urls WHERE memory_node_id=$1 AND url=$2",
    )
    .bind(node)
    .bind(uri)
    .fetch_one(&mut *db)
    .await?;
    sqlx::query(
        "UPDATE public.file_catalog_entries SET memory_url_id=$2
        WHERE id=$1 AND memory_url_id IS DISTINCT FROM $2",
    )
    .bind(entry.id)
    .bind(url)
    .execute(&mut *db)
    .await?;
    refresh(db, entry, node, Some(uri)).await
}

async fn refresh(
    db: &mut PgConnection,
    entry: &Entry,
    node: Uuid,
    destination: Option<&str>,
) -> Result<(), sqlx::Error> {
    let (search,primary):(String,Option<String>)=sqlx::query_as(
        "SELECT search_text,primary_url FROM public.memory_items WHERE id=$1 AND owner_agent_id=$2 FOR UPDATE"
    ).bind(node).bind(entry.agent).fetch_one(&mut *db).await?;
    let urls: Vec<(String, bool)> = sqlx::query_as(
        "SELECT u.url,EXISTS(SELECT FROM public.file_catalog_entries e
            WHERE e.memory_url_id=u.id AND e.present AND e.agent_id=$2)
         FROM public.memory_urls u WHERE u.memory_node_id=$1",
    )
    .bind(node)
    .bind(entry.agent)
    .fetch_all(&mut *db)
    .await?;
    let mut previous = BTreeSet::new();
    let mut live = BTreeSet::new();
    for (url, present) in &urls {
        previous.insert(url.as_str());
        if *present {
            live.insert(url.as_str());
        }
    }
    sqlx::query(
        "DELETE FROM public.memory_urls u WHERE u.memory_node_id=$1 AND NOT EXISTS(
            SELECT FROM public.file_catalog_entries e WHERE e.memory_url_id=u.id AND e.present)",
    )
    .bind(node)
    .execute(&mut *db)
    .await?;
    if live.is_empty() {
        return forgetting::retire_catalogue(db, node, entry.agent).await;
    }
    let preferred = match primary.as_deref() {
        Some(old) if old == entry.uri && destination.is_some() => destination,
        Some(old) if live.contains(old) => Some(old),
        _ => live.first().copied(),
    };
    let mut lines = search
        .lines()
        .filter(|line| !previous.contains(*line))
        .collect::<Vec<_>>();
    lines.extend(live);
    let changed=sqlx::query(
        "UPDATE public.memory_items SET search_text=$2,primary_url=$3,lock_version=lock_version+1,
            updated_at=clock_timestamp() WHERE id=$1 AND (search_text,primary_url) IS DISTINCT FROM ($2,$3)"
    ).bind(node).bind(lines.join("\n")).bind(preferred).execute(&mut *db).await?;
    if changed.rows_affected() != 0 {
        realtime::invalidate_agent(db, entry.agent).await?;
    }
    Ok(())
}

pub(crate) async fn move_entry(
    db: &mut PgConnection,
    id: Uuid,
    uri: &str,
) -> Result<(), sqlx::Error> {
    let entry = Entry::load(db, id).await?;
    if let Some(item) = entry.current(db).await? {
        detach_parents(db, &entry, item.id).await?;
        associate(db, &entry, item.id, uri).await?;
    }
    Ok(())
}

pub(crate) async fn detach(db: &mut PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
    let entry = match Entry::load(db, id).await {
        Ok(entry) => entry,
        Err(sqlx::Error::RowNotFound) => return Ok(()),
        Err(error) => return Err(error),
    };
    if let Some(item) = entry.current(db).await? {
        detach_parents(db, &entry, item.id).await?;
        sqlx::query("UPDATE public.file_catalog_entries SET memory_url_id=NULL WHERE id=$1")
            .bind(id)
            .execute(&mut *db)
            .await?;
        refresh(db, &entry, item.id, None).await?;
    }
    Ok(())
}

async fn detach_parents(
    db: &mut PgConnection,
    entry: &Entry,
    child: Uuid,
) -> Result<(), sqlx::Error> {
    let parent = entry
        .uri
        .trim_end_matches('/')
        .rsplit_once('/')
        .map(|(prefix, _)| format!("{prefix}/"));
    sqlx::query(
        "UPDATE public.memory_links l SET deleted_at=clock_timestamp()
         WHERE l.target_item_id=$1 AND l.relation_type='parent_of' AND l.projection_key='file_catalogue'
           AND l.deleted_at IS NULL AND (NOT $2 OR EXISTS(
             SELECT FROM public.file_catalog_entries e
             JOIN public.file_catalog_entries parent ON parent.connection_id=e.connection_id
               AND parent.agent_id=e.agent_id AND parent.runtime=e.runtime AND parent.binding_stamp=e.binding_stamp
             JOIN public.memory_urls u ON u.id=parent.memory_url_id
             WHERE e.id=$3 AND parent.uri=$4 AND u.memory_node_id=l.source_item_id
               AND NOT EXISTS(
                 SELECT FROM public.file_catalog_entries sibling JOIN public.memory_urls v ON v.id=sibling.memory_url_id
                 WHERE v.memory_node_id=$1 AND sibling.id<>e.id AND sibling.present
                   AND sibling.connection_id=e.connection_id AND sibling.binding_stamp=e.binding_stamp
                   AND sibling.runtime=e.runtime AND starts_with(sibling.uri,$4)
                   AND strpos(substr(sibling.uri,length($4)+1),'/')=0)))"
    ).bind(child).bind(entry.file_sha256.is_some()).bind(entry.id).bind(parent).execute(db).await?;
    Ok(())
}

/// Only explicit directory membership within one observed binding may add an edge.
pub(crate) async fn link(
    db: &mut PgConnection,
    parent: Uuid,
    child: Uuid,
) -> Result<(), sqlx::Error> {
    let agent=sqlx::query_scalar::<_,i32>(
        "INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,
            created_by_agent_id,projection_key,projection_version)
         SELECT gen_random_uuid(),p.id,c.id,'parent_of',a.agent_id,'file_catalogue',1
         FROM public.file_catalog_entries a
         JOIN public.file_catalog_entries b ON b.agent_id=a.agent_id AND b.connection_id=a.connection_id
             AND b.runtime=a.runtime AND b.binding_stamp=a.binding_stamp
         JOIN public.memory_urls pu ON pu.id=a.memory_url_id
         JOIN public.memory_urls cu ON cu.id=b.memory_url_id
         JOIN public.memory_items p ON p.id=pu.memory_node_id AND p.owner_agent_id=a.agent_id
         JOIN public.memory_items c ON c.id=cu.memory_node_id AND c.owner_agent_id=a.agent_id
         WHERE a.id=$1 AND b.id=$2 AND a.present AND b.present AND p.id<>c.id
           AND p.deleted_at IS NULL AND c.deleted_at IS NULL AND p.node_kind='directory'
           AND p.managed_source_kind='file_catalogue' AND c.managed_source_kind='file_catalogue'
         ON CONFLICT(source_item_id,target_item_id,relation_type) DO UPDATE SET deleted_at=NULL,deleted_by=NULL
         WHERE memory_links.deleted_at IS NOT NULL AND memory_links.projection_key='file_catalogue'
         RETURNING created_by_agent_id"
    ).bind(parent).bind(child).fetch_optional(&mut *db).await?;
    if let Some(agent) = agent {
        realtime::invalidate_agent(db, agent).await?;
    }
    Ok(())
}
