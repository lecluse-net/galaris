/* Memory media dependencies */, dependencies AS (
    SELECT raw.key AS uri, raw.value #>> '{}' AS digest,
           split_part(raw.key, '://', 1) AS scheme,
           jsonb_typeof(raw.value) = 'string'
             AND (raw.value #>> '{}') COLLATE "C" ~ '^[0-9a-f]{64}$'
             AND octet_length(raw.key) <= 16384
             AND raw.key COLLATE "C" ~ '^[a-z][a-z0-9+.-]*://.+'
             AND raw.key COLLATE "C" !~ '[?#[:cntrl:]]|%([01][0-9a-fA-F]|7[fF])'
             AND strpos(regexp_replace(raw.key COLLATE "C", '%[0-9a-fA-F]{2}', '', 'g'), '%') = 0
             AND CASE WHEN raw.key LIKE 'https://%' THEN
                 split_part(substring(raw.key FROM 9), '/', 1) COLLATE "C" ~ '^[^@[:space:]]+$'
             ELSE regexp_replace(regexp_replace(raw.key COLLATE "C", '%2[fF]', '/', 'g'),
                                 '%2[eE]', '.', 'g') !~ '(^|/)\.\.(/|$)' END AS well_formed
    FROM flattened raw
), managed_files AS MATERIALIZED (
    SELECT source.uri, source.digest, managed.id,
           (access.file_id IS NOT NULL AND EXISTS (SELECT FROM public.file_owners own
                   WHERE own.file_id = managed.id AND own.agent_id = $1)) AS owned,
           coalesce(access.via_task OR access.via_document,false) AS shared,
           access.in_document,access.via_chat
    FROM dependencies source
    JOIN public.files managed ON managed.id = CASE
            WHEN source.well_formed AND source.scheme = 'file'
             AND source.uri COLLATE "C" ~ '^file://[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
            THEN substring(source.uri FROM 8)::uuid END
        AND managed.backend = 'disk' AND managed.deleted_at IS NULL AND managed.purged_at IS NULL
        AND managed.sha256 = source.digest
    LEFT JOIN public.file_agent_access access ON access.file_id=managed.id AND access.agent_id=$1
), process_sources AS (
    SELECT uri AS source_uri, uri, digest, NULL::uuid AS expected_file_id
    FROM dependencies WHERE well_formed AND uri LIKE 'galaris://processes/runs/%/attachments/%'
    UNION ALL
    SELECT managed.uri, alias.uri, managed.digest, managed.id
    FROM managed_files managed
    JOIN public.file_aliases alias ON alias.file_id = managed.id
    WHERE NOT managed.owned AND NOT managed.shared AND alias.uri LIKE 'galaris://processes/runs/%/attachments/%'
), readable_process AS MATERIALIZED (
    SELECT DISTINCT source.source_uri
    FROM process_sources source
    JOIN LATERAL (/* Process attachment */) proof
      ON source.expected_file_id IS NULL OR source.expected_file_id = proof.file_id
), document_sources AS (
    SELECT uri AS source_uri, uri, digest, NULL::uuid AS expected_file_id
    FROM dependencies WHERE well_formed AND scheme IN ('document', 'data')
    UNION ALL
    SELECT managed.uri, alias.uri, managed.digest, managed.id
    FROM managed_files managed
    JOIN public.file_aliases alias ON alias.file_id = managed.id
    WHERE managed.in_document AND NOT managed.owned AND NOT managed.shared AND (alias.uri LIKE 'document://%' OR alias.uri LIKE 'data://%')
), readable_document AS MATERIALIZED (
    SELECT source.source_uri, CASE
          WHEN bool_or(proof.decision = 1 AND (source.expected_file_id IS NULL
                        OR proof.file_id = source.expected_file_id)) THEN 1
          WHEN bool_or(proof.decision = 2) THEN 2
          ELSE 0 END AS decision
    FROM document_sources source
    JOIN LATERAL (/* Document source decision */) proof ON true
    GROUP BY source.source_uri
), chat_sources AS (
    SELECT uri AS source_uri, uri, NULL::uuid AS expected_file_id
    FROM dependencies WHERE well_formed AND scheme = 'chat'
    UNION ALL
    SELECT managed.uri, alias.uri, managed.id
    FROM managed_files managed
    JOIN public.file_aliases alias ON alias.file_id = managed.id AND alias.uri LIKE 'chat://%'
    WHERE managed.via_chat AND NOT managed.owned AND NOT managed.shared
), readable_chat AS MATERIALIZED (
    SELECT source.source_uri, bool_or(source.expected_file_id IS NULL
                         OR proof.file_id = source.expected_file_id)::integer AS decision
    FROM chat_sources source
    JOIN LATERAL (/* Chat attachment decision */) proof ON true
    GROUP BY source.source_uri
-- Compute the descriptor once per dependency, before aggregating decisions
-- and follow-up checks. Inlining repeats every correlated archive and media
-- lookup for each FILTER and bool_or below. The input is capped by bounded.
), checked AS MATERIALIZED (
    SELECT source.uri, source.digest, CASE WHEN account.connection_id IS NOT NULL THEN to_jsonb(account) END AS binding,
           CASE
             WHEN source.well_formed IS NOT TRUE THEN 0
             WHEN source.scheme IN ('http', 'https', 'image', 'workspace', 'processus') THEN 0
             WHEN source.scheme = 'memory' THEN coalesce((/* Memory source decision */), 0)
             -- The other native Galaris descriptors carry no SHA-256 and
             -- are outside the immutable attachment exception.
             WHEN source.scheme = 'galaris' THEN CASE
               WHEN source.uri LIKE 'galaris://documentation/%' THEN 5
               WHEN run.source_uri IS NOT NULL THEN 1
               WHEN EXISTS (/* Agent avatar source */) THEN 1
               ELSE 0
             END
             WHEN source.scheme IN ('document', 'data') THEN coalesce(doc.decision, 0)
             WHEN source.scheme = 'chat' THEN coalesce(chat.decision, 0)
             WHEN source.scheme = 'console' OR account.connection_id IS NOT NULL THEN CASE
               WHEN account.connection_id IS NULL THEN 0
               WHEN $6::uuid[] IS NULL THEN 4
               WHEN observed.decision = 1 THEN (observed.digest IS NOT DISTINCT FROM source.digest)::integer
               ELSE coalesce(observed.decision, 0)
             END
             WHEN source.scheme = 'file' THEN CASE
               WHEN managed.id IS NULL THEN 0
               WHEN managed.owned OR managed.shared OR chat.decision = 1 OR doc.decision = 1 OR run.source_uri IS NOT NULL THEN 1
               WHEN doc.decision = 2 THEN 2
               ELSE 0
             END
             -- The public HTTPS and AFFiNE descriptors return no checksum
             -- even for include_checksum=true. Neither is immutable.
             -- Other connected resources require a current account and a
             -- descriptor capable of attesting the stored SHA-256. Messenger
             -- attachments have no checksum, and only Chat is immutable for
             -- this policy. Mail can also register by Service code directly.
             WHEN EXISTS (
                 SELECT FROM public.services service
                 JOIN public.connections connection ON connection.service_id = service.id
                 WHERE service.code COLLATE "C" = source.scheme
                   AND connection.agent_id = $1 AND connection.active
                   AND (service.code = 'mail'
                        OR jsonb_typeof(service.mail_config) = 'object'
                        OR nullif(service.file_share_config->>'service', '') <> 'affine')
             ) THEN 2
             ELSE 0
           END AS decision
    FROM dependencies source
    LEFT JOIN readable_document doc ON doc.source_uri = source.uri
    LEFT JOIN readable_process run ON run.source_uri = source.uri
    LEFT JOIN LATERAL (
        SELECT * FROM (/* Console account binding */) ssh WHERE source.scheme = 'console'
        UNION ALL
        /* connected account binding */
        UNION ALL
        SELECT * FROM (/* Mail account binding */) mail WHERE split_part(source.uri,'/',8)='body.txt'
    ) account ON source.well_formed
    LEFT JOIN managed_files managed ON managed.uri = source.uri
    LEFT JOIN readable_chat chat ON chat.source_uri = source.uri
    LEFT JOIN LATERAL (
        SELECT proof.decision, proof.digest
        FROM jsonb_to_recordset($8) proof(uri text, binding jsonb, decision integer, digest text)
        WHERE proof.uri = source.uri AND proof.binding = to_jsonb(account)
    ) observed ON account.connection_id IS NOT NULL
)
SELECT CASE WHEN p.item->>'managed_source_kind' IS DISTINCT FROM 'media_analysis' THEN 1
            WHEN count(*) = 0 OR bool_or(decision = 0) THEN 0
            WHEN (SELECT count(*) FROM bounded) > 1024 THEN 2
            WHEN bool_or(decision IN (4,7)) THEN 4
            WHEN bool_or(decision = 3) THEN 3
            WHEN bool_or(decision = 2) THEN 2
            WHEN bool_or(decision = 5) THEN 5
            WHEN bool_or(decision = 6) THEN 6
            ELSE 1 END AS decision,
       coalesce(jsonb_object_agg(uri,digest) FILTER (WHERE decision IN (5,6)), '{}'::jsonb) AS local_checks,
       array_agg(substring(uri FROM 10)::uuid) FILTER (WHERE decision = 7) AS catalogue_checks,
       coalesce(jsonb_agg(substring(uri FROM 10))
           FILTER (WHERE decision = 6), '[]'::jsonb) AS contact_checks,
       coalesce(jsonb_agg(jsonb_build_object('uri', uri, 'binding', binding))
           FILTER (WHERE decision = 4), '[]'::jsonb) AS remote_checks
FROM checked
