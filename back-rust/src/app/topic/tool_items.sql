WITH candidates AS (
    SELECT 'work'::text AS item_type,id AS item_id,label AS title,
           left(coalesce(objective,''),4000) AS preview,created_at,
           jsonb_build_object('status',status,'agent_id',agent_id,'revision',revision) AS metadata
    FROM public.work WHERE agent_id=$5 AND topic_id=$1 AND deleted_at IS NULL AND ($2 IS NULL OR $2='work')
    UNION ALL
    SELECT 'message',id,direction||' message',left(text,4000),created_at,
           jsonb_build_object('direction',direction,'platform',platform,'status',status,'connection_id',connection_id)
    FROM public.messenger_messages WHERE connection_id IN (SELECT id FROM public.connections WHERE agent_id=$5 AND active) AND topic_id=$1 AND deleted_at IS NULL AND ($2 IS NULL OR $2='message')
    UNION ALL
    SELECT CASE WHEN voice_session_id IS NULL THEN 'conversation_round' ELSE 'voice_turn' END,
           id,CASE WHEN voice_session_id IS NULL THEN 'Conversation round' ELSE 'Voice turn '||coalesce(sequence,0)::text END,
           left(coalesce(effective_objective,''),4000),created_at,
           jsonb_build_object('status',status,'room_id',room_id,'voice_session_id',voice_session_id)
    FROM public.conversation_rounds WHERE room_id IN (SELECT r.id FROM public.messenger_rooms r JOIN public.connections c ON c.id=r.connection_id WHERE r.deleted_at IS NULL AND c.active AND c.agent_id=$5) AND topic_id=$1
      AND ($2 IS NULL OR ($2='voice_turn' AND voice_session_id IS NOT NULL)
                      OR ($2='conversation_round' AND voice_session_id IS NULL))
    UNION ALL
    SELECT CASE WHEN m.node_kind='document' THEN 'document' ELSE 'memory' END,
           m.id,coalesce(d.title,m.title),left(coalesce(d.search_text,m.search_text),800),m.created_at,
           jsonb_build_object('owner_agent_id',coalesce(d.owner_agent_id,m.owner_agent_id),
               'visibility',coalesce(d.visibility,CASE WHEN m.owner_agent_id IS NULL AND m.source_managed THEN 'public' ELSE 'private' END),
               'filename',coalesce(d.filename,m.metadata->>'memory_filename'))
    FROM public.topics t
    JOIN public.memory_items p ON p.id=t.memory_item_id AND p.topic_id=t.id AND p.deleted_at IS NULL
      AND p.source_managed AND p.read_only AND p.owner_agent_id IS NULL AND p.owner_user_id IS NULL
      AND p.managed_source_kind='topic' AND p.managed_source_ref='topic:'||t.id::text
    JOIN public.memory_links edge ON edge.source_item_id=p.id AND edge.deleted_at IS NULL AND edge.relation_type='topic_contains'
    JOIN public.memory_items m ON m.id=edge.target_item_id AND m.deleted_at IS NULL
    LEFT JOIN public.documents d ON d.id=m.id AND d.deleted_at IS NULL
    WHERE t.id=$1 AND t.deleted_at IS NULL AND ((m.node_kind='document' AND d.id=ANY($6::uuid[]))
         OR (m.node_kind<>'document' AND d.id IS NULL AND m.owner_agent_id=$5 AND m.owner_user_id IS NULL))
      AND ($2 IS NULL OR ($2='document' AND m.node_kind='document') OR ($2='memory' AND m.node_kind<>'document'))
), requested AS MATERIALIZED (
    SELECT * FROM candidates WHERE $7::uuid[] IS NULL OR item_id=ANY($7)
), page AS (
    SELECT * FROM requested ORDER BY created_at DESC,item_id DESC OFFSET $3 LIMIT $4
)
SELECT (SELECT count(*) FROM requested),
       coalesce(jsonb_agg(to_jsonb(page) ORDER BY created_at DESC,item_id DESC),'[]'::jsonb) FROM page
