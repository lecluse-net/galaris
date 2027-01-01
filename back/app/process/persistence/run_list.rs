pub(in crate::app::process) fn list_select_visible(visible: impl std::fmt::Display) -> String {
    format!("WITH visible AS ({visible}), selected AS (
             SELECT id FROM visible ORDER BY created_at DESC, id LIMIT $6 OFFSET $7
         ), entries AS (
             SELECT r.id, r.status, r.engine_code, r.started_at, r.finished_at, r.created_at,
                    coalesce(r.launch_snapshot->'process_label', '\"\"'::jsonb) AS process_label,
                    coalesce(nullif(r.error_message,''), nullif(r.error_code,''),
                             nullif(r.output,'null'::jsonb)::text, '') AS preview
             FROM selected JOIN public.process_runs r ON r.id=selected.id
         )
         SELECT (SELECT count(*) FROM visible),
                coalesce(jsonb_agg(jsonb_build_object(
                    'id', id, 'status', status, 'process_label', process_label,
                    'engine_code', engine_code, 'created_at', created_at,
                    'started_at', started_at, 'finished_at', finished_at,
                    'result_preview', CASE WHEN length(preview)>1200
                        THEN left(preview,1199) || '…' ELSE preview END
                ) ORDER BY created_at DESC, id), '[]'::jsonb)
         FROM entries")
}
