//! Transfer preserved Dataset identities into the expanded Document schema.

use galaris_database::{PgRow, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, NativeAction, sql_diagnostic};
use sha1::{Digest, Sha1};

use crate::dbadmin::relation_exists;
use crate::typed_sources::{PLACEMENTS, TRANSFERS, TRIGGERS, TypedSources};

const STATE: &str = "galaris_migration.typed_document_state";
const URL_NAMESPACE: [u8; 16] = 0x6ba7b811_9dad_11d1_80b4_00c04fd430c8u128.to_be_bytes();

pub(crate) struct TypedDocuments;

impl NativeAction for TypedDocuments {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.document.typed_documents",
            phase: "after_expand",
            checksum: "typed-documents-canonical-format-column-v3",
            compatible_checksums: &[
                "typed-documents-and-personal-classification-v1",
                "transfer-expanded-typed-documents-and-personal-classification-v2",
            ],
            required: true,
            requires_schema: &[
                "documents.document_format", "documents.storage_kind", "documents.summary_generated",
                "datasets.summary_content", "datasets.summary_generated", "datasets.summary_pending",
                "datasets.summary_source_text",
            ],
            when_any: TRIGGERS,
        }
    }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        if !TypedSources.satisfied(tx, database).await? || !relation_exists(tx, database, STATE).await? {
            return Ok(false);
        }
        if !classified(tx, database).await? {
            return Ok(false);
        }
        query_scalar(&format!(
            "SELECT NOT (EXISTS(SELECT 1 FROM public.documents WHERE document_format IN ('html','form'))
                OR EXISTS(SELECT 1 FROM public.datasets s
                    WHERE NOT EXISTS(SELECT 1 FROM {TRANSFERS} t WHERE t.identity=s.id))
                OR EXISTS(SELECT 1 FROM {TRANSFERS} WHERE NOT finalized))",
        )).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify completed typed Document transfer", &error))
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, previously_completed: bool,
    ) -> Result<(), String> {
        if !relation_exists(tx, database, TRANSFERS).await? {
            TypedSources.apply(tx, database, previously_completed).await?;
        }
        transfer(tx, database).await?;
        for (stage, statement) in [
            ("normalize historical HTML and Form formats",
             "UPDATE public.documents SET document_format='text' WHERE document_format IN ('html','form')"),
            ("finalize typed Document content and summary metadata",
             "UPDATE public.documents d SET document_format='data',creation_key=s.creation_key,
                 summary_media_type='text/plain',summary_resource_id=md5('summary:' || d.id::text)::uuid::text,
                 summary_size_bytes=octet_length(coalesce(d.summary_content,'')),
                 summary_content_hash=encode(sha256(convert_to(coalesce(d.summary_content,''),'UTF8')),'hex'),
                 creation_fingerprint=s.creation_fingerprint
              FROM public.datasets s JOIN galaris_migration.typed_document_transfers t ON t.identity=s.id
              WHERE d.id=s.id AND NOT t.finalized"),
            ("restore typed Document revision authors",
             "UPDATE public.document_revisions d SET author_user_id=s.author_user_id
              FROM public.dataset_revisions s JOIN galaris_migration.typed_document_transfers t ON t.identity=s.dataset_id
              WHERE d.document_id=s.dataset_id AND d.revision=s.revision AND NOT t.finalized"),
        ] {
            execute(tx, database, stage, statement).await?;
        }
        if !classified(tx, database).await? {
            classification(tx, database).await?;
            execute(tx, database, "commit typed Document classification marker",
                    "UPDATE galaris_migration.typed_document_state SET classified=true").await?;
        }
        execute(tx, database, "complete typed Document identity markers",
                "UPDATE galaris_migration.typed_document_transfers SET finalized=true WHERE NOT finalized").await
    }
}

async fn execute(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, stage: &str, statement: &str,
) -> Result<(), String> {
    query(statement).execute(&mut **tx).await.map(|_| ())
        .map_err(|error| sql_diagnostic(database, stage, &error))
}

async fn classified(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
    let value = query_scalar::<_, bool>("SELECT classified FROM galaris_migration.typed_document_state")
        .fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read typed Document classification marker", &error))?;
    Ok(value.unwrap_or(false))
}

async fn transfer(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<(), String> {
    let mut cursor: Option<String> = None;
    loop {
        let rows = query_scalar::<_, String>(&format!(
            "SELECT id::text FROM public.datasets d WHERE ($1::text IS NULL OR id>$1::text::uuid)
              AND NOT EXISTS(SELECT 1 FROM {TRANSFERS} t WHERE t.identity=d.id) ORDER BY d.id LIMIT 100",
        )).bind(cursor.as_deref()).fetch_all(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "read typed Dataset transfer batch", &error))?;
        if rows.is_empty() {
            return Ok(());
        }
        for identity in &rows {
            transfer_identity(tx, database, identity).await?;
        }
        cursor = rows.into_iter().last();
    }
}

async fn transfer_identity(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, identity: &str,
) -> Result<(), String> {
    let collision = query_scalar::<_, bool>(
        "SELECT document_format NOT IN ('dataset','data') FROM public.documents WHERE id=$1::text::uuid",
    ).bind(identity).fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "inspect typed Dataset identity collision", &error))?;
    if collision == Some(true) {
        return Err("Dataset transfer conflicts with an unrelated Document identity".into());
    }
    let share_namespace = uuid5(URL_NAMESPACE, &format!("galaris:typed-document:{identity}"));
    let share = display_uuid(share_namespace);
    query(
        "INSERT INTO public.share_configs(id,resource_kind,global_access,group_access,revision)
         SELECT $2::text::uuid,'document',s.global_access,s.group_access,s.revision
         FROM public.datasets d JOIN public.share_configs s ON s.id=d.share_id WHERE d.id=$1::text::uuid
         ON CONFLICT DO NOTHING",
    ).bind(identity).bind(&share).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "preserve typed Dataset share policy", &error))?;
    let grants = query(
        "SELECT agent_id,user_id,team_id,can_write FROM public.share_grants
         WHERE share_id=(SELECT share_id FROM public.datasets WHERE id=$1::text::uuid)",
    ).bind(identity).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read typed Dataset share grants", &error))?;
    for grant in grants {
        let (agent, user, team, can_write) = grant_fields(&grant)
            .map_err(|error| sql_diagnostic(database, "decode typed Dataset share grant", &error))?;
        let key = [("agent_id", agent), ("user_id", user), ("team_id", team)].into_iter()
            .find_map(|(kind, id)| id.map(|id| format!("{kind}:{id}")))
            .ok_or("Dataset transfer found a share grant without a principal")?;
        query(
            "INSERT INTO public.share_grants(id,share_id,agent_id,user_id,team_id,can_write)
             VALUES($1::text::uuid,$2::text::uuid,$3,$4,$5,$6) ON CONFLICT DO NOTHING",
        ).bind(display_uuid(uuid5(share_namespace, &key))).bind(&share)
            .bind(agent).bind(user).bind(team).bind(can_write).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "preserve typed Dataset share grant", &error))?;
    }
    query(COPY_DOCUMENT).bind(identity).bind(&share).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "copy typed Dataset content", &error))?;
    query(COPY_REVISIONS).bind(identity).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "copy typed Dataset revision history", &error))?;
    let invalid = query_scalar::<_, bool>(VERIFY_IDENTITY).bind(identity).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "verify typed Dataset content and revisions", &error))?;
    if invalid {
        return Err("Dataset content or revision transfer verification failed".into());
    }
    query("INSERT INTO galaris_migration.typed_document_transfers(identity) VALUES($1::text::uuid)")
        .bind(identity).execute(&mut **tx).await.map(|_| ())
        .map_err(|error| sql_diagnostic(database, "record transferred typed Dataset identity", &error))
}

