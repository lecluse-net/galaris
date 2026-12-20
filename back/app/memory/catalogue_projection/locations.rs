use super::*;
use std::collections::BTreeSet;

pub(super) async fn associate(
    db: &mut PgConnection,
    entry: &Entry,
    node: Uuid,
    uri: &str,
) -> Result<(), sqlx::Error> {
    // All associations of an existing node hold the Memory item lock.
    if entry.node != Some(node) || entry.linked_uri.as_deref() != Some(uri) {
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
    }
    refresh(db, entry, node, Some(uri)).await
}

async fn refresh(
    db: &mut PgConnection,
    entry: &Entry,
    node: Uuid,
    destination: Option<&str>,
) -> Result<(), sqlx::Error> {
    // The caller already holds both the catalogue entry and node locks.
    // Read every previous alias in the same snapshot used to unlink stale
    // URLs, so the search text forgets those aliases as well.
    let (search, primary, previous, live) =
        sqlx::query_as::<_, (String, Option<String>, Vec<String>, Vec<String>)>(
            "WITH locations AS MATERIALIZED (
                 SELECT u.id,u.url::text AS url,bool_or(e.agent_id=$2) AS active,count(e.id) AS uses
                 FROM public.memory_urls u LEFT JOIN public.file_catalog_entries e
                   ON e.memory_url_id=u.id AND e.present
                 WHERE u.memory_node_id=$1 GROUP BY u.id,u.url
             ), removed AS (
                 DELETE FROM public.memory_urls u USING locations l WHERE u.id=l.id AND l.uses=0
             )
             SELECT search_text,primary_url,ARRAY(SELECT url FROM locations),
                    ARRAY(SELECT url FROM locations WHERE active)
             FROM public.memory_items WHERE id=$1 AND owner_agent_id=$2 FOR UPDATE",
        )
        .bind(node)
        .bind(entry.agent)
        .fetch_one(&mut *db)
        .await?;
    let previous: BTreeSet<_> = previous.into_iter().collect();
    let live: BTreeSet<_> = live.into_iter().collect();
    if live.is_empty() {
        return forgetting::retire_catalogue(db, node, entry.agent).await;
    }
    let preferred = match primary.as_deref() {
        Some(old) if old == entry.uri && destination.is_some() => destination,
        Some(old) if live.contains(old) => Some(old),
        _ => live.first().map(String::as_str),
    };
    let mut lines = search
        .lines()
        .filter(|line| !previous.contains(*line))
        .collect::<Vec<_>>();
    lines.extend(live.iter().map(String::as_str));
    let refreshed = lines.join("\n");
    if refreshed == search && preferred == primary.as_deref() {
        return Ok(());
    }
    let changed=sqlx::query(
        "UPDATE public.memory_items SET search_text=$2,primary_url=$3,lock_version=lock_version+1,
            updated_at=clock_timestamp() WHERE id=$1 AND (search_text,primary_url) IS DISTINCT FROM ($2,$3)"
    ).bind(node).bind(refreshed).bind(preferred).execute(&mut *db).await?;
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
pub(crate) async fn link_paths(
    db: &mut PgConnection,
    connection: i32,
    stamp: &str,
    runtime: &str,
    parent_keys: &[String],
    child_keys: &[String],
) -> Result<(), sqlx::Error> {
    if parent_keys.len() != child_keys.len() {
        return Err(sqlx::Error::Protocol("Incomplete catalogue path pairs".into()));
    }
    if parent_keys.is_empty() {
        return Ok(());
    }
    // Several live URIs can share a single file node. Deduplicate after
    // resolving both sides so a restored edge is updated only once.
    let agents = sqlx::query_scalar::<_, i32>(
        "WITH edges AS MATERIALIZED (
         SELECT DISTINCT p.id AS parent,c.id AS child,a.agent_id
         FROM unnest($4::text[],$5::text[]) pairs(parent_key,child_key)
         JOIN public.file_catalog_entries a ON a.connection_id=$1 AND a.binding_stamp=$2
             AND a.runtime=$3 AND a.uri_key=pairs.parent_key
         JOIN public.file_catalog_entries b ON b.agent_id=a.agent_id AND b.connection_id=a.connection_id
             AND b.runtime=a.runtime AND b.binding_stamp=a.binding_stamp AND b.uri_key=pairs.child_key
         JOIN public.memory_urls pu ON pu.id=a.memory_url_id
         JOIN public.memory_urls cu ON cu.id=b.memory_url_id
         JOIN public.memory_items p ON p.id=pu.memory_node_id AND p.owner_agent_id=a.agent_id
         JOIN public.memory_items c ON c.id=cu.memory_node_id AND c.owner_agent_id=a.agent_id
         WHERE a.present AND b.present AND p.id<>c.id
           AND p.deleted_at IS NULL AND c.deleted_at IS NULL AND p.node_kind='directory'
           AND p.managed_source_kind='file_catalogue' AND c.managed_source_kind='file_catalogue'
         ), changed AS (
         INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,
            created_by_agent_id,projection_key,projection_version)
         SELECT gen_random_uuid(),parent,child,'parent_of',agent_id,'file_catalogue',1
         FROM edges ORDER BY parent,child
         ON CONFLICT(source_item_id,target_item_id,relation_type) DO UPDATE SET deleted_at=NULL,deleted_by=NULL
         WHERE memory_links.deleted_at IS NOT NULL AND memory_links.projection_key='file_catalogue'
         RETURNING source_item_id,target_item_id
         )
         SELECT DISTINCT e.agent_id FROM edges e JOIN changed c
           ON e.parent=c.source_item_id AND e.child=c.target_item_id",
    )
    .bind(connection)
    .bind(stamp)
    .bind(runtime)
    .bind(parent_keys)
    .bind(child_keys)
    .fetch_all(&mut *db)
    .await?;
    realtime::invalidate_agents(db, agents).await
}
