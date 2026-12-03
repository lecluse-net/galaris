//! Rebuild the separately owned Memory graph from current Document sources.

use std::{collections::{BTreeMap, BTreeSet}, path::Path};

use galaris_database::{Acquire, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::{
    native_action::sql_diagnostic,
    native_data::{Catalogue, ReconcileContext, ReconcileEvent},
};
use galaris_document::{attachments, sharing_inheritance};
use galaris_storage::projection_digest::attachment_sha256;
use serde_json::json;

use crate::{document_structure_sources::document_references, semantic_reconciliation::fingerprint};

const KEY: &str = "app.memory.document_structure";
type Edges = BTreeSet<(String, &'static str)>;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Owner { agent: Option<i32>, user: Option<i32> }

pub(super) fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_mixed_reconciler("app.memory", KEY, &["app.memory.editorial_text"], true, reconcile)
}

async fn reconcile(context: ReconcileContext<'_>) -> Result<(), String> {
    let database = context.database;
    let mut connection = database.connect_for_write("galaris-dbadmin-document-structure").await?;
    let mut tx = connection.begin().await
        .map_err(|error| sql_diagnostic(database, "begin Document structure reconciliation", &error))?;
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").execute(&mut *tx).await
        .map_err(|error| sql_diagnostic(database, "freeze the Document structure source snapshot", &error))?;
    match apply(&mut tx, context).await {
        Ok(()) => tx.commit().await.map_err(|error| sql_diagnostic(database, "commit Document structure reconciliation", &error)),
        Err(cause) => match tx.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(format!("{cause}\n{}", sql_diagnostic(database, "roll back Document structure reconciliation", &error))),
        },
    }
}

async fn apply(tx: &mut Transaction<'_, Postgres>, context: ReconcileContext<'_>) -> Result<(), String> {
    let database = context.database;
    let users: Vec<i32> = query_scalar("SELECT DISTINCT user_id FROM public.document_tags WHERE deleted_at IS NULL ORDER BY user_id")
        .fetch_all(&mut **tx).await.map_err(|error| sql_diagnostic(database, "find current Document classification trees", &error))?;
    for &user in &users {
        folders(tx, database, user).await?;
        (context.report)(ReconcileEvent::Progress)?;
    }
    if !users.is_empty() {
        sharing_inheritance::reconcile_in_transaction(tx, database).await?;
    }

    // Both passes share the owner locks and the same commit. Later Document
    // identities and active attachments must exist before resolving references.
    for nodes in [true, false] {
        let mut cursor: Option<String> = None;
        loop {
            let rows = query(
                "SELECT id::text, owner_agent_id, owner_user_id FROM public.documents
                  WHERE deleted_at IS NULL AND ($1::text IS NULL OR id > $1::text::uuid)
                  ORDER BY id LIMIT 100 FOR UPDATE",
            ).bind(cursor.as_deref()).fetch_all(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "lock the next current Document structure page", &error))?;
            if rows.is_empty() { break; }
            for row in rows {
                let id: String = row.get("id");
                if nodes {
                    let owner = Owner { agent: row.get("owner_agent_id"), user: row.get("owner_user_id") };
                    document_node(tx, database, &id).await?;
                    attachments_for_document(tx, database, context.file_root, &id, owner).await?;
                } else {
                    document_edges(tx, database, &id).await?;
                }
                cursor = Some(id);
            }
            (context.report)(ReconcileEvent::Progress)?;
        }
    }
    Ok(())
}

struct Folder { node: String, parent: Option<String> }

