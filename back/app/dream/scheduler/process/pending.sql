-- Both archived and current sources have a projection revision. Match datetime.isoformat
-- in UTC, including exactly six digits for a nonzero fractional part.
WITH sources(prefix,modified,removed,created_at,definition_id,run_id) AS (
    SELECT 'definition:'||id,updated_at AT TIME ZONE 'UTC',deleted_at AT TIME ZONE 'UTC',created_at,id,NULL::uuid
    FROM public.process_definitions
    UNION ALL
    SELECT 'run:'||id||':'||status,updated_at AT TIME ZONE 'UTC',deleted_at AT TIME ZONE 'UTC',created_at,NULL::integer,id
    FROM public.process_runs WHERE status IN ('success','error','cancelled')
), subjects AS (
    SELECT prefix||':'||
        coalesce(regexp_replace(to_char(modified,'YYYY-MM-DD"T"HH24:MI:SS.US'),'[.]000000$','')||'+00:00','-')||':'||
        coalesce(regexp_replace(to_char(removed,'YYYY-MM-DD"T"HH24:MI:SS.US'),'[.]000000$','')||'+00:00','-') AS subject, created_at,definition_id,run_id
    FROM sources
)
SELECT * FROM subjects s WHERE NOT EXISTS (
    SELECT FROM public.dream_receipts r WHERE r.mechanism_key=$1
      AND r.subject_kind='process_projection' AND r.subject_id=s.subject
)
