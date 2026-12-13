-- ADR 0336. The DbAdmin action executes all statements in one transaction.
-- Keep the source tables, column identities and FK dependencies intact. An
-- occupied destination is an error, never a request to merge or drop data.
DO $rename_codes$
DECLARE
    entry record;
    state_table text;
    service_id_expr text;
BEGIN
    FOR entry IN SELECT * FROM (VALUES
        ('privileges', 'code', $sql$UPDATE public.privileges SET code = 'WORK' || substr(code, 5)
            WHERE starts_with(code, 'TASK_')$sql$),
        ('privilege_lists', 'translation_key', $sql$UPDATE public.privilege_lists
            SET translation_key = replace(translation_key, 'tasksExecution', 'workItemsExecution')
            WHERE strpos(translation_key, 'tasksExecution') > 0$sql$),
        ('privilege_list_defaults', 'code', $sql$UPDATE public.privilege_list_defaults SET code = 'workItemsExecution'
            WHERE code = 'tasksExecution'$sql$),
        -- Only settings declared by the old Work domain are ours to rename.
        ('params', 'name', $sql$UPDATE public.params
            SET name = CASE WHEN starts_with(name, 'TASK_') THEN 'WORK' || substr(name, 5)
                            ELSE replace(name, 'task', 'work') END
            WHERE name IN (
                'services.task_run_policies_merged',
                'ai.task-objective-system-prompt',
                'TASK_SCHEDULER_MAX_CONCURRENCY',
                'TASK_SCHEDULER_LEASE_SECONDS',
                'TASK_ROOT_MAX_TOKENS',
                'TASK_ROOT_MAX_COST',
                'TASK_ROOT_MAX_SECONDS',
                'TASK_ROOT_RESERVE_TOKENS',
                'TASK_ROOT_RESERVE_COST',
                'TASK_BUDGET_SHARE_GOAL',
                'TASK_SCHEDULER_MAX_CONCURRENCY_PER_USER',
                'TASK_SCHEDULER_FAIRNESS_SECONDS',
                'TASK_ACTION_MAX_ATTEMPTS',
                'TASK_ACTION_RETRY_BASE_SECONDS',
                'TASK_NETWORK_MAX_ATTEMPTS',
                'TASK_NETWORK_RETRY_BASE_SECONDS',
                'TASK_NETWORK_RETRY_MAX_SECONDS',
                'TASK_ACTION_TIMEOUT_SECONDS',
                'TASK_TOOL_TIMEOUT_SECONDS',
                'TASK_PLAN_MAX_DEPTH',
                'TASK_PLAN_MAX_LEAVES',
                'TASK_AGENT_MAX_REQUESTS',
                'TASK_AGENT_MAX_TOOL_CALLS',
                'TASK_ASK_AGENT_TIMEOUT_SECONDS',
                'TASK_ASK_AGENT_MAX_ROUNDS'
            )$sql$),
        ('services', 'code', $sql$UPDATE public.services SET code = 'work', label = 'Work'
            WHERE code = 'task' AND can_disable IS FALSE$sql$),
        ('dream_receipts', 'mechanism_key', $sql$UPDATE public.dream_receipts
            SET mechanism_key = replace(mechanism_key, 'task', 'work')
            WHERE mechanism_key IN ('memory.extract_task', 'memory.reflect_task_outcome')$sql$)
    ) AS update_spec(table_name, column_name, command)
    WHERE EXISTS (SELECT FROM information_schema.columns observed WHERE observed.table_schema = 'public'
        AND observed.table_name = update_spec.table_name AND observed.column_name = update_spec.column_name)
    LOOP
        EXECUTE entry.command;
    END LOOP;

    FOREACH state_table IN ARRAY ARRAY['service_function_state', 'connection_function_state'] LOOP
        IF EXISTS (SELECT FROM information_schema.columns WHERE table_schema = 'public'
                   AND table_name = state_table AND column_name = 'function_name') THEN
            service_id_expr := CASE WHEN state_table = 'service_function_state' THEN 'state.service_id'
                ELSE '(SELECT service_id FROM public.connections WHERE id = state.connection_id)' END;
            EXECUTE format($sql$
                UPDATE public.%I AS state SET function_name = CASE
                    WHEN function_name = 'task_work_update' THEN 'work_progress_update'
                    ELSE regexp_replace(function_name, '(^|_)task_', '\1work_') END
                WHERE %s IN (SELECT id FROM public.services WHERE code IN ('work', 'galaris', 'conversation'))
                AND function_name ~ '(^|_)task_'
            $sql$, state_table, service_id_expr);
        END IF;
    END LOOP;
END
$rename_codes$;

-- Only application-owned snapshots and identity fields are rewritten, never
-- arbitrary business payloads, BPMN definitions, or free-text messages.
CREATE FUNCTION pg_temp.galaris_rename_work_state(value jsonb, field_path text[]) RETURNS jsonb
LANGUAGE plpgsql AS $rename_state$
DECLARE
    result jsonb;
    entry record;
    new_key text;
