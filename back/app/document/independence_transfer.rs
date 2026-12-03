//! Adopt the former Memory-owned body, summary, policies and history.

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, NativeAction, sql_diagnostic};

use super::{INDEPENDENCE, independence_backup::archive_verified, relation_exists};
use super::independence_verification::{ARCHIVE, DOCUMENT_SOURCE, transfer_verified};

const MANIFEST: &str = "galaris_migration.document_independence_manifest";
const DOC_COLUMNS: &[&str] = &[
    "id", "topic_id", "title", "provider_code", "resource_id", "content", "file_id", "storage_kind",
    "creation_key", "creation_fingerprint", "revision", "document_format", "content_type", "media_type",
    "content_profile_version", "format_version", "filename", "thumbnail_id", "content_hash", "size_bytes",
    "visibility", "read_only", "owner_agent_id", "owner_user_id", "lock_version", "keywords", "metadata",
    "deletion_protected", "valid_from", "valid_until", "temporal", "last_accessed_at", "access_count", "search_text",
    "summary_provider_code", "summary_resource_id", "summary_content", "summary_media_type", "summary_content_hash",
    "summary_size_bytes", "share_id", "share_kind", "created_at", "created_by", "updated_at", "updated_by",
    "deleted_at", "deleted_by",
];
const MOVED_COLUMNS: &[&str] = &[
    "owner_agent_id", "owner_user_id", "lock_version", "keywords", "metadata", "deletion_protected",
    "valid_from", "valid_until", "temporal", "last_accessed_at", "access_count", "search_text",
    "summary_provider_code", "summary_resource_id", "summary_content", "summary_content_hash", "summary_size_bytes",
];
const REVISION_COLUMNS: &[&str] = &[
    "temporal", "id", "document_id", "revision", "task_id", "provider_code", "resource_id", "content", "content_hash",
    "document_content_version", "document_append", "content_type", "media_type", "content_profile_version",
    "format_version", "filename", "title", "metadata", "author_agent_id", "author_user_id", "created_at",
    "file_id", "storage_kind", "document_source_revision_id",
];
const SOURCE_COLUMNS: &[&str] = &[
    "id", "document_id", "task_id", "conversation_round_id", "source_kind", "source_ref",
    "excerpt", "content_hash", "metadata", "created_at",
];
const JOB_COLUMNS: &[&str] = &[
    "id", "kind", "idempotency_key", "payload", "status", "attempts", "available_at", "locked_at", "last_error",
    "created_at", "updated_at",
];
const LEGACY_GRANTS: &[(&str, &str)] = &[
    ("memory_item_grants", "agent_id"), ("document_user_grants", "user_id"), ("document_team_grants", "team_id"),
];

pub(super) struct Transfer;