type GrantFields = (Option<i32>, Option<i32>, Option<i32>, bool);

fn grant_fields(row: &PgRow) -> Result<GrantFields, galaris_database::Error> {
    Ok((row.try_get("agent_id")?, row.try_get("user_id")?, row.try_get("team_id")?, row.try_get("can_write")?))
}

const COPY_DOCUMENT: &str = "INSERT INTO public.documents(id,title,owner_agent_id,owner_user_id,topic_id,
    provider_code,resource_id,content,revision,lock_version,document_format,content_type,media_type,
    content_hash,size_bytes,keywords,metadata,read_only,visibility,share_id,share_kind,summary_content,
    summary_generated,summary_pending,summary_source_text,search_text,
    created_at,created_by,updated_at,updated_by,deleted_at,deleted_by)
    SELECT id,title,owner_agent_id,owner_user_id,topic_id,'native',id::text,content,revision,lock_version,
    'dataset','text','application/json',encode(sha256(convert_to(content,'UTF8')),'hex'),octet_length(content),
    keywords,metadata,read_only,CASE WHEN EXISTS(SELECT 1 FROM public.share_configs cfg WHERE cfg.id=$2::text::uuid
        AND (cfg.global_access>0 OR cfg.group_access>0)) OR EXISTS(SELECT 1 FROM public.share_grants WHERE share_id=$2::text::uuid)
        THEN 'shared' ELSE 'private' END,$2::text::uuid,'document',summary_content,summary_generated,summary_pending,
    summary_source_text,content,created_at,created_by,updated_at,updated_by,deleted_at,deleted_by FROM public.datasets WHERE id=$1::text::uuid
    ON CONFLICT(id) DO UPDATE SET title=excluded.title,owner_agent_id=excluded.owner_agent_id,
    owner_user_id=excluded.owner_user_id,topic_id=excluded.topic_id,provider_code='native',resource_id=excluded.resource_id,
    content=excluded.content,revision=excluded.revision,lock_version=excluded.lock_version,document_format='dataset',
    content_type='text',media_type='application/json',content_profile_version=NULL,
    content_hash=excluded.content_hash,size_bytes=excluded.size_bytes,keywords=excluded.keywords,
    metadata=excluded.metadata,read_only=excluded.read_only,visibility=excluded.visibility,share_id=excluded.share_id,share_kind='document',
    summary_content=excluded.summary_content,summary_generated=excluded.summary_generated,summary_pending=excluded.summary_pending,
    summary_source_text=excluded.summary_source_text,search_text=excluded.search_text,created_at=excluded.created_at,
    created_by=excluded.created_by,updated_at=excluded.updated_at,updated_by=excluded.updated_by,
    deleted_at=excluded.deleted_at,deleted_by=excluded.deleted_by";

