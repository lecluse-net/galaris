-- Inspect only active receipts. A future lease or retry is a deadline,
-- not permission to claim. File traversal retries share the receipt's date.
WITH receipts AS (
    SELECT
        bool_or((status='running' AND lease_expires_at<=statement_timestamp())
                OR (status='retry' AND attempts>=$2)) AS expired,
        min(lease_expires_at) FILTER (WHERE status='running'
            AND lease_expires_at>statement_timestamp()) AS lease,
        bool_or(status='retry' AND mechanism_key='memory.file_catalogue') AS directory_retry,
        bool_or(mechanism_key=ANY($1) AND status='retry' AND attempts<$2
                AND available_at<=statement_timestamp()) AS ready,
        min(available_at) FILTER (WHERE status='retry' AND attempts<$2
            AND available_at>statement_timestamp()) AS next_retry
    FROM public.dream_receipts
    WHERE (mechanism_key=ANY($1) OR
           (mechanism_key='memory.file_catalogue' AND subject_kind='file_directory'))
      AND status IN ('running','retry')
), leases AS (
    SELECT bool_or(lease_expires_at<=statement_timestamp()) AS expired,
        min(lease_expires_at) FILTER (WHERE lease_expires_at>statement_timestamp()) AS lease
    FROM public.dream_event_deliveries WHERE status='running'
)
SELECT coalesce(r.expired,false) OR coalesce(l.expired,false) AS expired,
       least(r.lease,l.lease) AS lease,
       coalesce(r.directory_retry,false) AS directory_retry,
       coalesce(r.ready,false) AS retries,
       r.next_retry,
       EXISTS(SELECT FROM public.dream_event_deliveries
           WHERE status IN ('pending','retry') AND available_at<=statement_timestamp()) AS deliveries,
       CASE WHEN EXISTS(SELECT FROM public.dream_event_deliveries
           WHERE status IN ('pending','retry') AND available_at>statement_timestamp())
           THEN statement_timestamp() END AS scheduled,
       EXISTS(SELECT FROM public.file_index_runs WHERE {due}) AS files
FROM receipts r CROSS JOIN leases l
