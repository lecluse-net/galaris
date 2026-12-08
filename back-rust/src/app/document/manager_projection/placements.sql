SELECT t.user_id, t.parent_id AS parent, true AS parent_tag,
       t.id AS child, true AS child_tag
FROM public.document_tags t JOIN public.document_tags p ON p.id=t.parent_id
WHERE t.user_id=ANY($1) AND p.deleted_at IS NULL AND t.deleted_at IS NULL
UNION ALL
SELECT t.user_id, t.id, true, a.document_id, false
FROM public.document_tag_assignments a JOIN public.document_tags t ON t.id=a.tag_id
WHERE t.user_id=ANY($1) AND t.deleted_at IS NULL
UNION ALL
SELECT n.user_id, n.parent_document_id, false, n.document_id, false
FROM public.document_nesting n WHERE n.user_id=ANY($1)
