-- Use relative timestamps within one transaction to make ages exact.
CREATE TEMP VIEW work AS SELECT * FROM (VALUES
 (1,'CREATE',now()-interval '30 seconds',false,NULL::uuid,NULL::timestamptz,NULL::timestamptz,NULL::timestamptz),
 (2,'CREATE',now()-interval '80 seconds',true,NULL,NULL,NULL,NULL),
 (3,'CREATE',now()-interval '90 seconds',false,NULL,NULL,now()+interval '60 seconds',NULL),
 (4,'CREATE',now()-interval '90 seconds',true,gen_random_uuid(),now()-interval '1 second',NULL,NULL),
 (5,'SUCCESS',now()-interval '80 seconds',false,NULL,NULL,NULL,NULL),
 (6,'ERROR',now()-interval '150 seconds',false,NULL,NULL,NULL,NULL),
 (7,'CREATE',now()-interval '110 seconds',false,NULL,NULL,NULL,now()),
 (8,'CREATE',now()-interval '10 seconds',false,gen_random_uuid(),now(),NULL,NULL)
) AS fixture(id,status,updated_at,paused,lease_token,lease_expires_at,next_attempt_at,deleted_at);

CREATE TEMP VIEW process_runs AS SELECT * FROM (VALUES
 (1,'galaris','running',now()-interval '1000 seconds',jsonb_build_object('last_observed_at',now()),NULL::timestamptz,NULL::timestamptz),
 (2,'galaris','unknown',now()-interval '100 seconds','{}',NULL,NULL),
 (3,'galaris','queued',now()-interval '75 seconds','{}',NULL,NULL),
 (4,'n8n','waiting',now()-interval '60 seconds','{"last_observed_at":"malformed"}',NULL,NULL),
 (5,'galaris','unknown',now()-interval '130 seconds','{}',NULL,now()),
 (6,'n8n','cancelled',now()-interval '250 seconds','{}',now()-interval '24 seconds',NULL),
 (7,'n8n','success',now()-interval '250 seconds','{}',now()-interval '70 seconds',NULL),
 (8,'private-engine','unknown',now()-interval '200 seconds','{}',NULL,NULL),
 (9,'n8n','running',now()-interval '15 seconds','{"last_observed_at":"-infinity"}',NULL,NULL)
) AS fixture(id,engine_code,status,created_at,engine_metadata,finished_at,deleted_at);

CREATE TEMP VIEW process_start_jobs AS SELECT * FROM (VALUES
 (1,'completed',now()-interval '999 seconds'),
 (3,'pending',now()-interval '40 seconds'),
 (5,'pending',now()-interval '130 seconds'),
 (8,'pending',now()-interval '90 seconds')
) AS fixture(run_id,status,created_at);

CREATE TEMP VIEW conversation_work_links AS SELECT * FROM (VALUES
 (1,'UNKNOWN'),(5,'UNKNOWN'),(6,'DELIVERED')
) AS fixture(work_id,notification_state);
CREATE TEMP VIEW conversation_process_links AS SELECT * FROM (VALUES
 (4,'UNKNOWN'),(6,'PENDING'),(7,'SKIPPED')
) AS fixture(process_run_id,notification_state);