async fn folders(tx: &mut Transaction<'_, Postgres>, database: &Settings, user: i32) -> Result<(), String> {
    sharing_inheritance::lock_tree(tx, database, user).await?;
    let rows = query(
        "SELECT id::text, parent_id::text, name, memory_item_id::text, deleted_at IS NOT NULL AS retired
         FROM public.document_tags WHERE user_id=$1 ORDER BY id FOR UPDATE",
    ).bind(user).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read the locked Document classification tree", &error))?;
    let mut tree = BTreeMap::<String, Folder>::new();
    for row in rows {
        let id: String = row.get("id");
        let prior: Option<&str> = row.get("memory_item_id");
        if row.get::<bool, _>("retired") {
            if let Some(node) = prior {
                let owns = query_scalar::<_, bool>(
                    "SELECT true FROM public.memory_items WHERE id=$1::text::uuid AND node_kind='folder'
                      AND source_managed AND managed_source_kind='folder' AND managed_source_ref=$2 AND owner_user_id=$3
                      FOR UPDATE",
                ).bind(node).bind(&id).bind(user).fetch_optional(&mut **tx).await
                    .map_err(|error| sql_diagnostic(database, "verify the retired Document folder's own projection", &error))?;
                if owns != Some(true) { return Err("The retired Document tag points to another Memory source".into()); }
                replace_edges(tx, database, node, Edges::new()).await?;
                query("UPDATE public.memory_items SET deleted_at=pg_catalog.now(), deleted_by=NULL, lock_version=lock_version+1
                        WHERE id=$1::text::uuid AND deleted_at IS NULL")
                    .bind(node).execute(&mut **tx).await
                    .map_err(|error| sql_diagnostic(database, "retire the deleted Document folder graph node", &error))?;
            }
            continue;
        }
        let owner = Owner { agent: None, user: Some(user) };
        let note = json!({"folder_id": &id}).to_string();
        let node = managed_node(tx, database, "folder", &id, row.get("name"), owner, &note).await?;
        stage_fingerprint(tx, database, &node).await?;
        query("UPDATE public.document_tags SET memory_item_id=$2::text::uuid, lock_version=lock_version+1,
                      updated_at=pg_catalog.now() WHERE id=$1::text::uuid AND memory_item_id IS DISTINCT FROM $2::text::uuid")
            .bind(&id).bind(&node).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "attach the Memory node to its owning folder", &error))?;
        tree.insert(id, Folder { node, parent: row.get("parent_id") });
    }
    let mut children = BTreeMap::<&str, Edges>::new();
    for (id, folder) in &tree {
        let mut visited = BTreeSet::from([id.as_str()]);
        let mut cursor = folder.parent.as_deref();
        let mut valid = true;
        while let Some(parent) = cursor {
            if !visited.insert(parent) { valid = false; break; }
            let Some(ancestor) = tree.get(parent) else { valid = false; break };
            cursor = ancestor.parent.as_deref();
        }
        if valid && let Some(parent) = folder.parent.as_deref() {
            children.entry(parent).or_default().insert((folder.node.clone(), "parent_of"));
        }
    }
    for (id, folder) in &tree {
        replace_edges(tx, database, &folder.node, children.remove(id.as_str()).unwrap_or_default()).await?;
    }
    Ok(())
}

async fn managed_node(
    tx: &mut Transaction<'_, Postgres>, db: &Settings, kind: &str, source: &str, title: &str,
    owner: Owner, metadata: &str,
) -> Result<String, String> {
    let row = query(
        "SELECT id::text, node_kind, source_managed FROM public.memory_items
         WHERE managed_source_kind=$1 AND managed_source_ref=$2 FOR UPDATE",
    ).bind(kind).bind(source).fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "find the Document-owned Memory structure node", &error))?;
    if let Some(row) = row {
        if row.get::<&str, _>("node_kind") != kind || !row.get::<bool, _>("source_managed") {
            return Err("A Document structure source is owned by a different kind of Memory node".into());
        }
        let node: String = row.get("id");
        query(
            "WITH desired AS (
                SELECT id, CASE WHEN node_kind='folder' THEN $5::jsonb ||
                    CASE WHEN metadata ? 'html_text_version'
                         THEN jsonb_build_object('html_text_version',metadata->'html_text_version')
                         ELSE '{}'::jsonb END
                    ELSE metadata END AS metadata
                FROM public.memory_items WHERE id=$1::text::uuid
             )
             UPDATE public.memory_items existing SET title=$2, owner_agent_id=$3, owner_user_id=$4,
                metadata=desired.metadata, lock_version=existing.lock_version+1
             FROM desired WHERE existing.id=desired.id
                AND (existing.title,existing.owner_agent_id,existing.owner_user_id,existing.metadata)
                IS DISTINCT FROM ($2::varchar,$3::integer,$4::integer,desired.metadata)",
        ).bind(&node).bind(title).bind(owner.agent).bind(owner.user).bind(metadata).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "refresh the owned Memory structure node", &error))?;
        return Ok(node);
    }
    // The projected body is already empty canonical HTML. Editorial repair
    // runs before this reconciler and has no work to do on the next startup.
    query_scalar(
        "INSERT INTO public.memory_items(id, node_kind, owner_agent_id, owner_user_id, title,
            provider_code, resource_id, content, content_type, media_type, content_profile_version, content_hash,
            metadata, source_managed, read_only, deletion_protected, managed_source_kind, managed_source_ref)
         VALUES (pg_catalog.gen_random_uuid(),$1,$3,$4,$5,'native',pg_catalog.gen_random_uuid()::text,'','text','text/html',1,
            encode(sha256(''::bytea),'hex'),$6::jsonb || '{\"html_text_version\":1}'::jsonb,
            true,true,true,$1,$2) RETURNING id::text",
    ).bind(kind).bind(source).bind(owner.agent).bind(owner.user).bind(title).bind(metadata)
        .fetch_one(&mut **tx).await.map_err(|error| sql_diagnostic(db, "create the owned Memory structure node", &error))
}

