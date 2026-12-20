-- The dataset is locked and its revision checked by the admitting transaction.
WITH patch AS (
    SELECT id, coalesce($2,name) AS name, coalesce($3,description) AS description,
           coalesce($4,purpose) AS purpose, CASE WHEN $5 THEN $6 ELSE prompt_suffix END AS suffix,
           coalesce($7,parameters) AS parameters, coalesce($8,configuration) AS configuration
    FROM lab_evaluation_datasets WHERE id=$1 AND deleted_at IS NULL
), changed AS (
    UPDATE lab_evaluation_datasets d
    SET name=p.name,description=p.description,purpose=p.purpose,prompt_suffix=p.suffix,
        parameters=p.parameters,configuration=p.configuration,
        revision=d.revision+1,updated_at=now(),updated_by=$9
    FROM patch p WHERE d.id=p.id AND
        (d.name,d.description,d.purpose,d.prompt_suffix,d.parameters,d.configuration)
        IS DISTINCT FROM (p.name,p.description,p.purpose,p.suffix,p.parameters,p.configuration)
    RETURNING d.*
), saved AS (
    SELECT * FROM changed UNION ALL
    SELECT * FROM lab_evaluation_datasets
    WHERE id=$1 AND deleted_at IS NULL AND NOT EXISTS (SELECT FROM changed)
)
SELECT saved.*, counts.* FROM saved CROSS JOIN (
    SELECT count(*) AS case_count,
           count(*) FILTER(WHERE enabled AND readiness='ready') AS ready_case_count
    FROM lab_evaluation_cases WHERE dataset_id=$1 AND deleted_at IS NULL
) counts
