pub(in crate::app::process) const HISTORY_SELECT_VARIABLE_CHANGES: &str = "SELECT jsonb_build_object('id',c.id,'origin',c.origin,'at',c.at,
                   'previous',c.previous,'value',c.value,'occurrence_id',c.occurrence_id,
                   'node_key',n.node_key,
                   'body_path',coalesce(nullif(n.context->'body_path','null'::jsonb),'[]'::jsonb)),
                jsonb_build_array(n.context->'scope_iteration',n.context->'foreach_index',
                                  n.context#>'{loop,index}')
         FROM public.process_variable_changes c
         LEFT JOIN public.process_node_runs n ON n.id=c.occurrence_id AND n.run_id=c.run_id
         WHERE c.run_id=$1 AND c.name=$2 AND ($3::bigint IS NULL OR c.id<$3)
         ORDER BY c.id DESC LIMIT $4";
