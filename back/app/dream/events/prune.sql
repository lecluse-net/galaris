-- One operator-requested batch. Use psql -X -v ON_ERROR_STOP=1 -v retention_days=N.
-- Retain occurrence keys for admission deduplication and their ruleset snapshots.
WITH horizon AS (
    SELECT statement_timestamp() - make_interval(days => :'retention_days'::integer) AS cutoff
    WHERE :'retention_days'::integer > 0
), batch AS (
    SELECT d.id
    FROM dream_event_deliveries d CROSS JOIN horizon h
    WHERE d.status IN ('success','skipped') AND d.updated_at < h.cutoff
      AND NOT EXISTS (
          SELECT FROM dream_event_deliveries sibling
          WHERE sibling.occurrence_id=d.occurrence_id
            AND (sibling.status NOT IN ('success','skipped') OR sibling.updated_at >= h.cutoff)
      )
    ORDER BY d.updated_at, d.id
    LIMIT 500 FOR UPDATE OF d SKIP LOCKED
), removed AS (
    DELETE FROM dream_event_deliveries d USING batch WHERE d.id=batch.id
    RETURNING d.id
)
SELECT count(*) AS removed FROM removed;
