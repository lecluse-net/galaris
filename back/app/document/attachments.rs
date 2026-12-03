//! Live Document attachment authority. Managed storage never grants access.

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use galaris_storage::managed_read::{self, RegisteredFile};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy)]
pub enum Reader {
    Human(i32),
    /// The caller already proved the human manages this live Agent.
    ManagedAgent(i32),
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
pub struct Metadata {
    pub id: String,
    pub name: String,
    pub media_type: String,
    pub size_bytes: u64,
    pub created_at: String,
    #[serde(default)]
    pub memory_item_id: Option<String>,
}

#[derive(PartialEq, Eq)]
pub struct Attachment {
    pub metadata: Metadata,
    pub file: RegisteredFile,
}

pub enum Read {
    Found(Attachment),
    DocumentNotFound,
    Forbidden,
    AttachmentNotFound,
}

pub enum List {
    Found(Vec<Metadata>),
    DocumentNotFound,
    Forbidden,
}

/// Data and Process compatibility routes have different owners and are not
/// admitted through the Document read policy.
pub(super) async fn permitted(
    db: &mut PgConnection,
    subject: Reader,
    document: &str,
    write: bool,
) -> Result<Option<bool>, Error> {
    let (user, agent) = match subject {
        Reader::Human(user) => (Some(user), None),
        Reader::ManagedAgent(agent) => (None, Some(agent)),
    };
    query_scalar(
        "SELECT coalesce((NOT $4 OR NOT d.read_only) AND
              CASE WHEN $2::int IS NOT NULL THEN
                   EXISTS (SELECT FROM public.users u WHERE u.id = $2 AND u.is_active)
               AND (d.owner_user_id = $2 OR s.global_access >= CASE WHEN $4 THEN 2 ELSE 1 END
                    OR EXISTS (SELECT FROM public.share_grants g WHERE g.share_id = d.share_id AND g.user_id = $2 AND (NOT $4 OR g.can_write))
                    OR EXISTS (
                        SELECT FROM public.team_users m
                        JOIN public.agent_groups t ON t.id = m.team_id AND t.deleted_at IS NULL
                        WHERE m.user_id = $2 AND (
                            EXISTS (SELECT FROM public.share_grants g WHERE g.share_id = d.share_id AND g.team_id = t.id AND (NOT $4 OR g.can_write))
                            OR (s.group_access >= CASE WHEN $4 THEN 2 ELSE 1 END AND (
                               EXISTS (SELECT FROM public.team_users owner WHERE owner.team_id = t.id AND owner.user_id = d.owner_user_id)
                               OR EXISTS (SELECT FROM public.agent_teams owner WHERE owner.team_id = t.id AND owner.agent_id = d.owner_agent_id)
                            ))
                        )
                    ))
              ELSE
                   EXISTS (SELECT FROM public.agents a WHERE a.id = $3 AND a.deleted_at IS NULL)
               AND (d.owner_agent_id = $3 OR s.global_access >= CASE WHEN $4 THEN 2 ELSE 1 END
                    OR EXISTS (SELECT FROM public.share_grants g WHERE g.share_id = d.share_id AND g.agent_id = $3 AND (NOT $4 OR g.can_write))
                    OR EXISTS (
                        SELECT FROM public.agent_teams m
                        JOIN public.agent_groups t ON t.id = m.team_id AND t.deleted_at IS NULL
                        WHERE m.agent_id = $3 AND (
                            EXISTS (SELECT FROM public.share_grants g WHERE g.share_id = d.share_id AND g.team_id = t.id AND (NOT $4 OR g.can_write))
                            OR (s.group_access >= CASE WHEN $4 THEN 2 ELSE 1 END AND (
                               EXISTS (SELECT FROM public.team_users owner WHERE owner.team_id = t.id AND owner.user_id = d.owner_user_id)
                               OR EXISTS (SELECT FROM public.agent_teams owner WHERE owner.team_id = t.id AND owner.agent_id = d.owner_agent_id)
                            ))
                        )
                    ))
              END, false)
         FROM public.documents d
         JOIN public.share_configs s ON s.id = d.share_id AND s.resource_kind = 'document' AND s.deleted_at IS NULL
         WHERE d.id = $1::text::uuid AND d.deleted_at IS NULL
           AND d.document_format NOT IN ('data', 'dataset', 'process')
           AND NOT EXISTS (SELECT FROM public.dataset_aliases a WHERE a.legacy_document_id = d.id)",
    )
    .bind(document)
    .bind(user)
    .bind(agent)
    .bind(write)
    .fetch_optional(db)
    .await
}

/// Project the active manifest for an authorized Document. A missing physical
/// file does not erase the entry, and a retained companion is not membership.
pub async fn list(db: &mut PgConnection, subject: Reader, document: &str) -> Result<List, Error> {
    match permitted(db, subject, document, false).await? {
        None => return Ok(List::DocumentNotFound),
        Some(false) => return Ok(List::Forbidden),
        Some(true) => (),
    }
    let mut entries = manifest(db, document, false).await?;
    let ids: Vec<_> = entries.iter().map(|entry| entry.id.clone()).collect();
    let names = managed_read::registered_names(db, &ids).await?;
    for entry in &mut entries {
        if let Some(name) = names.get(&entry.id) {
            entry.name.clone_from(name);
        }
    }
    Ok(List::Found(entries))
}

