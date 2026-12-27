WITH refs AS MATERIALIZED (/* document rights */),
eligible AS MATERIALIZED (
    SELECT m.id, m.activity_at, m.node_kind, m.primary_url,
        CASE WHEN m.managed_source_kind IN ('topic','messenger_contact')
            OR (m.node_kind='directory' AND m.primary_url ~* '^[a-z][a-z0-9+.-]*:///?$') THEN 0
            WHEN m.node_kind IN ('folder','directory') THEN 1
            WHEN m.node_kind='document' THEN 2 ELSE 3 END AS role_rank
    FROM public.memory_items m
    /* graph filters */
      AND m.deleted_at IS NULL
),
indexed_links AS MATERIALIZED (/* indexed links */),
graph_links AS NOT MATERIALIZED (
    SELECT id,source_item_id,target_item_id,relation_type,confidence,suggested,created_at
    FROM public.memory_links WHERE deleted_at IS NULL
    UNION ALL
    SELECT id,source_item_id,target_item_id,'same_order',1::float8,false,'-infinity'::timestamptz
    FROM indexed_links
),
/* page selection */,
nodes AS (
    SELECT s.id,min(s.ord) AS ord FROM selected s GROUP BY s.id
), adjacent AS (
    SELECT l.source_item_id AS id,l.target_item_id AS neighbor,
        (l.relation_type='parent_of' AND NOT l.suggested) AS child
    FROM graph_links l JOIN nodes n ON n.id=l.source_item_id
    JOIN eligible e ON e.id=l.target_item_id
    UNION ALL
    SELECT l.target_item_id,l.source_item_id,false
    FROM graph_links l JOIN nodes n ON n.id=l.target_item_id
    JOIN eligible e ON e.id=l.source_item_id
    UNION ALL
    SELECT e.item_id,e.context_node_id,false FROM public.memory_context_edges e
    JOIN nodes n ON n.id=e.item_id JOIN public.memory_context_nodes c ON c.id=e.context_node_id
    WHERE c.owner_agent_id=$1
), counts AS (
    SELECT id,count(DISTINCT neighbor) AS relations,
        count(DISTINCT neighbor) FILTER (WHERE child) AS children FROM adjacent GROUP BY id
), items AS (
    SELECT n.id, n.ord, jsonb_build_object(
        'id',m.id,'node_kind',m.node_kind,'entity_kind',CASE
            WHEN m.node_kind<>'memory' THEN m.node_kind
            WHEN m.managed_source_kind='topic' THEN 'topic'
            WHEN m.managed_source_kind='messenger_contact' THEN 'contact' ELSE 'memory' END,
        'title',coalesce(d.title,m.title),
        'visibility',coalesce(d.visibility,CASE WHEN m.source_managed AND m.owner_agent_id IS NULL
            AND m.owner_user_id IS NULL THEN 'public' ELSE 'private' END),
        'source_managed',m.source_managed,'access_count',m.access_count,'activity_at',m.activity_at,
        'relation_count',coalesce(c.relations,0),
        'children_count',CASE WHEN (SELECT children FROM page_info) THEN coalesce(c.children,0) ELSE 0 END
    ) || CASE WHEN ($2::jsonb->>'geometry_3d')::boolean THEN
        CASE WHEN m.node_kind='directory' THEN jsonb_build_object(
            'resource_scheme',split_part(m.primary_url,'://',1),
            'resource_root',m.primary_url ~* '^[a-z][a-z0-9+.-]*:///?$')
        WHEN m.node_kind='attachment' THEN
            jsonb_build_object('resource_media_type',m.file_media_type,'resource_uri',m.primary_url)
        WHEN m.node_kind='file' THEN
            jsonb_build_object('resource_media_type',m.file_media_type)
        ELSE '{}'::jsonb END
    ELSE jsonb_build_object(
        'resource_media_type',CASE WHEN m.node_kind='attachment' THEN m.file_media_type END,
        'resource_uri',CASE WHEN m.node_kind IN ('attachment','directory') THEN m.primary_url END,
        'owner_agent_id',m.owner_agent_id,'has_relations',c.relations IS NOT NULL,
        'last_accessed_at',m.last_accessed_at,'created_at',m.created_at,'updated_at',m.updated_at
    ) END AS node
    FROM nodes n JOIN public.memory_items m ON m.id=n.id
    LEFT JOIN public.documents d ON d.id=m.id AND m.node_kind='document'
    LEFT JOIN counts c ON c.id=m.id
), conversations_page AS (
    SELECT n.id, e.ord, jsonb_build_object('id',n.id,
        'node_kind','conversation','entity_kind','conversation',
        'title',n.title,'visibility','private','source_managed',true,'access_count',0,
        'activity_at',n.activity_at,'relation_count',
            CASE WHEN $6::uuid IS NULL THEN (SELECT count(*) FROM public.memory_context_edges c WHERE c.context_node_id=n.id)
            ELSE 1 END,'children_count',0)
        || CASE WHEN ($2::jsonb->>'geometry_3d')::boolean THEN '{}'::jsonb ELSE jsonb_build_object(
            'resource_media_type',NULL,'resource_uri',NULL,'owner_agent_id',n.owner_agent_id,
            'last_accessed_at',NULL,'created_at',n.created_at,'updated_at',n.updated_at,
            'has_relations',true) END AS node
    FROM (SELECT context_node_id,min(ord) AS ord FROM contexts GROUP BY context_node_id) e
    JOIN public.memory_context_nodes n ON n.id=e.context_node_id WHERE n.owner_agent_id=$1
), points AS (
    SELECT p.node_key, jsonb_build_array(p.x,p.y,p.z) AS xyz
    FROM public.memory_graph_views v JOIN public.memory_graph_positions p ON p.view_id=v.id
    WHERE ($2::jsonb->>'geometry_3d')::boolean AND v.agent_id=$1 AND v.user_id=$7 AND v.context_key=$8
      AND p.layout_version=$9 AND abs(p.x)< 'Infinity'::float8 AND abs(p.y)< 'Infinity'::float8 AND abs(p.z)< 'Infinity'::float8
      AND p.node_key IN (SELECT id FROM items UNION ALL SELECT id FROM conversations_page)
)
SELECT jsonb_build_object(
    'points',coalesce((SELECT jsonb_object_agg(node_key,xyz) FROM points),'{}'),
    'found',found,'has_more',has_more,'edges_truncated',edges_truncated,'next_cursor',next_cursor,
    'nodes',coalesce((SELECT jsonb_agg(node ORDER BY ord) FROM items),'[]')
        || coalesce((SELECT jsonb_agg(node ORDER BY ord) FROM conversations_page),'[]'),
    'edges',coalesce((SELECT jsonb_agg(to_jsonb(e)-'ord' ORDER BY ord) FROM page_edges e),'[]')
        || coalesce((SELECT jsonb_agg(jsonb_build_object('id',id,'source_item_id',context_node_id,
            'target_item_id',item_id,'relation_type',relation_type,'confidence',1.0,'suggested',false)
            ORDER BY ord) FROM contexts),'[]')
) FROM page_info
