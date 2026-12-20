-- One durable occurrence. The caller has already serialized the idempotency
-- key against concurrent deliveries, legacy identities and pattern purges.
WITH pattern AS (
    INSERT INTO public.failure_patterns
        (id,fingerprint,fingerprint_version,kind,category,title,first_seen_at,last_seen_at)
    VALUES ($2,$29,2,$5,$6,$30,$28,$28)
    ON CONFLICT (fingerprint) DO UPDATE SET
        occurrence_count=failure_patterns.occurrence_count+1,
        last_seen_at=greatest(failure_patterns.last_seen_at,excluded.last_seen_at),
        status=CASE WHEN failure_patterns.status='resolved' THEN 'regression'
                    ELSE failure_patterns.status END,
        resolved_at=CASE WHEN failure_patterns.status='resolved' THEN NULL
                         ELSE failure_patterns.resolved_at END,
        updated_at=clock_timestamp()
    RETURNING id
), incident AS (
    INSERT INTO public.failure_incidents
        (id,pattern_id,causal_incident_id,idempotency_key,kind,category,phase,severity,
         error_type,error_code,error_message,retryable,attempt_number,retry_limit,will_retry,
         work_id,work_attempt_id,llm_call_id,conversation_round_id,process_run_id,agent_id,
         run_uuid,driver_code,provider_code,model_code,tool_name,tool_call_external_id,occurred_at)
    SELECT $1,id,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,
           $21,$22,$23,$24,$25,$26,$27,$28
    FROM pattern RETURNING id
)
INSERT INTO public.failure_incident_traces
    (incident_id,schema_version,payload,redacted_fields,truncated_fields,content_hash,byte_size)
SELECT id,'galaris.failure-trace/v1',$31,$32,$33,$34,$35 FROM incident