async fn document_node(tx: &mut Transaction<'_, Postgres>, db: &Settings, id: &str) -> Result<(), String> {
    let kind = query_scalar::<_, String>("SELECT node_kind FROM public.memory_items WHERE id=$1::text::uuid FOR UPDATE")
        .bind(id).fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "verify the Document's existing Memory graph identity", &error))?;
    if kind.as_deref().is_some_and(|kind| kind != "document") {
        return Err("Document structure cannot replace a non-document Memory identity".into());
    }
    query(
        "INSERT INTO public.memory_items AS m(id,node_kind,owner_agent_id,owner_user_id,title,search_text,keywords,
             temporal,valid_from,valid_until,content,content_type,media_type,content_profile_version,resource_id,content_hash,
             deletion_protected,metadata)
         SELECT d.id,'document',d.owner_agent_id,d.owner_user_id,d.title,d.search_text,d.keywords,d.temporal,d.valid_from,d.valid_until,
                '','text','text/html',1,'',encode(sha256(''::bytea),'hex'),d.deletion_protected,
                jsonb_build_object('document_source_revision',d.revision,'document_summary_hash',d.summary_content_hash)
         FROM public.documents d WHERE d.id=$1::text::uuid
         ON CONFLICT (id) DO UPDATE SET owner_agent_id=excluded.owner_agent_id,owner_user_id=excluded.owner_user_id,
             title=excluded.title,search_text=excluded.search_text,keywords=excluded.keywords,temporal=excluded.temporal,
             valid_from=excluded.valid_from,valid_until=excluded.valid_until,deleted_at=NULL,
             deletion_protected=excluded.deletion_protected, metadata=m.metadata || excluded.metadata,lock_version=m.lock_version+1
         WHERE m.node_kind='document' AND (m.owner_agent_id,m.owner_user_id,m.title,m.search_text,m.keywords,m.temporal,
             m.valid_from,m.valid_until,m.deletion_protected,m.metadata,m.deleted_at) IS DISTINCT FROM
             (excluded.owner_agent_id,excluded.owner_user_id,excluded.title,excluded.search_text,excluded.keywords,excluded.temporal,
             excluded.valid_from,excluded.valid_until,excluded.deletion_protected,m.metadata || excluded.metadata,NULL::timestamptz)",
    ).bind(id).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "refresh the Document reference without copying its body or ACLs", &error))?;
    stage_fingerprint(tx, db, id).await?;
    // A public Topic provides a navigation relation, never authorization.
    query(
        "INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,projection_key,projection_version,metadata)
         SELECT pg_catalog.gen_random_uuid(),topic.id,d.id,'topic_contains','memory.topic_membership',1,
                '{\"managed_projection\":true,\"projection_kind\":\"topic\"}'::jsonb
           FROM public.documents d JOIN public.memory_items topic ON topic.topic_id=d.topic_id
          WHERE d.id=$1::text::uuid AND topic.id<>d.id AND topic.source_managed AND topic.managed_source_kind='topic'
            AND topic.owner_agent_id IS NULL AND topic.owner_user_id IS NULL AND topic.deleted_at IS NULL
         ON CONFLICT (source_item_id,target_item_id,relation_type) DO NOTHING",
    ).bind(id).execute(&mut **tx).await.map_err(|error| sql_diagnostic(db, "retain the Document's public Topic relation", &error))?;
    Ok(())
}

