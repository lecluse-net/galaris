WITH dependencies AS (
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
    FROM jsonb_each(CASE
        WHEN p.item->>'managed_source_kind' = 'media_analysis'
         AND (p.item->>'owner_agent_id')::integer = $1
         AND jsonb_typeof(p.item->'metadata'->'runtime') = 'string'
         AND jsonb_typeof(p.item->'metadata'->'sources') = 'object'
        THEN p.item->'metadata'->'sources' ELSE '{}'::jsonb END) raw
), managed_files AS MATERIALIZED (
    SELECT source.uri, managed.id,
           EXISTS (SELECT FROM public.file_owners own
                   WHERE own.file_id = managed.id AND own.agent_id = $1) AS owned
    FROM dependencies source
    JOIN public.files managed ON managed.id = CASE
            WHEN source.well_formed AND source.scheme = 'file'
             AND source.uri COLLATE "C" ~ '^file://[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
            THEN substring(source.uri FROM 8)::uuid END
        AND managed.backend = 'disk' AND managed.deleted_at IS NULL AND managed.purged_at IS NULL
        AND managed.sha256 = source.digest
), chat_sources AS (
    SELECT uri AS source_uri, uri, NULL::uuid AS expected_file_id
    FROM dependencies WHERE well_formed AND scheme = 'chat'
    UNION ALL
    SELECT managed.uri, alias.uri, managed.id
    FROM managed_files managed
    JOIN public.file_aliases alias ON alias.file_id = managed.id AND alias.uri LIKE 'chat://%'
    WHERE NOT managed.owned
), readable_chat AS MATERIALIZED (
    SELECT source.source_uri, CASE
          WHEN bool_or(proof.decision = 1 AND (source.expected_file_id IS NULL
                        OR proof.file_id = source.expected_file_id)) THEN 1
          WHEN bool_or(proof.decision = 2) THEN 2
          ELSE 0 END AS decision
    FROM chat_sources source
    JOIN LATERAL (/* Chat attachment decision */) proof ON true
    GROUP BY source.source_uri
), checked AS (
    SELECT source.uri, CASE WHEN account.connection_id IS NOT NULL THEN to_jsonb(account) END AS binding,
           CASE
             WHEN NOT source.well_formed THEN 0
             WHEN source.scheme IN ('http', 'image', 'workspace', 'processus') THEN 0
             WHEN source.scheme IN ('document', 'data') THEN coalesce(doc.decision, 0)
             WHEN source.scheme = 'chat' THEN coalesce(chat.decision, 0)
             WHEN source.scheme = 'console' THEN CASE
               WHEN account.connection_id IS NULL THEN 0
               WHEN $6::uuid[] IS NULL THEN 4
               WHEN observed.decision = 1 THEN (observed.digest IS NOT DISTINCT FROM source.digest)::integer
               ELSE coalesce(observed.decision, 0)
             END
             WHEN source.scheme = 'file' THEN CASE
               WHEN managed.id IS NULL THEN 0
               WHEN managed.owned OR chat.decision = 1 THEN 1
               -- A native domain alias can independently grant access. Do not
               -- claim denial when that separate authority still needs porting.
               WHEN chat.decision = 2 OR EXISTS (
                   SELECT FROM public.file_aliases alias WHERE alias.file_id = managed.id
                   AND split_part(alias.uri, '://', 1) IN ('document', 'data', 'galaris')) THEN 2
               ELSE 0
             END
             ELSE 2
           END AS decision
    FROM dependencies source
    LEFT JOIN LATERAL (/* Document source decision */) doc
        ON source.well_formed AND source.scheme IN ('document', 'data')
    LEFT JOIN LATERAL (/* Console account binding */) account
        ON source.well_formed AND source.scheme = 'console'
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
            WHEN bool_or(decision = 4) THEN 4
            WHEN bool_or(decision = 3) THEN 3
            WHEN bool_or(decision = 2) THEN 2
            ELSE 1 END AS decision,
       coalesce(jsonb_agg(jsonb_build_object('uri', uri, 'binding', binding))
           FILTER (WHERE decision = 4), '[]'::jsonb) AS console_checks
FROM checked
