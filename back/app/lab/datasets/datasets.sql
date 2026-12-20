SELECT d.id,d.revision,d.mechanism,d.purpose,d.name,d.description,
       CASE WHEN d.mechanism <> 'dispatcher' THEN d.prompt_suffix END AS prompt_suffix,
       d.configuration,d.parameters,d.created_at,d.updated_at,
       count(c.id) AS case_count,
       count(c.id) FILTER(WHERE c.enabled AND c.readiness='ready') AS ready_case_count
FROM lab_evaluation_datasets d
LEFT JOIN lab_evaluation_cases c ON c.dataset_id=d.id AND c.deleted_at IS NULL
WHERE d.mechanism=$1 AND ($2::uuid IS NULL OR d.id=$2) AND d.deleted_at IS NULL
GROUP BY d.id
