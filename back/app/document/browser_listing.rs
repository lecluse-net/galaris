//! Live Document and folder projection for the File Share browser.

use galaris_database::{Error, PgConnection, query_scalar};
use serde::Deserialize;
use serde_json::Value;

use crate::attachments::{self, Reader};

pub enum Collection<'a> {
    Root,
    Folders,
    Folder(&'a str),
    /// Historical file_list on an exact Document used the Agent's lexical
    /// listing. It does not turn the Document itself into a collection.
    LegacyLeaf,
}

#[derive(Deserialize)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    pub media_type: String,
    pub document_format: Option<String>,
    pub format_version: Option<i32>,
    pub size: Option<i64>,
    pub revision: Option<i32>,
    pub checksum: Option<String>,
    pub updated_at: Option<String>,
    pub temporal: Option<Value>,
    pub can_write: bool,
    pub agent_attachments: bool,
}

#[derive(Deserialize)]
pub struct Ancestor {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
}

#[derive(Deserialize)]
pub struct Page {
    pub available: bool,
    pub items: Vec<Item>,
    pub ancestors: Vec<Ancestor>,
    pub more: bool,
}

/// A bounded page in one consistent live ACL/count/breadcrumb query. The
/// optional human is the management browser's actor, not an Agent grant.
pub async fn page(
    db: &mut PgConnection,
    collection: Collection<'_>,
    human: Option<i32>,
    agent: i32,
    offset: i64,
    limit: i64,
) -> Result<Page, Error> {
    let (folder, navigation, leaf) = match collection {
        Collection::Root => (None, true, false),
        Collection::Folders => (None, false, false),
        Collection::Folder(id) => (Some(id), true, false),
        Collection::LegacyLeaf => (None, false, true),
    };
    let result: Value = query_scalar(BROWSE)
        .bind(human)
        .bind(agent)
        .bind(folder)
        .bind(navigation)
        .bind(leaf)
        .bind(offset)
        .bind(limit)
        .fetch_one(db)
        .await?;
    serde_json::from_value(result).map_err(|error| Error::Protocol(error.to_string()))
}

pub async fn attachment_page(
    db: &mut PgConnection,
    agent: i32,
    document: &str,
) -> Result<Option<(Vec<attachments::Metadata>, bool)>, Error> {
    let subject = Reader::ManagedAgent(agent);
    match attachments::list(db, subject, document).await? {
        attachments::List::Found(entries) => {
            let can_write =
                attachments::permitted(db, subject, document, true).await? == Some(true);
            Ok(Some((entries, can_write)))
        }
        attachments::List::DocumentNotFound | attachments::List::Forbidden => Ok(None),
    }
}

