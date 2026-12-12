-- A receipt may outlive its message, account or authorization. Include the
-- versions in the observation so edits during IMAP invalidate the answer.
SELECT c.id AS connection_id, 'mail/' || s.xmin::text || '/' || receipt.id::text || '/'
       || receipt.xmin::text || '/' || encode(sha256(convert_to(params.snapshot::text, 'UTF8')), 'hex') AS stamp
FROM public.connections c
JOIN public.services s ON s.id=c.service_id
JOIN public.mail_inbound_receipts receipt
    ON receipt.connection_id = c.id AND receipt.agent_id = c.agent_id
    AND receipt.message_ref = split_part(source.uri,'/',6)
    AND receipt.authorization_generation::text = split_part(source.uri,'/',7)
    AND receipt.authorized_at IS NOT NULL AND receipt.configuration_fingerprint IS NOT NULL
    AND receipt.content IS NOT NULL AND receipt.status NOT IN ('blocked','rejected')
LEFT JOIN public.connection_function_state local_mail
    ON local_mail.connection_id = c.id AND local_mail.capability_kind = 'tool'
    AND local_mail.function_name = 'mail_process'
LEFT JOIN public.service_function_state global_mail
    ON global_mail.service_id = s.id AND global_mail.capability_kind = 'tool'
    AND global_mail.function_name = 'mail_process'
CROSS JOIN LATERAL (
    SELECT coalesce(jsonb_object_agg(p.param_name,p.param_value),'{}') AS snapshot,
           coalesce(s.mail_config#>>'{param_map,approver_user_id}','approver_user_id') AS approver
    FROM public.connection_params p WHERE p.connection_id=c.id
) params
CROSS JOIN LATERAL (
    SELECT CASE WHEN s.global_params->params.approver->>'forced'='true'
                THEN nullif(s.global_params->params.approver->>'value','')
                ELSE coalesce(nullif(params.snapshot->>params.approver,''),
                              nullif(s.global_params->params.approver->>'value','')) END AS approver
) effective
WHERE $5::boolean AND c.agent_id=$1 AND c.active AND s.code=source.scheme
  AND jsonb_typeof(s.mail_config)='object' AND coalesce(s.file_share_config->>'service','mail')='mail'
  AND source.uri COLLATE "C" LIKE s.code || '://account/' || c.id::text || '/indexed/%'
  AND (effective.approver IS NULL OR EXISTS (SELECT FROM public.users u
       WHERE u.id::text=effective.approver AND u.is_active))
  AND coalesce(
      coalesce(local_mail.state, CASE local_mail.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END),
      coalesce(global_mail.state, CASE global_mail.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END),
      'ask'
  ) <> 'disabled'
OFFSET 0
