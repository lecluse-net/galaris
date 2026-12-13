-- Only source-owned fields can change on an existing node. In particular,
-- preserve acquired text, revisions, checksums and manually created links.
INSERT INTO public.memory_items AS m(
    id,node_kind,owner_agent_id,owner_user_id,title,resource_id,content,
    content_type,media_type,content_profile_version,content_hash,metadata,
    source_managed,read_only,deletion_protected,managed_source_kind,managed_source_ref)
VALUES(gen_random_uuid(),$1,$2,$3,$4,gen_random_uuid()::text,'','text','text/html',1,
       'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855',
       $5,true,true,true,$1,$6)
ON CONFLICT(managed_source_kind,managed_source_ref) DO UPDATE
SET owner_agent_id=excluded.owner_agent_id,owner_user_id=excluded.owner_user_id,
    title=excluded.title,deleted_at=NULL,deleted_by=NULL,
    metadata=CASE WHEN m.node_kind='folder' THEN excluded.metadata ELSE m.metadata END
WHERE m.node_kind=excluded.node_kind AND m.source_managed
RETURNING id
