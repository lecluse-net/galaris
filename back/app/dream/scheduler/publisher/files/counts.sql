WITH bindings AS MATERIALIZED (
    SELECT c.id,c.agent_id,s.code,
        encode(sha256(convert_to(jsonb_build_array(s.file_share_config,s.global_params,
            s.connection_schema,s.mcp_config,p.snapshot)::text,'UTF8')),'hex') AS stamp,
        CASE WHEN s.global_params#>>'{services.fileindexing,forced}' IS NOT NULL
                  AND NOT pg_input_is_valid(s.global_params#>>'{services.fileindexing,forced}','boolean') THEN NULL
             WHEN (s.global_params#>>'{services.fileindexing,forced}')::boolean AND g.value IS NOT NULL
            THEN g.value ELSE coalesce(nullif(p.snapshot->>'services.fileindexing',''),g.value,
                nullif(s.connection_schema#>>'{params,services.fileindexing,default}',''),'known_uris')
        END AS mode,
        coalesce(l.state,CASE l.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END,
                 f.state,CASE f.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END,
                 'ask') <> 'disabled' AS mail_allowed
    FROM public.connections c JOIN public.services s ON s.id=c.service_id
    CROSS JOIN LATERAL (
        SELECT jsonb_object_agg(param_name,param_value) AS snapshot
        FROM public.connection_params WHERE connection_id=c.id
    ) p
    CROSS JOIN LATERAL (SELECT nullif(s.global_params#>>'{services.fileindexing,value}','') AS value) g
    LEFT JOIN public.connection_function_state l ON l.connection_id=c.id
        AND l.capability_kind='tool' AND l.function_name='mail_process'
    LEFT JOIN public.service_function_state f ON f.service_id=s.id
        AND f.capability_kind='tool' AND f.function_name='mail_process'
    WHERE c.active
), roots AS (
    SELECT count(*) AS pending FROM bindings b
    WHERE b.mode='recursive' AND NOT EXISTS (
        SELECT FROM public.file_index_runs r WHERE r.connection_id=b.id AND r.binding_stamp=b.stamp
          AND r.runtime='internal' AND r.root_uri=b.code||'://'
          AND ($1::text='off' OR r.status IN ('queued','running','retry')
               OR r.started_at >= date_trunc(CASE WHEN $1='weekly_midnight' THEN 'week' ELSE 'day' END,
                                             statement_timestamp(),$2::text))
    )
), catalogue AS NOT MATERIALIZED (
    SELECT e.id,e.agent_id,e.connection_id,e.binding_stamp,e.source_version,e.file_sha256,e.descriptor,
        e.enrichment_version,e.fingerprint_version,coalesce(e.enrichment_attempted_at,e.last_seen_at) AS attempted,
        e.descriptor->>'name' AS name,e.descriptor->>'media_type' AS mime,
        e.uri COLLATE "C" ~ '^[^:]+://(mail/)?account/[0-9]+/indexed/' AS mail,
        (e.descriptor->'is_collection'='false'::jsonb AND EXISTS(
          SELECT FROM public.memory_urls u WHERE u.id=e.memory_url_id AND u.memory_node_id IS NOT NULL)) AS linked,
        ((e.descriptor->>'size' IS NULL OR CASE WHEN pg_input_is_valid(e.descriptor->>'size','bigint')
             THEN (e.descriptor->>'size')::bigint<=33554432 END)
         AND (e.descriptor->>'media_type' LIKE 'text/%' OR split_part(e.descriptor->>'media_type',';',1)='application/pdf'
              OR e.descriptor->>'name' ~* '[.](doc|docx|odt|rtf|odg|odp|ppt|pptx|xls|xlsx|ods|pdf|md|html|htm|epub|txt|csv|tsv|json|xml)$')) AS searchable
    FROM public.file_catalog_entries e WHERE e.present
), live AS NOT MATERIALIZED (
    SELECT c.* FROM catalogue c JOIN bindings b ON b.id=c.connection_id AND b.agent_id=c.agent_id
      AND c.binding_stamp=b.stamp AND b.mode IN ('known_uris','recursive') AND (NOT c.mail OR b.mail_allowed)
-- Apply both 500-entry windows before checking live bindings and previous receipts.
), fingerprints AS MATERIALIZED (
    SELECT * FROM catalogue WHERE linked AND (fingerprint_version IS NULL OR fingerprint_version<>source_version)
    ORDER BY attempted,id LIMIT 500
), fingerprint_count AS (
    SELECT count(*) AS pending FROM fingerprints c JOIN bindings b ON b.id=c.connection_id AND b.agent_id=c.agent_id
      AND c.binding_stamp=b.stamp AND b.mode IN ('known_uris','recursive') AND (NOT c.mail OR b.mail_allowed)
    WHERE NOT EXISTS (SELECT FROM public.dream_receipts r WHERE r.mechanism_key='memory.file_catalogue'
        AND r.subject_kind='file_fingerprint' AND r.subject_id=concat(c.id,':',coalesce(c.source_version,'None'),':sha256'))
), candidates AS MATERIALIZED (
    SELECT * FROM catalogue WHERE cardinality($3::text[])>0 AND linked AND NOT searchable
      AND (enrichment_version IS NULL OR source_version IS NULL OR enrichment_version<>source_version)
    ORDER BY attempted,id LIMIT 500
), analyses AS (
    SELECT count(*) AS pending FROM candidates c JOIN bindings b ON b.id=c.connection_id AND b.agent_id=c.agent_id
      AND c.binding_stamp=b.stamp AND b.mode IN ('known_uris','recursive') AND (NOT c.mail OR b.mail_allowed)
    -- Historical descriptor_version excludes the name and uses spaced, sorted JSON.
    CROSS JOIN LATERAL (
        SELECT encode(sha256(convert_to('{'||string_agg(to_jsonb(k)::text||': '||
            coalesce((c.descriptor->k)::text,'null'),', ' ORDER BY k COLLATE "C")||'}','UTF8')),'hex') AS version
        FROM unnest(ARRAY['checksum','etag','revision','modified_at','size','media_type','is_collection']) AS keys(k)
    ) v
    WHERE nullif(c.file_sha256,'') IS NOT NULL AND c.enrichment_version IS DISTINCT FROM v.version
      AND EXISTS (
        SELECT FROM unnest(CASE
          WHEN c.mime='text/vnd.galaris.mail' THEN ARRAY['plain_text']
          WHEN c.mime LIKE 'image/%' THEN ARRAY['image']
          WHEN c.mime LIKE 'video/%' OR c.mime LIKE 'audio/%' THEN ARRAY['video']
          WHEN c.mime='application/pdf' OR c.name ~* '[.](pdf|docx|xlsx|pptx|odt|ods|odp)$' THEN ARRAY['text','document']
          WHEN c.mime LIKE 'text/%' OR c.mime IN ('application/json','application/xml','application/xhtml+xml',
              'application/yaml','application/x-yaml','application/csv') THEN ARRAY['text']
          ELSE ARRAY[]::text[] END) kinds(kind)
        WHERE (kind='plain_text' OR kind=ANY($3)) AND NOT EXISTS (
          SELECT FROM public.dream_receipts r WHERE r.mechanism_key='memory.file_catalogue'
            AND r.subject_id=CASE WHEN c.mail THEN concat(c.id,':',v.version,':',kind,':v1')
                ELSE concat(c.agent_id,':',c.file_sha256,':',kind,':v2') END))
), previews AS (
    SELECT lower(trim(split_part(c.mime,';',1))) AS media,lower(c.name) AS name,
           concat('file:',c.id,':',encode(sha256(convert_to(concat(c.source_version,':',c.binding_stamp,':',c.file_sha256,
               CASE WHEN lower(trim(split_part(c.mime,';',1)))='image/svg+xml' OR lower(c.name) LIKE '%.svg'
                    THEN ':svg-v1' ELSE '' END),'UTF8')),'hex')) AS subject,false AS attachment
    FROM live c WHERE c.linked AND c.file_sha256 IS NOT NULL
    UNION ALL
    SELECT lower(m.file_media_type),lower(m.title),concat('attachment:',a.id),true
    FROM public.document_attachments a JOIN public.memory_items m ON m.id=a.memory_item_id
      JOIN public.memory_items d ON d.id=a.document_id
    WHERE a.active AND m.deleted_at IS NULL AND d.deleted_at IS NULL
      AND (d.owner_agent_id IS NOT NULL OR d.owner_user_id IS NOT NULL)
), thumbnails AS (
    SELECT count(*) AS pending FROM previews p
    WHERE (media LIKE 'image/%' OR media LIKE 'video/%' OR media LIKE 'text/%'
       OR media IN ('application/pdf','application/json','application/xml','application/javascript',
          'model/gltf-binary','model/gltf+json','model/obj','application/x-wavefront-obj','model/stl','application/sla',
          'model/x.stl','application/x-stl','model/ply','application/ply','application/x-ply')
       OR name ~ '[.](doc|docx|odt|rtf|odg|odp|ppt|pptx|xls|xlsx|ods|glb|gltf|obj|stl|ply|pdf|svg)$'
       OR (attachment AND name LIKE '%.url'))
      AND NOT EXISTS (SELECT FROM public.dream_receipts r WHERE r.mechanism_key='memory.file_thumbnails' AND r.subject_id=p.subject)
), supported_files AS NOT MATERIALIZED (
    SELECT id,sha256 FROM public.files WHERE deleted_at IS NULL AND size_bytes<=33554432
      AND (media_type LIKE 'text/%' OR split_part(media_type,';',1)='application/pdf'
        OR name ~* '[.](doc|docx|odt|rtf|odg|odp|ppt|pptx|xls|xlsx|ods|pdf|md|html|htm|epub|txt|csv|tsv|json|xml)$')
), sources(kind,id,fingerprint) AS (
    SELECT 'document',id,content_hash FROM public.documents WHERE deleted_at IS NULL
      AND document_format NOT IN ('dataset','process') AND size_bytes<=33554432
    UNION ALL
    SELECT 'work',id,encode(sha256(convert_to(jsonb_build_array(objective,execution_result->'result')::text,'UTF8')),'hex')
    FROM public.work WHERE deleted_at IS NULL AND status IN ('SUCCESS','ERROR')
      AND messenger_message_id IS NULL AND messenger_connection_id IS NULL AND message_platform IS NULL
    UNION ALL
    SELECT 'stored',f.id,f.sha256 FROM supported_files f JOIN public.file_owners o ON o.file_id=f.id
    UNION ALL
    SELECT 'attachment',a.id,f.sha256 FROM supported_files f JOIN public.file_aliases a ON a.file_id=f.id
    WHERE EXISTS (SELECT FROM public.document_attachments t JOIN public.documents d ON d.id=t.document_id
                  WHERE t.active AND d.deleted_at IS NULL AND a.uri=concat('document://',t.document_id,'/attachments/',t.id))
    UNION ALL
    SELECT 'file',id,source_version FROM live WHERE searchable AND file_sha256 IS NOT NULL AND source_version IS NOT NULL
), stale AS (
    SELECT concat(s.kind,':',s.id,':',s.fingerprint) AS subject FROM sources s
    WHERE NOT EXISTS (
        SELECT FROM public.resource_index_sources i JOIN public.resource_index_contents c ON c.id=i.content_id
        WHERE i.source_kind=s.kind AND i.source_key=s.id AND i.fingerprint=s.fingerprint AND c.analysis_version=3)
    UNION ALL
    SELECT concat('vectors:',c.id,':',$4::text) FROM public.resource_index_contents c
    WHERE $4::text IS NOT NULL AND c.embedding_model_key IS DISTINCT FROM $4
      AND EXISTS(SELECT FROM public.resource_index_passages p WHERE p.content_id=c.id)
      AND EXISTS(SELECT FROM public.resource_index_sources i WHERE i.content_id=c.id)
), indexing AS (
    SELECT count(*) AS pending FROM stale s WHERE NOT EXISTS (
        SELECT FROM public.dream_receipts r WHERE r.mechanism_key='resource.index_current_content'
          AND r.status<>'success' AND r.subject_id=s.subject)
)
SELECT roots.pending+fingerprint_count.pending+analyses.pending,indexing.pending,thumbnails.pending
FROM roots,fingerprint_count,analyses,indexing,thumbnails