/// Aliases and historical Dataset/Process resources still belong to separate
/// providers. Never reinterpret one as a Document attachment or leaf.
pub async fn compatibility_identity(db: &mut PgConnection, document: &str) -> Result<bool, Error> {
    query_scalar("SELECT EXISTS (SELECT FROM public.dataset_aliases WHERE legacy_document_id=$1::text::uuid)
        OR EXISTS (SELECT FROM public.documents WHERE id=$1::text::uuid AND document_format IN ('data','dataset','process'))")
        .bind(document).fetch_one(db).await
}

const BROWSE: &str = r#"
WITH RECURSIVE
    settings AS (
        SELECT $1::integer AS human, $2::integer AS agent, $3::text::uuid AS folder,
               $4::boolean AS navigation, $5::boolean AS leaf
    ),
    principals AS (
        SELECT false AS agent_for_attachment, CASE WHEN NOT leaf THEN human END AS human,
               CASE WHEN leaf OR human IS NULL THEN agent END AS agent FROM settings
        UNION ALL SELECT true, NULL, agent FROM settings WHERE navigation AND human IS NOT NULL
    ),
    teams AS (
        SELECT p.agent_for_attachment, t.id
        FROM principals p
        JOIN public.agent_groups t ON t.deleted_at IS NULL
        WHERE EXISTS (SELECT FROM public.team_users u WHERE u.team_id=t.id AND u.user_id=p.human)
           OR EXISTS (SELECT FROM public.agent_teams a WHERE a.team_id=t.id AND a.agent_id=p.agent)
    ),
    documents AS (
        SELECT d.id, d.owner_agent_id, d.owner_user_id, d.share_id, d.read_only, d.title, d.media_type,
               d.document_format, d.format_version, d.size_bytes, d.revision, d.content_hash,
               d.updated_at, d.temporal,
               EXISTS (SELECT FROM jsonb_array_elements(CASE
                    WHEN jsonb_typeof(d.metadata->'document_attachments')='array'
                    THEN d.metadata->'document_attachments' ELSE '[]'::jsonb END) member
                    JOIN public.files f ON f.deleted_at IS NULL AND f.id=CASE
                        WHEN pg_input_is_valid(member->>'id','uuid') THEN (member->>'id')::uuid END
               ) AS has_attachments
        FROM public.documents d
        WHERE d.deleted_at IS NULL AND d.document_format NOT IN ('dataset','process')
    ),
    folders AS (
        SELECT t.id, t.user_id, t.parent_id, t.name, t.icon, t.share_id
        FROM public.document_tags t, settings s WHERE t.deleted_at IS NULL AND NOT s.leaf
    ),
    objects AS (
        SELECT id, owner_agent_id, owner_user_id, share_id, false AS folder FROM documents
        UNION ALL SELECT id, NULL, user_id, share_id, true FROM folders
    ),
    rights AS (
        SELECT o.id, o.folder, p.agent_for_attachment,
            greatest(
                CASE WHEN o.owner_agent_id=p.agent OR o.owner_user_id=p.human THEN 2 ELSE 0 END,
                s.global_access,
                CASE WHEN EXISTS (
                    SELECT FROM teams t WHERE t.agent_for_attachment=p.agent_for_attachment AND (
                        EXISTS (SELECT FROM public.agent_teams a WHERE a.team_id=t.id AND a.agent_id=o.owner_agent_id)
                        OR EXISTS (SELECT FROM public.team_users u WHERE u.team_id=t.id AND u.user_id=o.owner_user_id)
                    )
                ) THEN s.group_access ELSE 0 END,
                (SELECT max(CASE WHEN g.can_write THEN 2 ELSE 1 END) FROM public.share_grants g
                 WHERE g.share_id=s.id AND (g.user_id=p.human OR g.agent_id=p.agent
                       OR EXISTS (SELECT FROM teams t WHERE t.agent_for_attachment=p.agent_for_attachment AND t.id=g.team_id)))
            ) AS access
        FROM objects o CROSS JOIN principals p
        LEFT JOIN public.share_configs s ON s.id=o.share_id AND s.resource_kind='document' AND s.deleted_at IS NULL
        WHERE NOT p.agent_for_attachment OR NOT o.folder
    ),
    readable_documents AS (
        SELECT d.*, r.access=2 AND NOT d.read_only AS can_write
        FROM documents d JOIN rights r ON r.id=d.id AND NOT r.folder AND NOT r.agent_for_attachment AND r.access>0
    ),
    document_ancestors(id,user_id) AS (
        (SELECT a.document_id, t.user_id FROM public.document_tag_assignments a
         JOIN readable_documents d ON d.id=a.document_id JOIN folders t ON t.id=a.tag_id
         UNION SELECT n.document_id, n.user_id FROM public.document_nesting n
         JOIN readable_documents d ON d.id=n.document_id)
        UNION SELECT n.parent_document_id, n.user_id FROM public.document_nesting n
          JOIN document_ancestors d ON d.id=n.document_id AND d.user_id=n.user_id
    ),
    reachable_folders(id,parent_id,user_id) AS (
        SELECT t.id,t.parent_id,t.user_id FROM folders t
          JOIN public.document_tag_assignments a ON a.tag_id=t.id
          JOIN document_ancestors d ON d.id=a.document_id AND d.user_id=t.user_id
        UNION
        SELECT t.id,t.parent_id,t.user_id FROM folders t JOIN reachable_folders f
          ON t.id=f.parent_id AND t.user_id=f.user_id
    ),
    folder_rights AS (
        SELECT t.*, r.access>0 OR nav.id IS NOT NULL AS readable, nav.id IS NOT NULL AS navigable
        FROM folders t JOIN rights r ON r.id=t.id AND r.folder AND NOT r.agent_for_attachment
        LEFT JOIN reachable_folders nav ON nav.id=t.id
    ),
    selected_folder AS (
        SELECT f.* FROM folder_rights f, settings s WHERE f.id=s.folder AND f.readable
    ),
    placement_documents(id,user_id) AS (
        SELECT a.document_id,t.user_id FROM public.document_tag_assignments a
        JOIN folder_rights t ON t.id=a.tag_id CROSS JOIN settings s
        WHERE t.id=(SELECT id FROM selected_folder) OR (s.folder IS NULL AND s.navigation AND t.navigable)
        UNION
        SELECT n.document_id,n.user_id FROM public.document_nesting n
          JOIN placement_documents p ON p.id=n.parent_document_id AND p.user_id=n.user_id
    ),
    lineage(id,parent_id,user_id,name,icon,path,depth) AS (
        SELECT f.id,f.parent_id,f.user_id,f.name,f.icon,ARRAY[f.id],0 FROM selected_folder f
        UNION ALL SELECT f.id,f.parent_id,f.user_id,f.name,f.icon,l.path||f.id,l.depth+1
          FROM folder_rights f JOIN lineage l ON f.id=l.parent_id AND f.user_id=l.user_id
          WHERE f.readable AND NOT f.id=ANY(l.path)
    ),
    entries AS (
        SELECT t.id,t.name,t.icon,'inode/directory' AS media_type,NULL::text AS document_format,NULL::integer AS format_version,
            NULL::bigint AS size,NULL::integer AS revision,NULL::text AS checksum,NULL::text AS updated_at,
            NULL::jsonb AS temporal,false AS can_write,false AS agent_attachments
        FROM folder_rights t,settings s
        WHERE (CASE WHEN s.navigation THEN t.navigable ELSE t.readable END)
          AND (CASE WHEN s.folder IS NOT NULL THEN t.parent_id=(SELECT id FROM selected_folder) AND t.user_id=(SELECT user_id FROM selected_folder)
                    WHEN s.navigation THEN NOT EXISTS (SELECT FROM folder_rights parent WHERE parent.id=t.parent_id AND parent.navigable)
                    ELSE true END)
        UNION ALL
        SELECT d.id,d.title,NULL,d.media_type,d.document_format,d.format_version,d.size_bytes,d.revision,d.content_hash,
            CASE WHEN d.updated_at IS NOT NULL THEN to_char(d.updated_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS') ||
                CASE WHEN to_char(d.updated_at AT TIME ZONE 'UTC','US')='000000' THEN ''
                     ELSE '.' || to_char(d.updated_at AT TIME ZONE 'UTC','US') END || '+00:00' END,
            d.temporal,d.can_write,
            s.navigation AND d.has_attachments AND d.document_format <> 'data' AND (
                s.human IS NULL OR EXISTS (SELECT FROM rights a WHERE a.id=d.id AND NOT a.folder AND a.agent_for_attachment AND a.access>0)
            )
        FROM readable_documents d, settings s
        WHERE s.leaf OR (s.navigation AND (CASE WHEN s.folder IS NULL
                    THEN NOT EXISTS (SELECT FROM placement_documents p WHERE p.id=d.id)
                    ELSE EXISTS (SELECT FROM placement_documents p WHERE p.id=d.id) END))
    ),
    page AS (
        SELECT * FROM entries ORDER BY (document_format IS NULL) DESC, lower(name), id OFFSET $6::bigint LIMIT ($7::bigint+1)
    )
SELECT jsonb_build_object(
    'available', (SELECT folder IS NULL FROM settings) OR EXISTS (SELECT FROM selected_folder),
    'items', coalesce((SELECT jsonb_agg(to_jsonb(item) ORDER BY (document_format IS NULL) DESC, lower(name), id)
        FROM (SELECT * FROM page ORDER BY (document_format IS NULL) DESC, lower(name),id LIMIT $7::bigint) item),'[]'::jsonb),
    'ancestors', coalesce((SELECT jsonb_agg(jsonb_build_object('id',id,'name',name,'icon',icon) ORDER BY depth DESC) FROM lineage),'[]'::jsonb),
    'more', (SELECT count(*) FROM page)>$7::bigint)
"#;
