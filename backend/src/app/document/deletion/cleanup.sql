WITH resources(provider,pointer) AS (
    SELECT provider_code,resource_id FROM public.documents WHERE id=$1
    UNION
    SELECT summary_provider_code,summary_resource_id FROM public.documents WHERE id=$1
    UNION
    SELECT provider_code,resource_id FROM public.document_revisions WHERE document_id=$1
    UNION
    SELECT 'native',file::text FROM unnest($2::uuid[]) AS retired(file)
)
INSERT INTO public.document_automation_jobs(id,kind,idempotency_key,payload)
SELECT gen_random_uuid(),'resource_cleanup',
       encode(sha256(convert_to('document_cleanup:' || provider || ':' || pointer || ':' || $1::uuid, 'UTF8')), 'hex'),
       jsonb_build_object('provider', provider, 'pointer', pointer)
FROM resources WHERE pointer <> ''
ORDER BY provider,pointer
ON CONFLICT(idempotency_key) DO NOTHING
