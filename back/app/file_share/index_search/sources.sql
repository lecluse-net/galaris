, options AS (
    SELECT * FROM jsonb_to_record($2) o(
        kinds text[], topic_item uuid, keyword text, contact uuid, strict_scope bool, health bool,
        mail bool, model text, query text, lookup text, tokens text[], fields text, reference text, dated bool, bound int, from_date date, until_date date, dimension text, zone text)
), docs AS (
    SELECT id FROM (/* document rights */) rights WHERE node_kind='document'
), work_scope AS (
    SELECT CASE WHEN count(*)=1 THEN min(p.param_value) END AS level
    FROM public.connections c JOIN public.services s ON s.id=c.service_id
    LEFT JOIN public.connection_params p ON p.connection_id=c.id AND p.param_name='services.management_scope'
    WHERE c.agent_id=$1 AND c.active AND s.code='work'
), identities AS (
    SELECT CASE WHEN i.identity_kind='messenger' AND i.namespace='mail' THEN lower(i.external_id)
                WHEN i.identity_kind='galaris_user' AND u.is_active THEN lower(u.email) END AS address,
           i.contact_item_id
    FROM public.memory_contact_identities i JOIN public.memory_items m ON m.id=i.contact_item_id
    LEFT JOIN public.users u ON u.id=i.galaris_user_id
    WHERE i.owner_agent_id=$1 AND m.owner_agent_id=$1 AND m.deleted_at IS NULL
      AND m.managed_source_kind='messenger_contact' AND (SELECT contact IS NOT NULL FROM options)
), addresses AS (
    SELECT address FROM identities WHERE address IS NOT NULL GROUP BY address
    HAVING bool_and(contact_item_id=(SELECT contact FROM options))
), sources AS (
    SELECT s.*,d.title,d.revision,d.topic_id AS topic,d.keywords AS tags,
        d.summary_content AS summary,d.search_vector AS native_vector,
        NULL::uuid AS node,NULL::text AS binding,NULL::integer AS generation
    FROM public.resource_index_sources s JOIN public.documents d ON d.id=s.source_key
    JOIN docs ON docs.id=d.id
    WHERE s.source_kind='document' AND d.content_hash=s.fingerprint
      AND s.uri=concat(CASE WHEN d.document_format='data' THEN 'data://' ELSE 'document://' END,d.id)
    UNION ALL
    SELECT s.*,concat('work-',w.id,'.json'),w.revision,w.topic_id,NULL,NULL,NULL,NULL,NULL,NULL
    FROM public.resource_index_sources s JOIN public.work w ON w.id=s.source_key CROSS JOIN work_scope access
    WHERE s.source_kind='work' AND s.uri=concat('galaris://work/',w.id)
      AND w.deleted_at IS NULL AND w.status IN ('SUCCESS','ERROR') AND w.messenger_message_id IS NULL
      AND w.messenger_connection_id IS NULL AND w.message_platform IS NULL
      AND s.fingerprint=encode(sha256(convert_to(jsonb_build_array(w.objective,w.execution_result->'result')::text,'UTF8')),'hex')
      AND (w.agent_id=$1 OR w.requester_agent_id=$1 OR access.level='all'
        OR (access.level='team' AND EXISTS (
            SELECT FROM public.agent_team_peers m
            JOIN public.agents a ON a.id=m.peer_id AND a.deleted_at IS NULL
            WHERE m.agent_id=$1 AND m.peer_id=w.agent_id)))
    UNION ALL
    SELECT s.*,f.name,NULL,s.topic_id,NULL,NULL,NULL,NULL,NULL,NULL
    FROM public.resource_index_sources s JOIN public.files f ON f.id=s.source_key
    JOIN public.file_agent_access rights ON rights.file_id=f.id AND rights.agent_id=$1
        AND (rights.via_task OR rights.via_document OR (rights.via_chat AND EXISTS (
            SELECT FROM public.file_aliases source JOIN LATERAL (/* chat attachment */) proof ON proof.file_id=f.id
            WHERE source.file_id=f.id AND source.uri LIKE 'chat://%')) OR EXISTS (
            SELECT FROM public.file_owners owner WHERE owner.file_id=f.id AND owner.agent_id=$1))
    WHERE s.source_kind='stored' AND s.uri=concat('file://',f.id) AND s.fingerprint=f.sha256
      AND f.deleted_at IS NULL AND f.purged_at IS NULL AND f.backend='disk'
    UNION ALL
    SELECT s.*,f.name,NULL,s.topic_id,NULL,NULL,NULL,NULL,NULL,NULL
    FROM public.resource_index_sources s JOIN public.file_aliases alias ON alias.id=s.source_key AND alias.uri=s.uri
    JOIN public.files f ON f.id=alias.file_id AND f.sha256=s.fingerprint AND f.deleted_at IS NULL AND f.purged_at IS NULL AND f.backend='disk'
    JOIN public.file_agent_access rights ON rights.file_id=f.id AND rights.agent_id=$1 AND rights.in_document
    JOIN public.document_attachments a ON a.active AND a.id=f.id AND alias.uri=concat('document://',a.document_id,'/attachments/',a.id)
    JOIN docs ON docs.id=a.document_id WHERE s.source_kind='attachment'
    UNION ALL
    SELECT s.*,e.descriptor->>'name',NULL,s.topic_id,NULL,
        CASE WHEN e.enrichment_version=e.source_version THEN e.enrichment_text END,
        NULL,u.memory_node_id,e.binding_stamp,e.generation
    FROM public.resource_index_sources s
    JOIN public.file_catalog_entries e ON e.id=s.source_key AND e.present AND e.agent_id=$1
        AND e.uri=s.uri AND e.source_version=s.fingerprint
    JOIN live_bindings b ON b.connection_id=e.connection_id AND b.binding_stamp=e.binding_stamp
    JOIN public.memory_urls u ON u.id=e.memory_url_id AND u.url=e.uri
    WHERE s.source_kind='file'
      AND ((SELECT mail FROM options) OR e.uri COLLATE "C" !~ '^[^:]+://(mail/)?account/[0-9]+/indexed/')
), eligible AS (
    SELECT s.*,c.generated_summary,c.generated_keywords,c.embedding_model_key,proof.matched
    FROM sources s JOIN public.resource_index_contents c ON c.id=s.content_id
    CROSS JOIN options o
    CROSS JOIN LATERAL (
        SELECT c.analysis_version>=3 AND coalesce(bool_or(ev.address IN (SELECT address FROM addresses)) FILTER (WHERE subject),false)
         AND NOT coalesce(bool_or(ev.role='ambiguous' OR
             (subject AND (ev.address IS NULL OR ev.address NOT IN (SELECT address FROM addresses)))),false) AS matched
        FROM jsonb_to_recordset(c.contact_evidence) ev(role text,address text)
        CROSS JOIN LATERAL (SELECT ev.role='subject' OR (NOT o.health AND ev.role='customer') AS subject) roles
    ) proof
    WHERE s.source_kind=ANY(o.kinds)
      AND (o.topic_item IS NULL OR s.topic=(SELECT topic_id FROM public.memory_items WHERE id=o.topic_item))
      AND (o.keyword IS NULL OR c.generated_keywords @> jsonb_build_array(o.keyword) OR s.tags @> jsonb_build_array(o.keyword))
      AND (NOT o.strict_scope OR proof.matched)
)