async fn stage_fingerprint(tx: &mut Transaction<'_, Postgres>, db: &Settings, node: &str) -> Result<(), String> {
    let row = query(
        "SELECT m.node_kind,m.search_text,m.semantic_fingerprint,m.keywords::text,
                coalesce(d.title,m.title) AS title,coalesce(d.content_hash,m.content_hash) AS content_hash,
                coalesce(d.content_type,m.content_type) AS content_type, coalesce(d.media_type,m.media_type) AS media_type,
                coalesce(d.summary_content_hash,'') AS summary_hash
         FROM public.memory_items m LEFT JOIN public.documents d ON d.id=m.id AND m.node_kind='document'
         WHERE m.id=$1::text::uuid AND coalesce(d.document_format,'text') NOT IN ('data','dataset','process')",
    ).bind(node).fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "read the Document-derived Memory index inputs", &error))?;
    let Some(row) = row else { return Ok(()) };
    let keywords: Vec<String> = serde_json::from_str(row.get("keywords"))
        .map_err(|_| "Invalid keywords on a Document-derived Memory node")?;
    let digest = fingerprint(row.get("content_hash"), row.get("title"), &keywords,
                             row.get("content_type"), row.get("media_type"), row.get("summary_hash"));
    if digest == row.get::<&str, _>("semantic_fingerprint") { return Ok(()); }
    query("UPDATE public.memory_items SET semantic_fingerprint=$2,lock_version=lock_version+1 WHERE id=$1::text::uuid")
        .bind(node).bind(&digest).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "refresh the Document-derived Memory index witness", &error))?;
    if !matches!(row.get::<&str, _>("node_kind"), "attachment" | "folder")
        || !row.get::<&str, _>("search_text").trim_matches(|ch: char| ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch)).is_empty()
    {
        query("INSERT INTO public.memory_automation_jobs(id,kind,idempotency_key,payload)
               SELECT pg_catalog.gen_random_uuid(),'semantic_index',
                 encode(sha256(convert_to('semantic_index:' || $1 || ':' || $2 || ':' || pg_catalog.gen_random_uuid()::text,'UTF8')),'hex'),
                 jsonb_build_object('item_id',$1::text,'source_fingerprint',$2::text)")
            .bind(node).bind(digest).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "stage indexing for the Document-derived Memory node", &error))?;
    }
    Ok(())
}

async fn attachments_for_document(
    tx: &mut Transaction<'_, Postgres>, db: &Settings, root: &Path, document: &str, owner: Owner,
) -> Result<(), String> {
    let active: BTreeSet<_> = attachments::manifest(&mut **tx, document, false).await
        .map_err(|error| sql_diagnostic(db, "read the current Document attachment manifest", &error))?
        .into_iter().map(|member| member.id).collect();
    let retained = attachments::manifest(&mut **tx, document, true).await
        .map_err(|error| sql_diagnostic(db, "read retained Document attachment identities", &error))?;
    for member in retained {
        publish_attachment(tx, db, root, document, owner, member, &active).await?;
    }
    let active: Vec<_> = active.into_iter().collect();
    query("UPDATE public.document_attachments SET active=false WHERE document_id=$1::text::uuid AND active
            AND NOT(id=ANY($2::text[]::uuid[]))")
        .bind(document).bind(&active).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "retire only the graph membership of former attachments", &error))?;
    query(
        "WITH affected AS (
            SELECT DISTINCT memory_item_id FROM public.document_attachments WHERE document_id=$1::text::uuid AND memory_item_id IS NOT NULL
         ), locations AS (
            SELECT a.memory_item_id AS node,
                   min('document://' || a.document_id::text || '/attachments/' || a.id::text) FILTER(WHERE a.active AND d.deleted_at IS NULL) AS first_uri,
                   array_agg('document://' || a.document_id::text || '/attachments/' || a.id::text) FILTER(WHERE a.active AND d.deleted_at IS NULL) AS live
              FROM public.document_attachments a JOIN affected x ON x.memory_item_id=a.memory_item_id
              JOIN public.documents d ON d.id=a.document_id GROUP BY a.memory_item_id
         ) UPDATE public.memory_items m SET primary_url=l.first_uri,lock_version=m.lock_version+1 FROM locations l
           WHERE m.id=l.node AND m.deleted_at IS NULL AND NOT coalesce(m.primary_url=ANY(l.live),false)
             AND m.primary_url IS DISTINCT FROM l.first_uri",
    ).bind(document).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "reconcile active attachment locations without changing retained URIs", &error))?;
    Ok(())
}

