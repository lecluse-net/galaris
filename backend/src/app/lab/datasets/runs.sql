SELECT r.requester_agent_id, r.requester_work_id, r.requester_action, r.repetitions,
       r.max_cost, r.stop_reason, r.phase, r.judged_cases,
       r.candidate_cost, r.judge_cost, r.id, r.dataset_id,
       r.llm_id, r.judge_llm_id, r.status, r.score_version,
       r.llm_snapshot, r.judge_llm_snapshot, r.configuration_snapshot, r.total_cases,
       r.completed_cases, r.score_percent, r.structured_score_percent, r.cost,
       r.analysis_markdown, r.analysis_llm_snapshot, r.analysis_cost, r.analysis_language,
       r.analysis_created_at, r.error, r.cancel_requested, r.started_at,
       r.finished_at, r.created_at
FROM lab_evaluation_runs r
JOIN lab_evaluation_datasets d ON d.id=r.dataset_id
WHERE d.mechanism=$1 AND r.deleted_at IS NULL
