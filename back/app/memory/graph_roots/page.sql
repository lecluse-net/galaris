WITH refs AS MATERIALIZED (/* document rights */),
eligible AS MATERIALIZED (
    SELECT m.id, m.activity_at, m.lock_version, m.node_kind, m.primary_url,
        CASE WHEN m.managed_source_kind IN ('topic','messenger_contact')
            OR (m.node_kind='directory' AND m.primary_url ~* '^[a-z][a-z0-9+.-]*:///?$') THEN 0
            WHEN m.node_kind IN ('folder','directory') THEN 1
            WHEN m.node_kind='document' THEN 2 ELSE 3 END AS role_rank
    FROM public.memory_items m
    /* graph filters */
      AND m.deleted_at IS NULL
),
/* page selection */,
endpoints AS (
    SELECT id FROM selected
    UNION SELECT source_item_id FROM page_edges
    UNION SELECT target_item_id FROM page_edges
    UNION SELECT $6::uuid
    UNION SELECT unnest($7::uuid[])
), versions AS (
    SELECT e.id,e.lock_version FROM endpoints p JOIN eligible e ON p.id=e.id
), nodes AS (
    SELECT s.id,min(s.ord) AS ord FROM selected s GROUP BY s.id
), adjacent AS (
    SELECT l.source_item_id AS id,l.target_item_id AS neighbor,
        (l.relation_type='parent_of' AND NOT l.suggested) AS child
    FROM public.memory_links l JOIN nodes n ON n.id=l.source_item_id
    JOIN eligible e ON e.id=l.target_item_id WHERE l.deleted_at IS NULL
    UNION ALL
    SELECT l.target_item_id,l.source_item_id,false
    FROM public.memory_links l JOIN nodes n ON n.id=l.target_item_id
    JOIN eligible e ON e.id=l.source_item_id WHERE l.deleted_at IS NULL
    UNION ALL
    SELECT e.item_id,e.context_node_id,false FROM public.memory_context_edges e
    JOIN nodes n ON n.id=e.item_id JOIN public.memory_context_nodes c ON c.id=e.context_node_id
    WHERE c.owner_agent_id=$1
), counts AS (
    SELECT id,count(DISTINCT neighbor) AS relations,
        count(DISTINCT neighbor) FILTER (WHERE child) AS children FROM adjacent GROUP BY id
), items AS (
    SELECT n.ord, jsonb_build_object(
        'id',m.id,'resource_media_type',CASE WHEN m.node_kind='attachment' THEN m.file_media_type END,
        'resource_uri',CASE WHEN m.node_kind IN ('attachment','directory') THEN m.primary_url END,
        'node_kind',m.node_kind,'entity_kind',CASE
            WHEN m.node_kind<>'memory' THEN m.node_kind
            WHEN m.managed_source_kind='topic' THEN 'topic'
            WHEN m.managed_source_kind='messenger_contact' THEN 'contact' ELSE 'memory' END,
        'owner_agent_id',m.owner_agent_id,'title',coalesce(d.title,m.title),
        'visibility',coalesce(d.visibility,CASE WHEN m.source_managed AND m.owner_agent_id IS NULL
            AND m.owner_user_id IS NULL THEN 'public' ELSE 'private' END),
        'source_managed',m.source_managed,'access_count',m.access_count,
        'last_accessed_at',m.last_accessed_at,'created_at',m.created_at,'updated_at',m.updated_at,
        'activity_at',m.activity_at,'has_relations',c.relations IS NOT NULL,
        'relation_count',coalesce(c.relations,0),
        'children_count',CASE WHEN (SELECT children FROM page_info) THEN coalesce(c.children,0) ELSE 0 END
    ) AS node
    FROM versions v JOIN public.memory_items m ON m.id=v.id
    LEFT JOIN public.documents d ON d.id=m.id AND m.node_kind='document'
    LEFT JOIN nodes n ON n.id=m.id LEFT JOIN counts c ON c.id=m.id
    WHERE n.id IS NOT NULL OR m.id=ANY($7)
), conversations_page AS (
    SELECT e.ord, jsonb_build_object('id',n.id,'resource_media_type',NULL,'resource_uri',NULL,
        'node_kind','conversation','entity_kind','conversation','owner_agent_id',n.owner_agent_id,
        'title',n.title,'visibility','private','source_managed',true,'access_count',0,
        'last_accessed_at',NULL,'created_at',n.created_at,'updated_at',n.updated_at,
        'activity_at',n.activity_at,'has_relations',true,'relation_count',
            CASE WHEN $6 IS NULL THEN (SELECT count(*) FROM public.memory_context_edges c WHERE c.context_node_id=n.id)
            ELSE 1 END,'children_count',0) AS node
    FROM (SELECT context_node_id,min(ord) AS ord FROM contexts GROUP BY context_node_id) e
    JOIN public.memory_context_nodes n ON n.id=e.context_node_id WHERE n.owner_agent_id=$1
)
SELECT jsonb_build_object(
    'versions',coalesce((SELECT jsonb_object_agg(id,lock_version) FROM versions),'{}'),
    'found',found,'has_more',has_more,'edges_truncated',edges_truncated,'next_cursor',next_cursor,
    'nodes',coalesce((SELECT jsonb_agg(node ORDER BY ord) FROM items WHERE ord IS NOT NULL),'[]')
        || coalesce((SELECT jsonb_agg(node ORDER BY ord) FROM conversations_page),'[]'),
    'extras',coalesce((SELECT jsonb_agg(node ORDER BY node->>'id') FROM items WHERE ord IS NULL),'[]'),
    'edges',coalesce((SELECT jsonb_agg(to_jsonb(e)-'ord' ORDER BY ord) FROM page_edges e),'[]')
        || coalesce((SELECT jsonb_agg(jsonb_build_object('id',id,'source_item_id',context_node_id,
            'target_item_id',item_id,'relation_type',relation_type,'confidence',1.0,'suggested',false)
            ORDER BY ord) FROM contexts),'[]')
) FROM page_info