impl NativeAction for Transfer {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.document.independence_transfer", phase: "after_expand",
            checksum: "autonomous-documents-canonical-format-column-v4",
            compatible_checksums: &[
                "autonomous-document-resources-and-owned-shared-summaries-v1",
                "autonomous-documents-current-summaries-v2", "autonomous-documents-format-versions-v3",
            ],
            required: true,
            requires_schema: &["documents.owner_agent_id", "documents.document_format", "document_revisions",
                "document_sources", "document_urls", "document_automation_jobs", "dataset_revisions.document_source_revision_id"],
            when_any: INDEPENDENCE,
        }
    }

    async fn satisfied(&self, tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
        transfer_verified(tx, database).await
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, previously_completed: bool,
    ) -> Result<(), String> {
        if !relation_exists(tx, database, MANIFEST).await? || !relation_exists(tx, database, ARCHIVE).await? {
            return Err("A verified documentary archive is required before transfer".into());
        }
        let transferred: bool = query_scalar(&format!("SELECT transferred FROM {MANIFEST} FOR UPDATE"))
            .fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "lock the Document transfer marker", &error))?;
        run(tx, database, "lock the Document independence archive before transfer",
            &format!("LOCK TABLE {ARCHIVE} IN SHARE MODE")).await?;
        if !archive_verified(tx, database).await? {
            return Err("A verified documentary archive is required before transfer".into());
        }
        if transferred {
            // Some supported releases transferred the rows before URL evidence
            // was added. Repair from the retained URL table, never from a
            // snapshot of authored content or grants.
            run(tx, database, "freeze original and canonical Document URLs",
                "LOCK TABLE public.documents, public.memory_urls, public.document_urls IN SHARE ROW EXCLUSIVE MODE").await?;
            transfer_locations(tx, database).await?;
            return if transfer_verified(tx, database).await? { Ok(()) }
                else { Err("Previously transferred Document state failed verification".into()) };
        }
        if previously_completed {
            return Err("The previously completed Document transfer marker is missing; sources retained".into());
        }
        run(tx, database, "freeze historical Document sources and destinations",
            "LOCK TABLE public.memory_items, public.documents, public.memory_urls, public.document_urls,
                        public.memory_revisions, public.document_revisions, public.memory_sources, public.document_sources,
                        public.document_tags, public.share_configs, public.share_grants,
                        public.dataset_revisions, public.document_automation_jobs, public.memory_automation_jobs
             IN SHARE ROW EXCLUSIVE MODE").await?;
        let changed = flag(tx, database, "check for writes after Documentary preservation", &format!(
            "SELECT EXISTS(SELECT 1 FROM {ARCHIVE} m
             LEFT JOIN public.memory_items current ON current.id=m.identity
             WHERE m.source='memory_items' AND {DOCUMENT_SOURCE} AND (
                 current.id IS NULL OR current.lock_version IS DISTINCT FROM (m.snapshot->>'lock_version')::integer
                 OR current.content_hash IS DISTINCT FROM m.snapshot->>'content_hash'))",
        )).await?;
        if changed {
            return Err("Documentary source changed after preservation; transfer refused".into());
        }
        let mismatch = flag(tx, database, "check that original Document bodies still match the archive", &format!(
            "SELECT EXISTS(SELECT 1 FROM {ARCHIVE} a JOIN public.documents d ON d.id=a.identity
             WHERE a.source='documents' AND (d.resource_id IS DISTINCT FROM a.snapshot->>'resource_id'
              OR d.content_hash IS DISTINCT FROM a.snapshot->>'content_hash' OR d.revision IS DISTINCT FROM (a.snapshot->>'revision')::integer))",
        )).await?;
        if mismatch {
            return Err("Document body changed after preservation; sources retained".into());
        }
        verify_sharing_sources(tx, database).await?;

        adopt_documents(tx, database).await?;
        run(tx, database, "restore archived Document URLs with their original identities", &format!(
            "INSERT INTO public.document_urls(id,document_id,url)
             SELECT a.identity,d.id,a.snapshot->>'url' FROM {ARCHIVE} a
             JOIN public.documents d ON d.id=(a.snapshot->>'memory_node_id')::uuid
             WHERE a.source='memory_urls' ON CONFLICT(id) DO NOTHING"
        )).await?;
        transfer_locations(tx, database).await?;
        adopt_grants(tx, database).await?;
        adopt_history(tx, database).await?;
        adopt_jobs_and_policies(tx, database).await?;
        run(tx, database, "keep only a searchable reference on former Memory-owned Documents", &format!(
            "UPDATE public.memory_items AS stub SET node_kind='document',provider_code='native',resource_id='',content='',
                content_hash=encode(sha256(''::bytea),'hex'),size_bytes=0,revision=1,lock_version=stub.lock_version+1
             FROM {ARCHIVE} m JOIN public.documents d ON d.id=m.identity
             WHERE m.source='memory_items' AND {DOCUMENT_SOURCE} AND stub.id=m.identity",
        )).await?;
        run(tx, database, "record the verified Document transfer", &format!("UPDATE {MANIFEST} SET transferred=true")).await?;
        if !transfer_verified(tx, database).await? {
            return Err("Document independence postcondition failed".into());
        }
        Ok(())
    }
}

fn record(columns: &[&str]) -> String {
    columns.iter().map(|name| format!("record.{name}")).collect::<Vec<_>>().join(",")
}

fn updates(columns: &[&str]) -> String {
    columns.iter().filter(|&&name| name != "id").map(|name| format!("{name}=EXCLUDED.{name}"))
        .collect::<Vec<_>>().join(",")
}