const COPY_REVISIONS: &str = "INSERT INTO public.document_revisions(id,document_id,revision,provider_code,resource_id,content,
    content_hash,content_type,media_type,title,metadata,author_agent_id,created_at,document_content_version)
    SELECT r.id,r.dataset_id,r.revision,'native',r.id::text,r.content,
    encode(sha256(convert_to(r.content,'UTF8')),'hex'),'text','application/json',d.title,'{}',r.author_agent_id,r.created_at,true
    FROM public.dataset_revisions r JOIN public.datasets d ON d.id=r.dataset_id WHERE d.id=$1::text::uuid
    ON CONFLICT(document_id,revision) DO UPDATE SET content=excluded.content,resource_id=excluded.resource_id,
    provider_code='native',content_hash=excluded.content_hash,content_type='text',media_type='application/json',
    content_profile_version=NULL,author_agent_id=excluded.author_agent_id,created_at=excluded.created_at,document_content_version=true";

const VERIFY_IDENTITY: &str = "SELECT EXISTS(SELECT 1 FROM public.datasets s JOIN public.documents d ON d.id=s.id
    WHERE s.id=$1::text::uuid AND (s.content IS DISTINCT FROM d.content OR s.revision<>d.revision OR s.keywords<>d.keywords
    OR s.summary_content IS DISTINCT FROM d.summary_content OR s.owner_agent_id IS DISTINCT FROM d.owner_agent_id
    OR s.owner_user_id IS DISTINCT FROM d.owner_user_id OR s.topic_id IS DISTINCT FROM d.topic_id
    OR s.metadata IS DISTINCT FROM d.metadata OR s.read_only<>d.read_only OR s.lock_version<>d.lock_version
    OR s.created_at IS DISTINCT FROM d.created_at OR s.deleted_at IS DISTINCT FROM d.deleted_at)) OR EXISTS(
    SELECT 1 FROM public.dataset_revisions s LEFT JOIN public.document_revisions d
    ON d.document_id=s.dataset_id AND d.revision=s.revision WHERE s.dataset_id=$1::text::uuid
    AND (d.id IS NULL OR s.content IS DISTINCT FROM d.content))";

struct Tag {
    source: String,
    target: [u8; 16],
    parent: Option<String>,
    snapshot: String,
}

