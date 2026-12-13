WITH filtered AS NOT MATERIALIZED (
    SELECT code AS service_code, label, code = ANY($4::text[]) AS integrated, NOT can_disable AS system
    FROM public.services
    WHERE ($1 = '' OR code ILIKE '%' || $1 || '%' OR label ILIKE '%' || $1 || '%')
        AND CASE $2
            WHEN 'integrated' THEN code = ANY($4::text[])
            WHEN 'custom' THEN code <> ALL($4::text[])
            WHEN 'system' THEN NOT can_disable
            ELSE true
        END
        AND CASE $3
            WHEN 'mcp' THEN coalesce(mcp_config NOT IN ('null', '{}'), false) OR code = ANY($5::text[])
            WHEN 'api' THEN coalesce(rest_config NOT IN ('null', '{}'), false)
            WHEN 'file_share' THEN coalesce(file_share_config NOT IN ('null', '{}'), false)
            WHEN 'messenger' THEN coalesce(messenger_config NOT IN ('null', '{}'), false)
            WHEN 'listener' THEN coalesce(listener_config NOT IN ('null', '{}'), false)
            WHEN 'mail' THEN coalesce(mail_config <> 'null', false)
            WHEN 'calendar' THEN coalesce(calendar_config <> 'null', false)
            WHEN 'work' THEN coalesce(work_config NOT IN ('null', '{}'), false)
            WHEN 'task' THEN coalesce(work_config NOT IN ('null', '{}'), false)
            ELSE true
        END
), page AS (
    SELECT service_code, label, integrated, system FROM filtered ORDER BY service_code OFFSET $6 LIMIT $7
)
SELECT (SELECT count(*) FROM filtered), coalesce((SELECT jsonb_agg(page ORDER BY service_code) FROM page), '[]'::jsonb);