async fn adopt_documents(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<(), String> {
    let payloads = format!(
        "WITH sources AS (
            SELECT m.identity,m.snapshot AS node,d.snapshot AS doc FROM {ARCHIVE} m
            LEFT JOIN {ARCHIVE} d ON d.source='documents' AND d.identity=m.identity
            WHERE m.source='memory_items' AND {DOCUMENT_SOURCE}
         ), payloads AS (SELECT coalesce(doc,node) || jsonb_build_object(
            'id',identity,'owner_agent_id',node->'owner_agent_id','owner_user_id',node->'owner_user_id',
            'share_id',coalesce(doc->>'share_id',node->>'share_id',md5('galaris:document:'||identity::text)),
            'lock_version',coalesce((node->>'lock_version')::integer,1)+1,
            'keywords',coalesce(node->'keywords','[]'::jsonb),'metadata',coalesce(node->'metadata','{{}}'::jsonb),
            'deletion_protected',coalesce((node->>'deletion_protected')::boolean,false),
            'valid_from',node->'valid_from','valid_until',node->'valid_until','temporal',node->'temporal',
            'last_accessed_at',node->'last_accessed_at','access_count',coalesce((node->>'access_count')::integer,0),
            'search_text',coalesce(node->>'search_text',''),'share_kind','document',
            'summary_provider_code',CASE WHEN doc IS NULL THEN 'native' ELSE node->>'provider_code' END,
            'summary_resource_id',CASE WHEN doc IS NULL THEN '' ELSE node->>'resource_id' END,
            'summary_content',CASE WHEN doc IS NULL THEN '' ELSE node->>'content' END,
            'summary_content_hash',CASE WHEN doc IS NULL THEN encode(sha256(''::bytea),'hex') ELSE node->>'content_hash' END,
            'summary_size_bytes',CASE WHEN doc IS NULL THEN 0 ELSE coalesce((node->>'size_bytes')::bigint,0) END,
            'visibility',CASE coalesce(doc->>'visibility',node->>'visibility','private')
                WHEN 'public' THEN 'shared' ELSE coalesce(doc->>'visibility',node->>'visibility','private') END,
            'read_only',coalesce((doc->>'read_only')::boolean,false),
            'document_format',CASE coalesce(doc->>'document_format',doc->>'document_type','text')
                WHEN 'html' THEN 'text' WHEN 'form' THEN 'text' WHEN 'dataset' THEN 'data'
                ELSE coalesce(doc->>'document_format',doc->>'document_type','text') END,
            'storage_kind',coalesce(doc->>'storage_kind','text'),
            'format_version',coalesce((doc->>'format_version')::integer,1),
            'summary_media_type',coalesce(doc->>'summary_media_type','text/html'),
            'revision',coalesce((doc->>'revision')::integer,(node->>'revision')::integer,1)) AS value FROM sources)",
    );
    run(tx, database, "create missing Document policies from archived ownership", &format!(
        "{payloads} INSERT INTO public.share_configs(id,resource_kind,global_access,group_access,revision)
         SELECT (value->>'share_id')::uuid,'document',
            coalesce((value->>'global_access')::integer,CASE WHEN value->>'visibility'='shared' THEN 1 ELSE 0 END),
            coalesce((value->>'group_access')::integer,0),1 FROM payloads ON CONFLICT(id) DO NOTHING",
    )).await?;
    // Expanded schema can retain an old NOT NULL identity until contraction.
    let old_id = flag(tx, database, "inspect the retired Document identity column",
        "SELECT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema='public'
            AND table_name='documents' AND column_name='memory_item_id')").await?;
    let mut names = DOC_COLUMNS.join(",");
    let mut values = record(DOC_COLUMNS);
    if old_id {
        names.push_str(",memory_item_id");
        values.push_str(",coalesce(value->>'memory_item_id',value->>'id')::uuid");
    }
    run(tx, database, "adopt archived Document bodies, summaries and ownership", &format!(
        "{payloads} INSERT INTO public.documents({names}) SELECT {values} FROM payloads
         CROSS JOIN LATERAL jsonb_populate_record(NULL::public.documents,value) record
         ON CONFLICT(id) DO UPDATE SET {}", updates(MOVED_COLUMNS),
    )).await
}

