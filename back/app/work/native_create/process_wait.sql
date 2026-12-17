SELECT w.project_task_id,
       w.data->'execution_scope' AS execution_scope,
       w.lease_owner IS NOT DISTINCT FROM $3 AND EXISTS (
           SELECT FROM public.work_attempts p
           WHERE p.work_id = COALESCE(w.parent_id,w.id)
             AND p.worker_id=$3 AND p.phase='PLAN'
             AND p.status='SUCCESS' AND p.finished_at IS NOT NULL
             AND p.data#>>'{native_plan_publication,schema_version}'=$4
             AND p.data#>>'{native_plan_publication,evidence,work_id}'=p.work_id::text
             AND p.data#>>'{native_plan_publication,evidence,attempt_id}'=p.id::text
             AND p.data#>>'{native_plan_publication,evidence,lease_token}'=p.lease_token::text
             AND p.data#>>'{agent_run,work_step}'='planning'
             AND p.data#>>'{agent_run,request_run_id}'=p.data#>>'{native_plan_publication,evidence,run_id}'
             AND p.data#>>'{agent_run,planning_inference_id}'=p.data#>>'{native_plan_publication,evidence,inference_id}'
             AND ((w.parent_id IS NULL AND w.plan IS NOT NULL)
                  OR (w.parent_id IS NOT NULL AND
                      p.data#>'{native_plan_publication,children}' @> jsonb_build_array(w.id)))
       ) AS native_plan
FROM public.work w
JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
WHERE w.id=$1 AND w.deleted_at IS NULL AND a.user_id=$2
FOR SHARE OF w,a