/// Read the manifest rather than the mutable companion projection. The caller
/// already owns the authorized snapshot or transaction for this Document.
pub async fn manifest(
    db: &mut PgConnection,
    document: &str,
    retained: bool,
) -> Result<Vec<Metadata>, Error> {
    let rows = query(
        r"WITH manifest AS (
            SELECT d.id AS document_id, member.metadata, member.ordinal,
                   regexp_replace(member.metadata->>'id', '^urn:uuid:', '') AS native_id,
                   member.metadata->>'created_at' AS created_at
            FROM public.documents d
            CROSS JOIN LATERAL jsonb_array_elements(CASE
                WHEN jsonb_typeof(coalesce(d.metadata->'document_attachments', '[]'::jsonb)) = 'array'
                THEN coalesce(d.metadata->'document_attachments', '[]'::jsonb) ||
                     CASE WHEN $2 AND jsonb_typeof(d.metadata->'retained_document_attachments') = 'array'
                          THEN d.metadata->'retained_document_attachments' ELSE '[]'::jsonb END
                ELSE '[]'::jsonb END)
                WITH ORDINALITY AS member(metadata, ordinal)
            WHERE d.id = $1::text::uuid
        ), valid AS (
            SELECT *,
                CASE WHEN pg_input_is_valid(native_id, 'uuid') THEN native_id::uuid END AS id,
                CASE WHEN created_at ~ '^\d{4}-\d{2}-\d{2}[Tt ]\d{2}:\d{2}(:\d{2}(\.\d+)?)?([Zz]|[+-]\d{2}:?\d{2})?$'
                          AND pg_input_is_valid(created_at, 'timestamp with time zone')
                     THEN created_at::timestamptz END AS instant
            FROM manifest
        )
        SELECT v.metadata, v.id::text, companion.memory_item_id::text AS memory_item_id
        FROM valid v
        LEFT JOIN public.document_attachments companion
          ON companion.id = v.id AND companion.document_id = v.document_id
        WHERE v.id IS NOT NULL AND v.instant IS NOT NULL
        ORDER BY v.instant, v.id, v.ordinal",
    )
    .bind(document)
    .bind(retained)
    .fetch_all(&mut *db)
    .await?;
    let mut entries = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(mut entry) =
            serde_json::from_value::<Metadata>(row.try_get::<Value, _>("metadata")?)
        else {
            continue;
        };
        entry.id = row.try_get("id")?;
        entry.memory_item_id = row.try_get("memory_item_id")?;
        entries.push(entry);
    }
    Ok(entries)
}

/// Authorize and resolve bytes on the caller's single live SQL snapshot.
pub async fn resolve(
    db: &mut PgConnection,
    subject: Reader,
    document: &str,
    attachment: &str,
) -> Result<Read, Error> {
    match permitted(db, subject, document, false).await? {
        None => return Ok(Read::DocumentNotFound),
        Some(false) => return Ok(Read::Forbidden),
        Some(true) => (),
    }

    // The Document’s manifest owns membership, including attachments retained
    // by earlier revisions. A storage UUID or companion pointer is not a grant.
    let row = query(
        "SELECT member.metadata, companion.memory_item_id::text AS memory_item_id
         FROM public.documents d
         CROSS JOIN LATERAL jsonb_array_elements(CASE
           WHEN jsonb_typeof(coalesce(d.metadata->'document_attachments', '[]'::jsonb)) = 'array'
           THEN coalesce(d.metadata->'document_attachments', '[]'::jsonb)
              || CASE WHEN jsonb_typeof(d.metadata->'retained_document_attachments') = 'array'
                      THEN d.metadata->'retained_document_attachments' ELSE '[]'::jsonb END
           ELSE '[]'::jsonb END) WITH ORDINALITY AS member(metadata, ordinal)
         LEFT JOIN public.document_attachments companion
           ON companion.id = $2::text::uuid AND companion.document_id = d.id
         WHERE d.id = $1::text::uuid AND member.metadata->>'id' = $2
         ORDER BY member.ordinal LIMIT 1",
    )
    .bind(document)
    .bind(attachment)
    .fetch_optional(&mut *db)
    .await?;
    let Some(row) = row else {
        return Ok(Read::AttachmentNotFound);
    };
    let Ok(mut metadata) = serde_json::from_value::<Metadata>(row.try_get::<Value, _>("metadata")?)
    else {
        return Ok(Read::AttachmentNotFound);
    };
    metadata.memory_item_id = row.try_get("memory_item_id")?;
    let Some(file) = managed_read::registered(db, &metadata.id).await? else {
        return Ok(Read::AttachmentNotFound);
    };
    metadata.name = file.name.clone();
    Ok(Read::Found(Attachment { metadata, file }))
}

/// Pin a human-owned Document and its direct grant to the receiving Agent.
/// The application has already proved both subjects and the human's functional
/// privilege. The caller must keep this write transaction open through its
/// own admission or publication fence.
pub async fn resolve_owned_share(
    db: &mut PgConnection, user: i32, agent: i32, document: &str, attachment: &str,
) -> Result<Option<Attachment>, Error> {
    let share: Option<String> = query_scalar(
        "SELECT s.id::text FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
         WHERE d.id=$1::text::uuid AND d.owner_user_id=$2 AND d.deleted_at IS NULL
           AND s.deleted_at IS NULL AND s.resource_kind='document' FOR SHARE OF d,s",
    ).bind(document).bind(user).fetch_optional(&mut *db).await?;
    let Some(share) = share else { return Ok(None); };
    if query_scalar::<_, bool>(
        "SELECT true FROM public.share_grants WHERE share_id=$1::text::uuid AND agent_id=$2 FOR SHARE",
    ).bind(share).bind(agent).fetch_optional(&mut *db).await?.is_none()
        || !managed_read::lock_registered(db, attachment).await?
    {
        return Ok(None);
    }
    let human = resolve(db, Reader::Human(user), document, attachment).await?;
    let recipient = resolve(db, Reader::ManagedAgent(agent), document, attachment).await?;
    let (Read::Found(human), Read::Found(recipient)) = (human, recipient) else { return Ok(None); };
    Ok((human == recipient).then_some(recipient))
}