async fn transfer_locations(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<(), String> {
    run(tx, database, "preserve still-retained Document URLs",
        "INSERT INTO public.document_urls(id,document_id,url)
         SELECT source.id,d.id,source.url FROM public.memory_urls source
         JOIN public.documents d ON d.id=source.memory_node_id ON CONFLICT(document_id,url) DO NOTHING").await
}

// The union of historical grants is only valid for a frozen ACL. In
// particular, an archived allow must never reinstate a permission revoked
// while the installation was paused after preservation.
async fn verify_sharing_sources(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<(), String> {
    let affected = format!(
        "WITH affected AS (
            SELECT COALESCE(d.snapshot->>'share_id',m.snapshot->>'share_id',md5('galaris:document:'||m.identity::text))::uuid policy
            FROM {ARCHIVE} m LEFT JOIN {ARCHIVE} d ON d.source='documents' AND d.identity=m.identity
            WHERE m.source='memory_items' AND {DOCUMENT_SOURCE}
            UNION
            SELECT (m.snapshot->>'share_id')::uuid FROM {ARCHIVE} m
            JOIN public.document_tags tag ON tag.memory_item_id=m.identity
            WHERE m.source='memory_items' AND m.snapshot->>'share_id' IS NOT NULL
         )",
    );
    let changed = flag(tx, database, "verify current Documentary policies still match the archive", &format!(
        "{affected} SELECT EXISTS(SELECT 1 FROM affected p
         LEFT JOIN {ARCHIVE} a ON a.source='share_configs' AND a.identity=p.policy
         LEFT JOIN public.share_configs cfg ON cfg.id=p.policy
         WHERE (a.identity IS NULL) <> (cfg.id IS NULL) OR a.identity IS NOT NULL AND (
            cfg.resource_kind IS DISTINCT FROM CASE a.snapshot->>'resource_kind'
                WHEN 'memory' THEN 'document' ELSE a.snapshot->>'resource_kind' END
            OR cfg.revision IS DISTINCT FROM (a.snapshot->>'revision')::integer
            OR cfg.global_access IS DISTINCT FROM (a.snapshot->>'global_access')::integer
            OR cfg.group_access IS DISTINCT FROM (a.snapshot->>'group_access')::integer))
         OR EXISTS(SELECT 1 FROM {ARCHIVE} d JOIN public.documents doc ON doc.id=d.identity
             WHERE d.source='documents' AND d.snapshot ? 'share_id'
                 AND doc.share_id::text IS DISTINCT FROM d.snapshot->>'share_id')
         OR EXISTS(SELECT 1 FROM {ARCHIVE} d JOIN public.document_tags tag ON tag.id=d.identity
             WHERE d.source='document_tags' AND d.snapshot ? 'share_id'
                 AND tag.share_id::text IS DISTINCT FROM d.snapshot->>'share_id')",
    )).await?;
    if changed {
        return Err("Document sharing changed after archival; previous permissions were not reinstalled".into());
    }
    let changed = flag(tx, database, "verify canonical Document grants still match the archive", &format!(
        "{affected}, stored AS (SELECT a.snapshot AS value FROM {ARCHIVE} a
            JOIN affected p ON p.policy::text=a.snapshot->>'share_id' WHERE a.source='share_grants'),
         live AS (SELECT to_jsonb(g) AS value FROM public.share_grants g JOIN affected p ON p.policy=g.share_id)
         SELECT EXISTS(SELECT * FROM stored EXCEPT SELECT * FROM live)
             OR EXISTS(SELECT * FROM live EXCEPT SELECT * FROM stored)",
    )).await?;
    if changed {
        return Err("Document sharing changed after archival; previous permissions were not reinstalled".into());
    }
    for &(table, _) in LEGACY_GRANTS {
        if !relation_exists(tx, database, &format!("public.{table}")).await? {
            continue; // An older interrupted release may already have contracted the immutable sources.
        }
        run(tx, database, "lock retained legacy Document grants", &format!("LOCK TABLE public.{table} IN SHARE MODE")).await?;
        let changed = query_scalar::<_, bool>(&format!(
            "WITH subject AS (SELECT m.identity FROM {ARCHIVE} m WHERE m.source='memory_items' AND {DOCUMENT_SOURCE}),
             stored AS (SELECT a.snapshot AS value FROM {ARCHIVE} a JOIN subject d ON d.identity::text=a.snapshot->>'item_id'
                WHERE a.source=$1),
             live AS (SELECT to_jsonb(g) AS value FROM public.{table} g JOIN subject d ON d.identity=g.item_id)
             SELECT EXISTS(SELECT * FROM stored EXCEPT SELECT * FROM live)
                 OR EXISTS(SELECT * FROM live EXCEPT SELECT * FROM stored)",
        )).bind(table).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify original Document grants still match the archive", &error))?;
        if changed {
            return Err("Document sharing changed after archival; previous permissions were not reinstalled".into());
        }
    }
    Ok(())
}

