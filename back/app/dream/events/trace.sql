-- Limit the page before expanding any historical configuration. A missing
-- legacy rule must never hide the delivery or be replaced by the current one.
WITH {active}, matches AS NOT MATERIALIZED (
    SELECT {fields}, d.status IN ('pending','retry') AND NOT {eligible} AS suspended
    FROM dream_event_deliveries d JOIN dream_event_occurrences e ON e.id=d.occurrence_id
    WHERE ($4::uuid IS NULL OR e.dream_receipt_id=$4)
      AND ($5::uuid IS NULL OR d.occurrence_id=$5)
      AND ($6::text IS NULL OR d.rule_key=$6)
      AND ($7::text IS NULL OR e.event_type=$7)
      AND ($8::text IS NULL OR e.source=$8)
      AND ($9::text IS NULL OR d.action=$9)
      AND ($10::smallint IS NULL OR d.priority=$10)
      AND (NOT $11::boolean OR d.status='error')
), visible AS MATERIALIZED (
    SELECT * FROM matches ORDER BY created_at DESC,id DESC LIMIT $1 OFFSET $2
)
SELECT jsonb_build_object(
    'page',$3::bigint,'page_size',$1::bigint,'total',(SELECT count(*) FROM matches),
    'items',coalesce((SELECT jsonb_agg(
        to_jsonb(v) || jsonb_build_object('original',(
            SELECT jsonb_build_object('source',rule->'source','connection_id',rule->'connection_id',
                                      'actions',rule->'actions')
            FROM dream_event_rulesets rs
            CROSS JOIN LATERAL jsonb_array_elements(rs.rules) rule
            WHERE rs.id=v.ruleset_id AND rule->>'key'=v.rule_key AND rule->>'event'=v.event_type
              AND rule->'actions' ? v.action
        )) ORDER BY v.created_at DESC,v.id DESC)
        FROM visible v),'[]'::jsonb)
)
