-- Caller holds the case lock. Metadata-only edits need no payload transfer
-- before the write. Only a source restore may replace reference and capture.
WITH patch AS (
    SELECT id,coalesce($2,name) AS name,coalesce($3,categories) AS categories,
           coalesce($4,input_data) AS input_data,coalesce($5,expected_output) AS expected_output,
           coalesce($6,readiness) AS readiness,coalesce($7,enabled) AS enabled,
           CASE WHEN $9::jsonb IS NULL THEN reference
                WHEN jsonb_typeof($9->'llm')='object' THEN $9->'llm'
                ELSE '{}'::jsonb END AS reference,
           coalesce($9,source_capture) AS source_capture
    FROM lab_evaluation_cases WHERE id=$1 AND deleted_at IS NULL
), changed AS (
    UPDATE lab_evaluation_cases c
    SET name=p.name,categories=p.categories,input_data=p.input_data,expected_output=p.expected_output,
        readiness=p.readiness,enabled=p.enabled,reference=p.reference,source_capture=p.source_capture,
        revision=c.revision+1,updated_at=now(),updated_by=$8
    FROM patch p WHERE c.id=p.id AND (
        (c.name,c.categories,c.input_data,c.expected_output,c.readiness,c.enabled)
        IS DISTINCT FROM (p.name,p.categories,p.input_data,p.expected_output,p.readiness,p.enabled)
        OR ($9 IS NOT NULL AND (c.reference,c.source_capture)
            IS DISTINCT FROM (p.reference,p.source_capture))
    )
    RETURNING c.*
)
SELECT * FROM changed UNION ALL
SELECT * FROM lab_evaluation_cases
WHERE id=$1 AND deleted_at IS NULL AND NOT EXISTS (SELECT FROM changed)
