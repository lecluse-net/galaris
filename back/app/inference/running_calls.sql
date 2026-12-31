-- Limit the authorized set before fetching any prompt or response bodies.
, visible AS MATERIALIZED (
    SELECT c.id
    FROM supervisable_calls c
    WHERE c.status = 'running'
      AND ($3::date IS NULL OR c.started_at >= ($3::date::timestamp AT TIME ZONE 'UTC'))
      AND ($4::date IS NULL OR c.started_at < (($4::date + 1)::timestamp AT TIME ZONE 'UTC'))
      AND ($5::uuid IS NULL OR EXISTS (
          SELECT FROM public.deep_sessions d WHERE d.id = c.deep_session_id AND d.room_id = $5
      ))
    ORDER BY c.started_at DESC, c.id DESC
    LIMIT $6
)
