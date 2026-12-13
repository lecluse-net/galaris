SELECT greatest(0,date_part('epoch',now()-min(updated_at) FILTER (
           WHERE NOT paused AND lease_token IS NULL
             AND (next_attempt_at IS NULL OR next_attempt_at<=now())
       ))) AS oldest_ready,
       count(*) FILTER (WHERE lease_token IS NOT NULL AND lease_expires_at<now()) AS expired
FROM public.work
WHERE deleted_at IS NULL AND status NOT IN ('SUCCESS','ERROR')