BEGIN
    CASE jsonb_typeof(value)
        WHEN 'object' THEN
            result := '{}'::jsonb;
            FOR entry IN SELECT key, val FROM jsonb_each(value) AS e(key, val) LOOP
                new_key := CASE
                    WHEN entry.key IN ('task_id', 'task_uri', 'task_attempt_id', 'source_task_id',
                        'source_task_uri', 'producer_task_id', 'parent_task_id', 'parent_task_uri',
                        'task_data', 'task_ids', 'task_startup_timings', 'task_requested',
                        'target_task_id', 'target_task_uri', 'task_revision', 'task_attempt_count',
                        'conversation_task_link_id', 'native_chat_task_link', 'native_chat_task_role_id',
                        'delivery_owner_task_id', 'task_step', 'task_objective', 'child_task_ids',
                        'failure_task_id', 'plan_skipped_after_task_id')
                    THEN replace(entry.key, 'task', 'work')
                    WHEN field_path = ARRAY['work', 'data'] AND entry.key = 'resolved_by_task_id'
                    THEN 'resolved_by_work_id'
                    WHEN field_path = ARRAY['work', 'data', 'delivery_recovery'] AND entry.key = 'child_task_id'
                    THEN 'child_work_id'
                    ELSE entry.key END;
                IF result ? new_key THEN
                    RAISE EXCEPTION 'Conflicting persisted Work snapshot keys';
                END IF;
                result := result || jsonb_build_object(new_key,
                    pg_temp.galaris_rename_work_state(entry.val, array_append(field_path, entry.key)));
            END LOOP;
            RETURN result;
        WHEN 'array' THEN
            RETURN COALESCE((SELECT jsonb_agg(pg_temp.galaris_rename_work_state(item,
                    array_append(field_path, ordinal::text)) ORDER BY ordinal)
                FROM jsonb_array_elements(value) WITH ORDINALITY AS a(item, ordinal)), '[]'::jsonb);
        WHEN 'string' THEN
            RETURN to_jsonb(replace(value #>> '{}', 'galaris://task/', 'galaris://work/'));
        ELSE RETURN value;
    END CASE;
END
$rename_state$;

DO $rename_refs$
DECLARE
    entry record;
BEGIN
    FOR entry IN SELECT spec.table_name, spec.column_name, spec.kind FROM (VALUES
        ('document_sources', 'source_ref', 'uri'),
        ('memory_items', 'managed_source_ref', 'uri'),
        ('memory_sources', 'source_ref', 'uri'),
        ('memory_usages', 'source_ref', 'uri'),
        ('resource_index_sources', 'uri', 'uri'),
        ('runtime_run_grants', 'context_key', 'uri'),
        ('service_action_authorizations', 'context_key', 'uri'),
        ('document_sources', 'source_kind', 'kind'),
        ('dream_receipts', 'subject_kind', 'kind'),
        ('memory_items', 'managed_source_kind', 'kind'),
        ('memory_sources', 'source_kind', 'kind'),
        ('memory_usages', 'source_kind', 'kind'),
        ('resource_index_sources', 'source_kind', 'kind'),
        ('work', 'data', 'json'), ('work', 'plan', 'json'), ('work', 'messages', 'json'),
        ('work', 'dispatch_result', 'json'), ('work', 'execution_result', 'json'),
        ('work', 'lifecycle_timing', 'json'), ('work_attempts', 'data', 'json'),
        ('service_work_mcp_receipts', 'receipt', 'json'),
        ('conversation_rounds', 'inference_admission', 'json'),
        ('conversation_round_attempts', 'inference_admission', 'json'),
        ('process_node_attempts', 'receipt', 'json'),
        ('process_node_runs', 'context', 'json'), ('process_runs', 'context', 'json'),
        ('messenger_messages', 'metadata', 'json')
    ) AS spec(table_name, column_name, kind)
    JOIN information_schema.columns observed ON observed.table_schema = 'public'
        AND observed.table_name = spec.table_name AND observed.column_name = spec.column_name
    LOOP
        CASE entry.kind
            WHEN 'uri' THEN EXECUTE format($sql$
                UPDATE public.%I SET %I = CASE WHEN starts_with(%I, 'task:')
                    THEN 'work:' || substr(%I, length('task:') + 1)
                    ELSE 'galaris://work/' || substr(%I, length('galaris://task/') + 1) END
                WHERE starts_with(%I, 'galaris://task/') OR starts_with(%I, 'task:')
            $sql$, entry.table_name, entry.column_name, entry.column_name, entry.column_name,
                entry.column_name, entry.column_name, entry.column_name);
            WHEN 'kind' THEN EXECUTE format($sql$
                UPDATE public.%I SET %I = replace(%I, 'task', 'work') WHERE %I IN ('task', 'task_outcome')
            $sql$, entry.table_name, entry.column_name, entry.column_name, entry.column_name);
            ELSE EXECUTE format($sql$
                UPDATE public.%I SET %I = pg_temp.galaris_rename_work_state(%I::jsonb, ARRAY[%L,%L])
                WHERE %I::text ~ 'galaris://task/|"([a-z_]*_)?task_[a-z_]+"[[:space:]]*:'
            $sql$, entry.table_name, entry.column_name, entry.column_name, entry.table_name,
                    entry.column_name, entry.column_name);
        END CASE;
    END LOOP;
END
$rename_refs$;
DROP FUNCTION pg_temp.galaris_rename_work_state(jsonb, text[]);
