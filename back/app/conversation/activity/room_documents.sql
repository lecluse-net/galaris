/* room tree */, linked_messages AS (
    SELECT m.text,m.created_at
    FROM public.messenger_messages m
    JOIN public.messenger_messages anchor ON anchor.id=$8 AND anchor.messenger_room_id=$1
       AND anchor.deleted_at IS NULL
    WHERE m.messenger_room_id=$1 AND m.deleted_at IS NULL
      AND m.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
      AND (m.created_at,m.id)>=(anchor.created_at,anchor.id)
), calls AS (
    SELECT coalesce(r.finished_at,r.created_at) AS activity, trace
    FROM rounds windowed JOIN public.conversation_rounds r ON r.id=windowed.id
    CROSS JOIN LATERAL jsonb_array_elements(CASE WHEN jsonb_typeof(r.execution_result->'messages')='array'
        THEN r.execution_result->'messages' ELSE '[]' END) AS entries(trace)
    WHERE r.status='SUCCEEDED' AND r.delivery_state='DELIVERED'
      AND trace->'success' IS DISTINCT FROM 'false'::jsonb
      AND (starts_with(trim(trace->>'tool_name'),'document_')
           OR trim(trace->>'tool_name') IN ('file_create','file_read','file_info','file_write',
                                            'file_append','file_edit','file_copy','file_move'))
), payloads(activity,payload) AS (
    SELECT c.activity,v.payload FROM calls c CROSS JOIN LATERAL (VALUES
        (c.trace->'tool_arguments'),
        (CASE WHEN starts_with(ltrim(c.trace->>'content'),'{') AND pg_input_is_valid(c.trace->>'content','jsonb')
              THEN (c.trace->>'content')::jsonb END)
    ) v(payload)
    WHERE jsonb_typeof(v.payload)='object'
    UNION ALL
    SELECT activity,payload->'result' FROM payloads WHERE jsonb_typeof(payload->'result')='object'
), mentions AS (
    SELECT trim(trailing '.,;:!?)]}' FROM matched[1]) AS uri, m.created_at AS activity,
           NULL::uuid AS source_work_id
    FROM linked_messages m CROSS JOIN LATERAL (
        SELECT matched FROM regexp_matches(m.text,'[A-Za-z][A-Za-z0-9+.-]*://[^[:space:]<>"''`]+','g') matched
        LIMIT 8
    ) links
    UNION ALL
    SELECT trim(v.uri),p.activity,NULL FROM payloads p CROSS JOIN LATERAL (VALUES
        (p.payload->>'uri'),(p.payload->>'path'),(p.payload->>'source'),(p.payload->>'destination'),
        ('document://'||(p.payload->>'document_id'))
    ) v(uri)
    UNION ALL
    SELECT 'document://'||doc.id,coalesce(r.finished_at,r.created_at),NULL
    FROM rounds windowed JOIN public.conversation_rounds r ON r.id=windowed.id
    CROSS JOIN LATERAL jsonb_array_elements_text(
        r.execution_result#>'{native_result,document_ids}'
    ) AS doc(id)
    WHERE r.status='SUCCEEDED' AND r.delivery_state='DELIVERED'
    UNION ALL
    SELECT 'document://'||id::text,activity,NULL
    FROM unnest($12::uuid[],$13::timestamptz[]) AS docs(id,activity)
    UNION ALL
    SELECT CASE WHEN resource->>'resource_type'='memory_document' AND strpos(resource->>'reference','://')=0
           THEN 'document://'||(resource->>'reference') ELSE resource->>'reference' END,
           CASE WHEN pg_input_is_valid(resource->>'updated_at','timestamptz')
                THEN (resource->>'updated_at')::timestamptz ELSE w.created_at END,
           coalesce(producer.id,w.id)
    FROM tree JOIN public.work w ON w.id=tree.id
    CROSS JOIN LATERAL jsonb_array_elements(CASE WHEN jsonb_typeof(w.data#>'{working_set,resources}')='array'
        THEN w.data#>'{working_set,resources}' ELSE '[]' END) AS entries(resource)
    LEFT JOIN tree producer ON producer.id::text=resource->>'producer_work_id'
    WHERE coalesce(resource->>'state','active')='active'
), referenced AS (
    SELECT id, max(activity) AS activity,
       (array_agg(source_work_id ORDER BY activity DESC,source_work_id DESC)
          FILTER (WHERE source_work_id IS NOT NULL))[1] AS source_work_id
    FROM (SELECT CASE WHEN starts_with(uri,'document://') AND pg_input_is_valid(substr(uri,12),'uuid')
                      THEN substr(uri,12)::uuid END AS id, activity,source_work_id
          FROM mentions) ids
    WHERE id IS NOT NULL GROUP BY id
)