async fn adopt_grants(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<(), String> {
    for &(source, principal) in LEGACY_GRANTS {
        query(&format!(
            "INSERT INTO public.share_grants(id,share_id,{principal},can_write)
              SELECT md5(d.share_id::text||':{principal}:'||(grant_row.snapshot->>'{principal}'))::uuid,
                d.share_id,(grant_row.snapshot->>'{principal}')::integer,
                bool_or(coalesce((grant_row.snapshot->>'can_write')::boolean,false))
              FROM {ARCHIVE} grant_row JOIN public.documents d ON d.id=(grant_row.snapshot->>'item_id')::uuid
              WHERE grant_row.source=$1 GROUP BY d.share_id,grant_row.snapshot->>'{principal}'
              ON CONFLICT(share_id,{principal}) DO UPDATE SET can_write=share_grants.can_write OR EXCLUDED.can_write",
        )).bind(source).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "adopt legacy Document grants", &error))?;
    }
    Ok(())
}

async fn adopt_history(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<(), String> {
    let revision_format = ",'format_version',coalesce((a.snapshot->>'format_version')::integer,1),
        'storage_kind',coalesce(a.snapshot->>'storage_kind','text'),
        'document_append',coalesce((a.snapshot->>'document_append')::boolean,false)
             OR coalesce(a.snapshot->>'reason'='Document content appended',false)";
    for (table, source, columns, extra) in [
        ("document_revisions", "memory_revisions", REVISION_COLUMNS, revision_format),
        ("document_sources", "memory_sources", SOURCE_COLUMNS, ""),
    ] {
        query(&format!(
            "INSERT INTO public.{table}({}) SELECT {} FROM {ARCHIVE} a
             JOIN public.documents d ON d.id=(a.snapshot->>'item_id')::uuid
             CROSS JOIN LATERAL jsonb_populate_record(NULL::public.{table},
                a.snapshot || jsonb_build_object('document_id',d.id{extra})) record
             WHERE a.source=$1 ON CONFLICT(id) DO UPDATE SET {}",
            columns.join(","), record(columns), updates(columns),
        )).bind(source).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "adopt archived Document revisions and provenance", &error))?;
    }
    run(tx, database, "restore Dataset revision origins from the Document archive", &format!(
        "UPDATE public.dataset_revisions target SET document_source_revision_id=(a.snapshot->>'source_revision_id')::uuid
         FROM {ARCHIVE} a WHERE a.source='dataset_revision_origins' AND a.identity=target.id",
    )).await
}

async fn adopt_jobs_and_policies(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<(), String> {
    run(tx, database, "adopt Document automation jobs and release retired leases", &format!(
        "INSERT INTO public.document_automation_jobs({}) SELECT {} FROM {ARCHIVE} a
         CROSS JOIN LATERAL jsonb_populate_record(NULL::public.document_automation_jobs,
           a.snapshot || CASE WHEN a.snapshot->>'status'='running'
              THEN jsonb_build_object('status','pending','locked_at',NULL) ELSE '{{}}'::jsonb END) record
         WHERE a.source='memory_automation_jobs' ON CONFLICT(id) DO NOTHING", JOB_COLUMNS.join(","), record(JOB_COLUMNS),
    )).await?;
    run(tx, database, "reattach the original policy of each Document folder", &format!(
        "UPDATE public.document_tags tag SET share_id=(node.snapshot->>'share_id')::uuid,
            share_kind='document',lock_version=coalesce((node.snapshot->>'lock_version')::integer,1)+1
         FROM {ARCHIVE} node WHERE node.source='memory_items' AND node.identity=tag.memory_item_id
           AND node.snapshot->>'share_id' IS NOT NULL",
    )).await?;
    run(tx, database, "create private policies only for folders without a policy",
        "WITH pending AS (SELECT id,gen_random_uuid() AS policy FROM public.document_tags WHERE share_id IS NULL),
         configs AS (INSERT INTO public.share_configs(id,resource_kind,global_access,group_access,revision)
            SELECT policy,'document',0,0,1 FROM pending RETURNING id)
         UPDATE public.document_tags tag SET share_id=pending.policy,share_kind='document'
         FROM pending JOIN configs ON configs.id=pending.policy WHERE tag.id=pending.id").await
}

async fn run(tx: &mut Transaction<'_, Postgres>, database: &Settings, stage: &str, sql: &str) -> Result<(), String> {
    query(sql).execute(&mut **tx).await.map(|_| ()).map_err(|error| sql_diagnostic(database, stage, &error))
}

async fn flag(tx: &mut Transaction<'_, Postgres>, database: &Settings, stage: &str, sql: &str) -> Result<bool, String> {
    query_scalar(sql).fetch_one(&mut **tx).await.map_err(|error| sql_diagnostic(database, stage, &error))
}