async fn publish_attachment(
    tx: &mut Transaction<'_, Postgres>, db: &Settings, root: &Path, document: &str,
    owner: Owner, member: attachments::Metadata, active: &BTreeSet<String>,
) -> Result<(), String> {
    let current = if let Some(node) = &member.memory_item_id {
        query(
            "SELECT id::text, node_kind, source_managed, managed_source_kind, managed_source_ref, owner_agent_id, owner_user_id
             FROM public.memory_items WHERE id=$1::text::uuid AND deleted_at IS NULL FOR UPDATE",
        ).bind(node).fetch_optional(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "lock the existing Document attachment companion", &error))?
    } else { None };
    let node = if let Some(row) = current {
        let kind: &str = row.get("node_kind");
        let source: Option<&str> = row.get("managed_source_kind");
        let original = kind == "attachment" && source == Some("attachment") && row.get::<Option<&str>, _>("managed_source_ref") == Some(member.id.as_str());
        let previous = Owner { agent: row.get("owner_agent_id"), user: row.get("owner_user_id") };
        if !row.get::<bool, _>("source_managed") || !(original || previous == owner
            && matches!((kind, source), ("attachment", Some("attachment")) | ("file", Some("file_catalogue"))))
        {
            return Err("An attachment points to a different Memory owner or unrelated source".into());
        }
        row.get("id")
    } else {
        managed_node(tx, db, "attachment", &member.id, &member.name, owner, "{}").await?
    };
    let distinct_owner = query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM public.document_attachments a JOIN public.documents d ON d.id=a.document_id
           WHERE a.memory_item_id=$1::text::uuid AND a.document_id<>$2::text::uuid AND a.active AND d.deleted_at IS NULL
             AND (d.owner_agent_id,d.owner_user_id) IS DISTINCT FROM ($3::integer,$4::integer))",
    ).bind(&node).bind(document).bind(owner.agent).bind(owner.user).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "verify the ownership of a merged Document attachment companion", &error))?;
    if distinct_owner {
        return Err("The attachment companion is still active for a different Document owner".into());
    }
    let uri = format!("document://{document}/attachments/{}", member.id);
    let row = query("SELECT file_sha256 IS NULL AS needs_digest FROM public.memory_items WHERE id=$1::text::uuid AND deleted_at IS NULL FOR UPDATE")
        .bind(&node).fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "check the Document attachment companion fingerprint", &error))?
        .ok_or("The Document attachment refers to a retired Memory identity")?;
    let digest = if row.get("needs_digest") { Some(attachment_sha256(root, &member.id)?) } else { None };
    let size = i64::try_from(member.size_bytes).map_err(|_| "The Document attachment size is not representable")?;
    query(
        "WITH desired AS (
           SELECT id,CASE WHEN managed_source_ref=$2 THEN $3 ELSE title END AS title,
                CASE WHEN managed_source_ref=$2 THEN $6 ELSE file_media_type END AS media,
                CASE WHEN managed_source_ref=$2 THEN $7 ELSE file_size_bytes END AS size
           FROM public.memory_items WHERE id=$1::text::uuid
         ) UPDATE public.memory_items m SET title=d.title,owner_agent_id=$4,owner_user_id=$5,file_media_type=d.media,file_size_bytes=d.size,
            metadata=m.metadata - 'resource_media_type' - 'resource_size_bytes', file_sha256=coalesce($8,m.file_sha256),lock_version=m.lock_version+1
            FROM desired d WHERE m.id=d.id AND (m.title,m.owner_agent_id,m.owner_user_id,m.file_media_type,m.file_size_bytes,m.metadata,m.file_sha256)
             IS DISTINCT FROM (d.title,$4::integer,$5::integer,d.media,d.size,m.metadata-'resource_media_type'-'resource_size_bytes',coalesce($8,m.file_sha256))",
    ).bind(&node).bind(&member.id).bind(&member.name).bind(owner.agent).bind(owner.user).bind(&member.media_type)
        .bind(size).bind(digest.as_deref()).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "refresh attachment evidence without replacing its authored Memory body", &error))?;
    query("INSERT INTO public.memory_urls(id,memory_node_id,url) VALUES(pg_catalog.gen_random_uuid(),$1::text::uuid,$2)
           ON CONFLICT(memory_node_id,url) DO NOTHING")
        .bind(&node).bind(uri).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "retain the attachment's canonical Document URI", &error))?;
    let binding: Option<String> = query_scalar(
        "INSERT INTO public.document_attachments AS existing(id,document_id,memory_item_id,active)
         VALUES($1::text::uuid,$2::text::uuid,$3::text::uuid,$4) ON CONFLICT(id) DO UPDATE SET
         memory_item_id=excluded.memory_item_id,active=excluded.active
         WHERE existing.document_id=excluded.document_id AND (existing.memory_item_id,existing.active)
            IS DISTINCT FROM (excluded.memory_item_id,excluded.active) RETURNING document_id::text",
    ).bind(&member.id).bind(document).bind(&node).bind(active.contains(&member.id)).fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "link the attachment companion to its owning Document manifest", &error))?;
    if binding.is_none() {
        let current = query_scalar::<_, String>("SELECT document_id::text FROM public.document_attachments WHERE id=$1::text::uuid")
            .bind(&member.id).fetch_optional(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "verify the locked attachment identity belongs to its Document", &error))?;
        if current.as_deref() != Some(document) {
            return Err("An attachment identity already belongs to a different Document".into());
        }
    }
    stage_fingerprint(tx, db, &node).await?;
    Ok(())
}

