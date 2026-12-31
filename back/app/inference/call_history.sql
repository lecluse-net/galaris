, period AS NOT MATERIALIZED (
    SELECT c.*, c.status NOT IN ('running','completed','cancelled') AS failed
    FROM scoped_calls c
    WHERE ($3::date IS NULL OR c.started_at >= ($3::date::timestamp AT TIME ZONE 'UTC'))
      AND ($4::date IS NULL OR c.started_at < (($4::date + 1)::timestamp AT TIME ZONE 'UTC'))
      AND ($5::uuid IS NULL OR EXISTS (
          SELECT FROM public.deep_sessions d WHERE d.id = c.deep_session_id AND d.room_id = $5
      ))
), history AS NOT MATERIALIZED (
    SELECT id, started_at FROM period WHERE deleted_at IS NULL AND status <> 'running'
      AND (NOT $6::boolean OR failed)
)
