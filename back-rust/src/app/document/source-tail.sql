           || jsonb_build_object('source_refs', ARRAY(
               SELECT s.source_ref FROM public.document_sources s WHERE s.document_id=d.id ORDER BY s.created_at,s.id
           )) END AS detail
FROM access a
LEFT JOIN public.documents d ON d.id = a.id AND a.allowed
    AND COALESCE($7::integer, a.revision) = a.revision
LEFT JOIN public.document_revisions r ON r.document_id = a.id AND a.allowed
    AND $7 <> a.revision AND r.revision = $7
