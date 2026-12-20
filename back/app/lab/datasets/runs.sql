FROM lab_evaluation_runs r
JOIN lab_evaluation_datasets d ON d.id=r.dataset_id
WHERE d.mechanism=$1 AND r.deleted_at IS NULL
