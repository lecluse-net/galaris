WITH visible AS MATERIALIZED (/* visible definitions */),
matches AS MATERIALIZED (
    SELECT d.id AS definition, NULL::uuid AS run, d.label, d.code, NULL::timestamptz AS used
    FROM visible d
    WHERE EXISTS (SELECT FROM unnest($1::text[]) u(uri) WHERE strpos(d.bpmn_xml,u.uri)>0)
    UNION ALL
    SELECT NULL, r.id, d.label, NULL, r.created_at
    FROM visible d JOIN public.process_runs r ON r.process_id=d.id AND r.deleted_at IS NULL
    WHERE $6 AND (
        EXISTS (SELECT FROM unnest($1::text[]) u(uri) WHERE
                strpos(r.launch_snapshot::text,u.uri)>0 OR strpos(r.data::text,u.uri)>0)
        OR EXISTS (SELECT FROM public.process_run_files f
                   WHERE f.run_id=r.id AND f.deleted_at IS NULL AND f.uri=ANY($1))
    )
), page AS (
    SELECT * FROM matches ORDER BY definition NULLS LAST, used DESC, run LIMIT $7 OFFSET $8
)
SELECT (SELECT count(*) FROM matches), COALESCE(jsonb_agg(jsonb_build_object(
    'id',COALESCE('process:' || definition,'run:' || run), 'label',label,
    'relation',CASE WHEN run IS NULL THEN 'process_definition' ELSE 'process_run' END,
    'url',COALESCE('/process/internal/' || code,'/process/internal/run/' || run),
    'last_used_at',replace(to_char(used AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US+00:00'),
                           '.000000+00:00','+00:00'))
    ORDER BY definition NULLS LAST, used DESC, run),'[]'::jsonb) FROM page
