-- Deliveries and receipts have independent leases. Both are recovered
-- under the scheduler election and use the same attempt limit.
WITH deliveries AS (
    UPDATE public.dream_event_deliveries SET
        status=CASE WHEN attempts >= $2 THEN 'error' ELSE 'retry' END,
        lease_expirations=lease_expirations+1,
        lease_token=NULL,lease_expires_at=NULL,reason='lease_expired',updated_at=clock_timestamp()
    WHERE status='running' AND lease_expires_at<=statement_timestamp()
), expired AS (
    SELECT id,lease_token FROM public.dream_receipts
    WHERE (mechanism_key=ANY($1) OR
          (mechanism_key='memory.file_catalogue' AND subject_kind='file_directory'))
      AND ((status='running' AND lease_expires_at<=statement_timestamp())
        OR (status='retry' AND attempts>=$2))
    ORDER BY available_at,id LIMIT 100 FOR UPDATE SKIP LOCKED
)
UPDATE public.dream_receipts AS receipt SET
    status=CASE WHEN attempts>=$2 THEN 'error' ELSE 'retry' END,
    available_at=statement_timestamp(),lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL,
    updated_at=statement_timestamp(), last_error=CASE WHEN attempts>=$2
        THEN 'Dream attempt budget exhausted after lease recovery.'
        ELSE 'Recovered after an expired Dream lease.' END
FROM expired WHERE receipt.id=expired.id
RETURNING receipt.id,expired.lease_token,receipt.status='error'
