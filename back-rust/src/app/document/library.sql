WITH RECURSIVE request AS MATERIALIZED (
    SELECT * FROM jsonb_to_record($7::jsonb) AS f(
        query text,keyword text,document_ids uuid[],topic_id uuid,
        topic_classification text,agent_classification text,without_keywords boolean,
        document_format text,"limit" bigint,"offset" bigint,tag_id uuid,parent_document_id uuid,
        include_descendants boolean,include_owners boolean,include_keywords boolean,
        include_tree_ranges boolean,tree_range_size bigint,classification text,owner_kind text,
        owner integer,created_from timestamptz,created_until timestamptz,
        updated_from timestamptz,updated_until timestamptz
    )
), candidates_for_read AS MATERIALIZED (
    SELECT d.id,d.document_format,d.owner_agent_id,d.owner_user_id,d.share_id,
           d.read_only,s.global_access,s.group_access,false AS orphan_process
    FROM public.documents d
    JOIN public.share_configs s ON s.id=d.share_id AND s.resource_kind='document'
    WHERE d.deleted_at IS NULL AND s.deleted_at IS NULL
      AND d.document_format NOT IN ('dataset','process')
      AND (d.valid_from IS NULL OR d.valid_from <= $1)
      AND (d.valid_until IS NULL OR d.valid_until > $1)
), visible AS MATERIALIZED (
    -- A catalogue may show an archived Agent branch to a global manager,
    -- but entries and facets require an actual human or live Agent read grant.
    SELECT candidate.* FROM candidates_for_read candidate
    JOIN LATERAL (/* live document ACL */) acl ON acl.allowed
), personal_tags AS MATERIALIZED (
    SELECT id,parent_id,name,icon,position,memory_item_id FROM public.document_tags
    WHERE user_id=$2 AND deleted_at IS NULL
), placements AS MATERIALIZED (
    SELECT a.document_id,t.id AS tag_id,a.position
    FROM public.document_tag_assignments a JOIN personal_tags t ON t.id=a.tag_id
    JOIN visible v ON v.id=a.document_id
), nesting AS MATERIALIZED (
    SELECT n.document_id,n.parent_document_id,n.position FROM public.document_nesting n
    JOIN visible parent ON parent.id=n.parent_document_id
    JOIN visible child ON child.id=n.document_id
    WHERE n.user_id=$2
), branch_allowed AS (
    SELECT (f.tag_id IS NULL OR EXISTS (SELECT FROM personal_tags t WHERE t.id=f.tag_id))
       AND (f.parent_document_id IS NULL OR EXISTS (SELECT FROM visible v WHERE v.id=f.parent_document_id)) AS ok
    FROM request f
), branch_tags(id) AS (
    SELECT t.id FROM personal_tags t JOIN request f ON t.id=f.tag_id
    UNION
    SELECT t.id FROM personal_tags t JOIN branch_tags p ON t.parent_id=p.id
    JOIN request f ON f.include_descendants
), branch_seed(id) AS (
    SELECT p.document_id FROM placements p JOIN branch_tags t ON p.tag_id=t.id
    UNION
    SELECT n.document_id FROM nesting n JOIN request f ON n.parent_document_id=f.parent_document_id
), branch_documents(id) AS (
    SELECT id FROM branch_seed
    UNION
    SELECT n.document_id FROM nesting n JOIN branch_documents p ON n.parent_document_id=p.id
    JOIN request f ON f.include_descendants
), filtered AS MATERIALIZED (
    SELECT d.id,d.title,lower(d.title) AS folded_title,d.document_format,d.created_at,
           COALESCE(d.updated_at,d.created_at) AS effective_update,
           CASE WHEN f.tag_id IS NOT NULL THEN COALESCE(in_tag.position,0)
                WHEN f.parent_document_id IS NOT NULL THEN COALESCE(in_parent.position,0)
                ELSE COALESCE(personal.position,0) END AS position
    FROM visible v JOIN public.documents d ON d.id=v.id
    CROSS JOIN request f JOIN branch_allowed branch ON branch.ok
    LEFT JOIN public.document_list_positions personal ON personal.document_id=d.id AND personal.user_id=$2
    LEFT JOIN placements in_tag ON in_tag.document_id=d.id AND in_tag.tag_id=f.tag_id
    LEFT JOIN nesting in_parent ON in_parent.document_id=d.id AND in_parent.parent_document_id=f.parent_document_id
    CROSS JOIN LATERAL (SELECT
        EXISTS(SELECT FROM placements p WHERE p.document_id=d.id) AS in_folder,
        EXISTS(SELECT FROM nesting n WHERE n.document_id=d.id) AS nested,
        COALESCE(personal.at_root,false) AS at_root
    ) pos
    WHERE (f.document_ids IS NULL OR d.id=ANY(f.document_ids))
      AND (f.topic_id IS NULL OR d.topic_id=f.topic_id)
      AND (f.topic_classification='all' OR (d.topic_id IS NOT NULL)=(f.topic_classification='classified'))
      AND (f.agent_classification='all' OR (d.owner_agent_id IS NOT NULL)=(f.agent_classification='classified'))
      AND (NOT f.without_keywords OR jsonb_array_length(d.keywords)=0)
      AND (f.document_format IS NULL OR d.document_format=f.document_format)
      AND (f.keyword IS NULL OR d.keywords @> jsonb_build_array(f.keyword))
      AND (f.query='' OR d.search_vector @@ websearch_to_tsquery('simple',f.query)
           OR d.title ILIKE '%' || f.query || '%' OR d.search_text ILIKE '%' || f.query || '%')
      AND (f.created_from IS NULL OR d.created_at >= f.created_from)
      AND (f.created_until IS NULL OR d.created_at < f.created_until)
      AND (f.updated_from IS NULL OR COALESCE(d.updated_at,d.created_at) >= f.updated_from)
      AND (f.updated_until IS NULL OR COALESCE(d.updated_at,d.created_at) < f.updated_until)
      AND (f.owner_kind IS NULL OR CASE f.owner_kind WHEN 'agent'
           THEN d.owner_agent_id IS NOT NULL AND (f.owner IS NULL OR d.owner_agent_id=f.owner)
           ELSE d.owner_user_id IS NOT NULL AND (f.owner IS NULL OR d.owner_user_id=f.owner) END)
      AND ((f.tag_id IS NULL AND f.parent_document_id IS NULL)
           OR EXISTS (SELECT FROM branch_documents b WHERE b.id=d.id))
      AND CASE f.classification
          WHEN 'root' THEN pos.at_root AND NOT pos.in_folder AND NOT pos.nested
          WHEN 'classified' THEN f.tag_id IS NOT NULL OR f.parent_document_id IS NOT NULL
                  OR pos.at_root OR pos.in_folder OR pos.nested
          WHEN 'unclassified' THEN NOT (pos.at_root OR pos.in_folder OR pos.nested)
          ELSE true END
), bounds AS (
    SELECT (SELECT count(*) FROM filtered) AS total,f."offset" AS start,
           f.tree_range_size, f.include_tree_ranges FROM request f
), range_bounds AS (
    SELECT start,
           LEAST(total::numeric,start::numeric+tree_range_size)::bigint AS finish
    FROM bounds WHERE include_tree_ranges
), range_dimensions AS (
    SELECT start,finish,power(100::numeric,
        greatest(1,ceil(log(100::numeric,greatest(finish-start,1)::numeric))-1))::bigint AS size
    FROM range_bounds WHERE finish-start>100
), ranked AS (
    SELECT f.title,row_number() OVER (ORDER BY /* ordering */)-1 AS ordinal
    FROM filtered f WHERE EXISTS (SELECT FROM range_dimensions)
), range_rows AS (
    SELECT row.title,row.ordinal,b.size,b.start+((row.ordinal-b.start)/b.size)*b.size AS range_start,
           b.finish
    FROM ranked row CROSS JOIN range_dimensions b WHERE row.ordinal>=b.start AND row.ordinal<b.finish
), tree_ranges AS (
    SELECT range_start AS "offset",size,
           max(title) FILTER (WHERE ordinal=range_start) AS first_title,
           max(title) FILTER (WHERE ordinal=LEAST(finish::numeric,range_start::numeric+size)-1) AS last_title
    FROM range_rows GROUP BY range_start,size
), page AS MATERIALIZED (
    SELECT f.* FROM filtered f ORDER BY /* ordering */
    LIMIT (SELECT "limit" FROM request) OFFSET (SELECT "offset" FROM request)
), ordered_page AS (
    SELECT f.*,row_number() OVER (ORDER BY /* ordering */) AS rank FROM page f
), items AS (
    SELECT p.rank,jsonb_build_object(
        'item',(/* public fields */),
        'parent_document_id',(SELECT n.parent_document_id FROM nesting n WHERE n.document_id=d.id),
        'children_count',(SELECT count(*) FROM nesting n WHERE n.parent_document_id=d.id),
        'position',p.position,
        'tags',COALESCE((SELECT jsonb_agg(jsonb_build_object('id',t.id,'name',t.name,
            'parent_id',t.parent_id,'icon',t.icon,'position',t.position,'memory_item_id',t.memory_item_id)
            ORDER BY lower(t.name),t.id) FROM placements where_doc JOIN personal_tags t ON t.id=where_doc.tag_id
            WHERE where_doc.document_id=d.id),'[]'::jsonb),
        'owner_label',CASE WHEN d.owner_agent_id IS NOT NULL
             THEN COALESCE(NULLIF(btrim(concat(agent.first_name,' ',agent.last_name)),''),agent.code,'')
             ELSE COALESCE(NULLIF(human.display_name,''),human.email,'') END,
        'user_access',jsonb_build_object('can_read',a.human_read,'can_write',a.human_write),
        'agent_ids',a.agent_ids,'writable_agent_ids',a.writable_agent_ids
    ) AS item
    FROM ordered_page p JOIN public.documents d ON d.id=p.id
    JOIN visible candidate ON candidate.id=p.id
    JOIN LATERAL (
        SELECT candidate.global_access, acl.* FROM (/* page actor ACL */) acl
    ) a ON a.allowed
    LEFT JOIN public.agents agent ON agent.id=d.owner_agent_id AND agent.deleted_at IS NULL
    LEFT JOIN public.users human ON human.id=d.owner_user_id
), facet_words AS (
    SELECT DISTINCT btrim(word.keyword) AS keyword
    FROM request f JOIN visible v ON f.include_keywords JOIN public.documents d ON d.id=v.id
    CROSS JOIN LATERAL jsonb_array_elements_text(d.keywords) AS word(keyword)
    WHERE btrim(word.keyword)<>''
), facet_owners AS (
    SELECT 'agent' AS kind,a.id,COALESCE(NULLIF(btrim(concat(a.first_name,' ',a.last_name)),''),a.code) AS label,
           '' AS subtitle, NULL::text AS avatar_url,a.avatar IS NOT NULL AS has_avatar,false AS is_current_user
    FROM request f JOIN public.agents a ON f.include_owners AND a.deleted_at IS NULL
    WHERE EXISTS (SELECT FROM visible v WHERE v.owner_agent_id=a.id)
    UNION ALL
    SELECT 'user',u.id,COALESCE(NULLIF(u.display_name,''),u.email),'',
           CASE WHEN u.avatar_key IS NOT NULL AND u.avatar_mime_type IS NOT NULL
                THEN '/api/auth/avatars/' || u.avatar_key END,false,u.id=$2
    FROM request f JOIN public.users u ON f.include_owners
    WHERE u.id=$2 OR EXISTS (SELECT FROM visible v WHERE v.owner_user_id=u.id)
)
SELECT (SELECT ok FROM branch_allowed) AS branch_allowed,(SELECT total FROM bounds) AS total,
       COALESCE((SELECT jsonb_agg(item ORDER BY rank) FROM items),'[]'::jsonb) AS entries,
       ARRAY(SELECT keyword FROM facet_words) AS keywords,
       COALESCE((SELECT jsonb_agg(to_jsonb(o)) FROM facet_owners o),'[]'::jsonb) AS owners,
       COALESCE((SELECT jsonb_agg(to_jsonb(r) ORDER BY r."offset") FROM tree_ranges r),'[]'::jsonb) AS tree_ranges