fn folder_identity(source: &str) -> [u8; 16] {
    uuid5(URL_NAMESPACE, &format!("galaris:data-folder:{source}"))
}

async fn classification(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<(), String> {
    // Historical projections may already be placed in shared folders. Discard
    // only placements of transferred identities, once, so they cannot inherit
    // unrelated rights. The before-expansion archive retains their snapshots.
    for &table in PLACEMENTS {
        execute(tx, database, "remove obsolete typed Document placements", &format!(
            "DELETE FROM public.{table} WHERE document_id IN (SELECT identity FROM {TRANSFERS})",
        )).await?;
    }
    let rows = query("SELECT id::text AS identity,parent_id::text AS parent,to_jsonb(t)::text AS snapshot
                      FROM public.dataset_tags t ORDER BY id").fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read historical Dataset classification", &error))?;
    let tags = rows.into_iter().map(|row| -> Result<_, galaris_database::Error> {
        let source: String = row.try_get("identity")?;
        Ok(Tag { target: folder_identity(&source), source, parent: row.try_get("parent")?, snapshot: row.try_get("snapshot")? })
    }).collect::<Result<Vec<_>, _>>()
        .map_err(|error| sql_diagnostic(database, "decode historical Dataset classification", &error))?;
    for tag in &tags {
        let share = display_uuid(uuid5(tag.target, "sharing"));
        query(
            "INSERT INTO public.share_configs(id,resource_kind,global_access,group_access,revision)
             VALUES($1::text::uuid,'document',0,0,1) ON CONFLICT DO NOTHING",
        ).bind(&share).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "create private typed Document folder policy", &error))?;
        query(
            "INSERT INTO public.document_tags(id,user_id,name,icon,position,share_id,share_kind,
                 created_at,created_by,updated_at,updated_by,deleted_at,deleted_by)
             SELECT $1::text::uuid,user_id,name,icon,position,$2::text::uuid,'document',
                 created_at,created_by,updated_at,updated_by,deleted_at,deleted_by
             FROM jsonb_populate_record(NULL::public.dataset_tags,$3::text::jsonb)
             ON CONFLICT DO NOTHING",
        ).bind(display_uuid(tag.target)).bind(&share).bind(&tag.snapshot).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "copy historical Dataset folder", &error))?;
    }
    for tag in &tags {
        if let Some(parent) = &tag.parent {
            query("UPDATE public.document_tags SET parent_id=$2::text::uuid WHERE id=$1::text::uuid AND parent_id IS NULL")
                .bind(display_uuid(tag.target)).bind(display_uuid(folder_identity(parent))).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "restore typed Document folder hierarchy", &error))?;
        }
    }
    for tag in &tags {
        query(
            "INSERT INTO public.document_tag_assignments(id,tag_id,document_id,position)
             SELECT id,$1::text::uuid,dataset_id,position FROM public.dataset_tag_assignments WHERE tag_id=$2::text::uuid
             ON CONFLICT DO NOTHING",
        ).bind(display_uuid(tag.target)).bind(&tag.source).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "restore personal Dataset folder placements", &error))?;
    }
    execute(tx, database, "restore personal Dataset icons",
        "INSERT INTO public.document_icons(id,user_id,document_id,icon)
         SELECT id,user_id,dataset_id,icon FROM public.dataset_appearances WHERE icon IS NOT NULL
         ON CONFLICT(user_id,document_id) DO UPDATE SET icon=excluded.icon").await?;
    execute(tx, database, "restore personal Dataset list positions",
        "INSERT INTO public.document_list_positions(id,user_id,document_id,position,at_root)
         SELECT id,user_id,dataset_id,position,at_root FROM public.dataset_appearances
         ON CONFLICT(user_id,document_id) DO UPDATE SET position=excluded.position,at_root=excluded.at_root").await
}

// Match Python's uuid5 for existing checkpoint identities. SHA-1 is required
// by UUIDv5, never used to authenticate content; archive digests are SHA-256.
fn uuid5(namespace: [u8; 16], name: &str) -> [u8; 16] {
    let mut digest = Sha1::new();
    digest.update(namespace);
    digest.update(name.as_bytes());
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest.finalize()[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes
}

fn display_uuid(bytes: [u8; 16]) -> String {
    let hex = format!("{:032x}", u128::from_be_bytes(bytes));
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}
