-- Unlike a user catalogue query, retention covers all active connections,
-- including excluded ones for root markers. Hash persisted configuration once.
WITH bindings AS MATERIALIZED (
    SELECT c.id,c.agent_id,s.code,
        encode(sha256(convert_to(jsonb_build_array(s.file_share_config,s.global_params,
            s.connection_schema,s.mcp_config,p.snapshot)::text,'UTF8')),'hex') AS stamp,
        CASE WHEN (s.global_params#>>'{services.fileindexing,forced}')::boolean AND g.value IS NOT NULL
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
), diagnostics AS (
    DELETE FROM public.file_index_runs r
    WHERE r.status NOT IN ('queued','running','retry')
      AND r.updated_at<transaction_timestamp()-interval '720 hours'
      AND (NOT EXISTS (
            SELECT FROM bindings b WHERE b.id=r.connection_id AND r.binding_stamp=b.stamp
              AND r.runtime='internal' AND r.root_uri=b.code||'://'
          ) OR EXISTS (
            SELECT FROM public.file_index_runs newer
            WHERE newer.connection_id=r.connection_id AND newer.binding_stamp=r.binding_stamp
              AND newer.runtime=r.runtime AND newer.root_uri=r.root_uri AND newer.started_at>r.started_at
          ))
), retired AS (
    SELECT s.id FROM public.resource_index_sources s
    WHERE NOT CASE s.source_kind
        WHEN 'document' THEN EXISTS (
            SELECT FROM public.documents d WHERE d.id=s.source_key AND d.deleted_at IS NULL
              AND d.content_hash=s.fingerprint
        )
        WHEN 'work' THEN EXISTS (
            SELECT FROM public.work w WHERE w.id=s.source_key AND w.deleted_at IS NULL
              AND w.status IN ('SUCCESS','ERROR') AND w.messenger_message_id IS NULL
              AND w.messenger_connection_id IS NULL AND w.message_platform IS NULL
              AND s.fingerprint=encode(sha256(convert_to(jsonb_build_array(
                  w.objective,w.execution_result->'result')::text,'UTF8')),'hex')
        )
        WHEN 'file' THEN EXISTS (
            SELECT FROM public.file_catalog_entries e JOIN bindings b ON b.id=e.connection_id
              AND b.agent_id=e.agent_id AND b.stamp=e.binding_stamp AND b.mode IN ('known_uris','recursive')
            WHERE e.id=s.source_key AND e.present AND e.uri=s.uri AND e.source_version=s.fingerprint
              AND (b.mail_allowed OR e.uri COLLATE "C" !~ '^[^:]+://(mail/)?account/[0-9]+/indexed/')
        )
        WHEN 'stored' THEN EXISTS (
            SELECT FROM public.files f JOIN public.file_owners o ON o.file_id=f.id
            WHERE f.id=s.source_key AND f.deleted_at IS NULL AND f.sha256=s.fingerprint
        )
        WHEN 'attachment' THEN EXISTS (
            SELECT FROM public.file_aliases a JOIN public.files f ON f.id=a.file_id
            JOIN public.document_attachments att ON att.active
              AND a.uri=concat('document://',att.document_id,'/attachments/',att.id)
            JOIN public.documents d ON d.id=att.document_id AND d.deleted_at IS NULL
            WHERE a.id=s.source_key AND f.deleted_at IS NULL AND f.sha256=s.fingerprint
        )
        ELSE false
    END
    ORDER BY s.id LIMIT 500 FOR UPDATE OF s SKIP LOCKED
)
DELETE FROM public.resource_index_sources s USING retired r WHERE s.id=r.id
