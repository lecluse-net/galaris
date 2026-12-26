FROM public.file_owners o JOIN public.files f ON f.id=o.file_id
JOIN public.file_agent_access a ON a.file_id=f.id AND a.agent_id=o.agent_id
WHERE o.agent_id=$1 AND f.backend='disk' AND f.deleted_at IS NULL AND f.purged_at IS NULL
  AND ($2::uuid IS NULL OR f.id>$2)
