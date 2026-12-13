-- Rank ordinary policies by strictness (disabled > ask > enabled). A NULL
-- default means the canonical name had no software policy in this old family,
-- but its explicit rows still participate, e.g. work_cancel.
WITH definitions(current_name, old_name, default_rank) AS (
    VALUES ('work_run', 'work_run', 0), ('work_run', 'work_submit', 1),
           ('work_get', 'work_get', 0), ('work_get', 'work_status', 0),
           ('work_resume', 'work_resume', 0), ('work_resume', 'work_retry', 0),
           ('work_cancel', 'work_cancel', NULL::integer),
           ('work_cancel', 'work_stop', 1), ('work_cancel', 'work_stop_conversation', 1)
),
old_global AS MATERIALIZED (
    SELECT p.id, p.function_name,
           CASE p.state WHEN 'disabled' THEN 2 WHEN 'ask' THEN 1 WHEN 'enabled' THEN 0
                        ELSE CASE WHEN p.enabled THEN 0 ELSE 2 END END AS rank
    FROM public.service_function_state p
    JOIN definitions d ON d.old_name=p.function_name
    WHERE p.service_id=$1 AND p.capability_kind='tool'
    ORDER BY p.id FOR UPDATE OF p
),
old_local AS MATERIALIZED (
    SELECT p.id, p.connection_id, p.function_name, d.current_name,
           CASE p.state WHEN 'disabled' THEN 2 WHEN 'ask' THEN 1 WHEN 'enabled' THEN 0
                        ELSE CASE WHEN p.enabled THEN 0 ELSE 2 END END AS rank
    FROM public.connection_function_state p
    JOIN public.connections c ON c.id=p.connection_id AND c.service_id=$1
    JOIN definitions d ON d.old_name=p.function_name
    WHERE p.capability_kind='tool'
    ORDER BY p.id FOR UPDATE OF p
),
global_families AS (
    SELECT d.current_name, max(coalesce(p.rank,d.default_rank)) AS rank,
           bool_or(p.id IS NOT NULL AND d.old_name<>d.current_name) AS retired_exists,
           bool_or(p.id IS NOT NULL AND d.old_name=d.current_name) AS current_exists
    FROM definitions d LEFT JOIN old_global p ON p.function_name=d.old_name
    GROUP BY d.current_name
),
local_owners AS (
    SELECT a.connection_id, a.current_name
    FROM old_local a
    JOIN global_families g USING(current_name)
    GROUP BY a.connection_id,a.current_name,g.retired_exists
    HAVING g.retired_exists OR bool_or(a.function_name<>a.current_name)
        OR ($2 AND a.current_name='work_run')
),
local_families AS (
    SELECT a.connection_id,a.current_name,max(coalesce(p.rank,g.rank,d.default_rank)) AS rank
    FROM local_owners a
    JOIN definitions d USING(current_name)
    LEFT JOIN old_global g ON g.function_name=d.old_name
    LEFT JOIN old_local p ON p.connection_id=a.connection_id AND p.function_name=d.old_name
    GROUP BY a.connection_id,a.current_name
),
upsert_global AS (
    INSERT INTO public.service_function_state(service_id,capability_kind,function_name,state,enabled)
    SELECT $1,'tool',current_name,CASE rank WHEN 2 THEN 'disabled' WHEN 1 THEN 'ask' ELSE 'enabled' END,rank=0
    FROM global_families
    WHERE retired_exists OR ($2 AND current_name='work_run' AND current_exists)
    ON CONFLICT(service_id,capability_kind,function_name) DO UPDATE
        SET state=EXCLUDED.state, enabled=EXCLUDED.enabled
    WHERE (service_function_state.state,service_function_state.enabled)
          IS DISTINCT FROM (EXCLUDED.state,EXCLUDED.enabled)
),
upsert_local AS (
    INSERT INTO public.connection_function_state(connection_id,capability_kind,function_name,state,enabled)
    SELECT connection_id,'tool',current_name,CASE rank WHEN 2 THEN 'disabled' WHEN 1 THEN 'ask' ELSE 'enabled' END,rank=0
    FROM local_families
    WHERE true
    ON CONFLICT(connection_id,capability_kind,function_name) DO UPDATE
        SET state=EXCLUDED.state, enabled=EXCLUDED.enabled
    WHERE (connection_function_state.state,connection_function_state.enabled)
          IS DISTINCT FROM (EXCLUDED.state,EXCLUDED.enabled)
),
drop_retired_globals AS (
    DELETE FROM public.service_function_state p
    USING old_global old, definitions d
    WHERE p.id=old.id AND old.function_name=d.old_name AND d.old_name<>d.current_name
)
DELETE FROM public.connection_function_state p
USING old_local old
WHERE p.id=old.id AND old.function_name<>old.current_name;
