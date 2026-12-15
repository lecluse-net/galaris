WITH accessible AS MATERIALIZED (
    SELECT candidate.id, NOT candidate.read_only AND acl.can_write AS can_write,
           ($7 OR coalesce(candidate.owner_user_id=$2,false) OR EXISTS (
               SELECT FROM public.agents owner WHERE owner.id=candidate.owner_agent_id
                 AND owner.deleted_at IS NULL AND ($5 OR owner.user_id=$2)
           )) AS can_manage
    FROM (
        SELECT d.id, d.document_format, d.owner_user_id, d.owner_agent_id, d.share_id,
               d.read_only, s.global_access, s.group_access, false AS orphan_process
        FROM public.documents d
        JOIN public.share_configs s ON s.id = d.share_id AND s.resource_kind = 'document'
        WHERE d.document_format = 'data' AND d.deleted_at IS NULL
          AND s.deleted_at IS NULL AND d.content IS NOT NULL
          AND ($13::integer IS NULL OR d.owner_agent_id = $13)
          AND ($11::boolean IS NULL OR (
              CASE WHEN $11 THEN d.owner_agent_id ELSE d.owner_user_id END IS NOT NULL
              AND ($12::integer IS NULL OR
                    CASE WHEN $11 THEN d.owner_agent_id ELSE d.owner_user_id END = $12)
          ))
          AND ($14::timestamptz IS NULL OR d.created_at >= $14)
          AND ($15::timestamptz IS NULL OR d.created_at < $15)
          AND ($16::timestamptz IS NULL OR COALESCE(d.updated_at,d.created_at) >= $16)
          AND ($17::timestamptz IS NULL OR COALESCE(d.updated_at,d.created_at) < $17)
          AND ($10::text IS NULL OR d.keywords @> jsonb_build_array($10))
    ) candidate
    JOIN (/* catalogue rights */) acl ON acl.share_id=candidate.share_id
), valid_placements AS (
    SELECT a.dataset_id, a.tag_id, a.position
    FROM public.dataset_tag_assignments a
    JOIN public.dataset_tags t ON t.id = a.tag_id AND t.user_id = $2 AND t.deleted_at IS NULL
), filtered AS MATERIALIZED (
    SELECT d.id, a.can_write, a.can_manage, look.icon, COALESCE(look.at_root, false) AS at_root,
           CASE WHEN $1::uuid IS NULL THEN COALESCE(look.position, 0)
                ELSE placement.position END AS position,
           lower(d.title) AS folded_title, d.created_at,
           COALESCE(d.updated_at,d.created_at) AS effective_update
    FROM accessible a
    JOIN public.documents d ON d.id = a.id
    LEFT JOIN public.dataset_appearances look ON look.user_id = $2 AND look.dataset_id = d.id
    LEFT JOIN valid_placements placement ON placement.dataset_id = d.id AND placement.tag_id = $1
    WHERE ($1 IS NULL OR placement.tag_id IS NOT NULL)
      AND (CASE $9::text
           WHEN 'all' THEN true
           WHEN 'root' THEN COALESCE(look.at_root, false)
                AND NOT EXISTS(SELECT FROM valid_placements p WHERE p.dataset_id = d.id)
           ELSE (COALESCE(look.at_root, false)
                OR EXISTS(SELECT FROM valid_placements p WHERE p.dataset_id = d.id)) = ($9 = 'classified')
          END)
      AND ($8::text = '' OR
           to_tsvector('simple', concat_ws(' ', d.title, COALESCE(d.summary_content, ''),
                         d.keywords::text, d.content)) @@ websearch_to_tsquery('simple', $8)
           OR strpos(lower(d.title),lower($8)) > 0
           OR strpos(lower(d.content),lower($8)) > 0)
), page AS (
    SELECT f.*, row_number() OVER (ORDER BY /* ordering */) AS rank
    FROM filtered f
    ORDER BY /* ordering */
    LIMIT $18 OFFSET $19
), items AS (
    SELECT p.rank, jsonb_build_object(
        'id',d.id, 'uri','data://' || d.id, 'title',d.title, 'topic_id',d.topic_id,
        'revision',d.revision, 'lock_version',d.lock_version,
        'owner_agent_id',d.owner_agent_id, 'owner_user_id',d.owner_user_id,
        'global_access',s.global_access, 'group_access',s.group_access,
        'keywords',d.keywords, 'metadata',d.metadata, 'read_only',d.read_only,
        'size',octet_length(d.content),
        'checksum',encode(sha256(convert_to(d.content,'UTF8')),'hex'),
        'summary_content',d.summary_content, 'summary_pending',d.summary_pending,
        'summary_media_type',d.summary_media_type,
        'can_write',p.can_write, 'can_manage',p.can_manage, 'can_delete',p.can_manage,
        'created_at',d.created_at, 'updated_at',d.updated_at,
        'icon',p.icon, 'at_root',p.at_root,
        'tag_ids', COALESCE((SELECT jsonb_agg(placement.tag_id ORDER BY placement.tag_id)
                      FROM valid_placements placement WHERE placement.dataset_id = d.id), '[]'::jsonb)
    ) AS item
    FROM page p
    JOIN public.documents d ON d.id = p.id
    JOIN public.share_configs s ON s.id = d.share_id
)
SELECT (SELECT count(*) FROM filtered), COALESCE(jsonb_agg(item ORDER BY rank),'[]'::jsonb) FROM items