async fn document_edges(tx: &mut Transaction<'_, Postgres>, db: &Settings, document: &str) -> Result<(), String> {
    let rows = query(
        "SELECT memory_item_id::text,'has_attachment' AS relation FROM public.document_attachments
         WHERE document_id=$1::text::uuid AND active AND memory_item_id IS NOT NULL
         UNION ALL SELECT t.memory_item_id::text,'in_folder' FROM public.document_tag_assignments a
         JOIN public.document_tags t ON t.id=a.tag_id AND t.deleted_at IS NULL
         WHERE a.document_id=$1::text::uuid AND t.memory_item_id IS NOT NULL",
    ).bind(document).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "read authoritative attachment and folder membership", &error))?;
    let mut desired: Edges = rows.into_iter().map(|row| (
        row.get("memory_item_id"), if row.get::<&str, _>("relation") == "has_attachment" { "has_attachment" } else { "in_folder" },
    )).collect();
    for (target, attachment) in document_references(tx, db, document).await? {
        let target: Option<String> = query_scalar(
            "SELECT CASE WHEN $2::text IS NULL THEN m.id ELSE a.memory_item_id END::text FROM public.memory_items m
             LEFT JOIN public.document_attachments a ON a.document_id=m.id AND a.id=$2::text::uuid AND a.active
             WHERE m.id=$1::text::uuid AND m.node_kind='document' AND m.deleted_at IS NULL
             AND ($2::text IS NULL OR a.memory_item_id IS NOT NULL)",
        ).bind(target).bind(attachment.as_deref()).fetch_optional(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "resolve an explicit Document structural reference", &error))?;
        if let Some(target) = target { desired.insert((target, if attachment.is_some() { "uses_attachment" } else { "references" })); }
    }
    replace_edges(tx, db, document, desired).await
}

async fn replace_edges(tx: &mut Transaction<'_, Postgres>, db: &Settings, source: &str, desired: Edges) -> Result<(), String> {
    let (targets, relations): (Vec<_>, Vec<_>) = desired.into_iter().filter(|(id, _)| id != source).unzip();
    query(
        "UPDATE public.memory_links edge SET deleted_at=pg_catalog.now(),deleted_by=NULL
          WHERE edge.source_item_id=$1::text::uuid AND edge.deleted_at IS NULL AND edge.projection_key='memory.document_structure'
            AND edge.relation_type IN ('references','has_attachment','uses_attachment','in_folder','parent_of')
            AND NOT EXISTS(SELECT 1 FROM unnest($2::text[],$3::text[]) desired(id,relation)
                           WHERE edge.target_item_id=desired.id::uuid AND edge.relation_type=desired.relation)",
    ).bind(source).bind(&targets).bind(&relations).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "retire only obsolete Document-owned structural edges", &error))?;
    query(
        "INSERT INTO public.memory_links AS edge(id,source_item_id,target_item_id,relation_type,projection_key,projection_version,metadata)
         SELECT pg_catalog.gen_random_uuid(),$1::text::uuid,desired.id::uuid,desired.relation,
               'memory.document_structure',1,'{\"source\":\"document_structure\"}'::jsonb
         FROM unnest($2::text[],$3::text[]) desired(id,relation)
         ON CONFLICT(source_item_id,target_item_id,relation_type) DO UPDATE SET deleted_at=NULL,deleted_by=NULL,updated_at=pg_catalog.now()
         WHERE edge.projection_key='memory.document_structure' AND edge.deleted_at IS NOT NULL",
    ).bind(source).bind(&targets).bind(&relations).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "install or revive only Document-owned structural edges", &error))?;
    Ok(())
}
