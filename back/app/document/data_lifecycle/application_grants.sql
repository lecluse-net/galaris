-- Consent belongs to a declaration and a specific host revision. Looking
-- up a legacy address must not grant access to the resolved Data document.
WITH resolved AS MATERIALIZED (
    SELECT b.*,coalesce(a.dataset_id,b.id) AS target
    FROM unnest($7::uuid[], $8::boolean[], $9::text[], $10::text[])
        WITH ORDINALITY AS b(id,legacy,app_key,binding,position)
    LEFT JOIN public.dataset_aliases a ON b.legacy AND a.legacy_document_id=b.id
), candidate AS (
    SELECT d.id,d.title,d.document_format,d.owner_user_id,d.owner_agent_id,d.share_id,
           d.read_only,s.global_access,s.group_access,false AS orphan_process
    FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
    WHERE d.id IN (SELECT target FROM resolved)
      AND d.document_format='data' AND d.content IS NOT NULL AND d.deleted_at IS NULL
      AND s.deleted_at IS NULL AND s.resource_kind='document'
), visible AS MATERIALIZED (
    SELECT candidate.id,candidate.title FROM candidate
    JOIN LATERAL (/* live document rights */) acl ON acl.allowed
)
SELECT c.access,v.title
FROM resolved r
LEFT JOIN visible v ON v.id=r.target
LEFT JOIN public.dataset_app_consents c
    ON c.document_id=$1 AND c.user_id=$2 AND c.app_key=r.app_key AND c.alias=r.binding
   AND c.dataset_id=r.id AND c.document_revision=$11 AND c.deleted_at IS NULL
ORDER BY r.position
