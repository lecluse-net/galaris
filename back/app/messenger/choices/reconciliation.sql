-- Delivery and attachment were separate commits in Python. If attachment
-- lost a race, recover the original private prompt by its idempotency key.
WITH decisions AS (
    SELECT i.id, a.source, coalesce(u.language,i.metadata->>'language','fr') AS language,
        a.status='denied' AND a.decision_source='connection_off' AS disconnected,
        CASE WHEN a.status='denied' AND a.decision_source='connection_off' THEN 'deny'
        WHEN a.decision_source='human' AND a.decided_at IS NOT NULL THEN
            (CASE WHEN a.status='denied' THEN 'deny' ELSE 'allow' END) ||
            (CASE WHEN a.runtime_permission_id IS NOT NULL
                    OR (a.mode IN ('enabled','disabled') AND a.policy_source='connection')
                  THEN '_always' ELSE '' END)
        END AS choice
    FROM public.messenger_interactions i
    JOIN public.service_action_authorizations a
      ON a.id=CASE WHEN i.metadata->>'authorization_request_id' ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
                   THEN (i.metadata->>'authorization_request_id')::uuid END
     AND i.agent_id=a.agent_id AND i.user_id='user:'||a.approver_user_id::text
     AND i.metadata->>'idempotency_key'='authorization:'||a.id::text
     AND (a.interaction_id IS NULL OR a.interaction_id=i.id)
    JOIN public.users u ON u.id=a.approver_user_id
    WHERE ($1::uuid IS NULL OR a.id=$1) AND a.status<>'pending'
      AND i.kind='tool_action_authorization' AND i.status IN ('PENDING','PROCESSING')
), prompts AS (
    SELECT i.id,d.choice,d.disconnected,coalesce(
        CASE WHEN d.disconnected THEN CASE d.language
            WHEN 'en' THEN 'Denied because the connection is unavailable.'
            WHEN 'zh' THEN '连接不可用，已拒绝请求。'
            ELSE 'Demande refusée car la connexion est indisponible.'
        END END,
        (SELECT item->>'label' FROM jsonb_array_elements(
            CASE WHEN jsonb_typeof(i.options)='array' THEN i.options ELSE '[]'::jsonb END
        ) item WHERE item->>'id'=d.choice LIMIT 1),
        -- Old prompts may lack either permanent option. Render only
        -- the committed decision without extending the original choices.
        CASE WHEN d.choice='allow_always' THEN
            CASE d.language
                WHEN 'en' THEN CASE WHEN d.source='runtime' THEN 'Always allow this action type' ELSE 'Always allow this function' END
                WHEN 'zh' THEN CASE WHEN d.source='runtime' THEN '始终允许此类操作' ELSE '始终允许此功能' END
                ELSE CASE WHEN d.source='runtime' THEN 'Toujours autoriser ce type d’action' ELSE 'Toujours autoriser cette fonction' END
            END
        WHEN d.choice='deny_always' THEN
            CASE d.language
                WHEN 'en' THEN CASE WHEN d.source='runtime' THEN 'Always deny this action type' ELSE 'Always deny this function' END
                WHEN 'zh' THEN CASE WHEN d.source='runtime' THEN '始终禁止此类操作' ELSE '始终禁止此功能' END
                ELSE CASE WHEN d.source='runtime' THEN 'Toujours interdire ce type d’action' ELSE 'Toujours interdire cette fonction' END
            END
        END
    ) AS label
    FROM decisions d JOIN public.messenger_interactions i ON i.id=d.id
), selected AS (
    SELECT i.id,p.choice,p.label,p.disconnected
    FROM public.messenger_interactions i JOIN prompts p ON i.id=p.id
    WHERE (p.choice IS NOT NULL AND p.label IS NOT NULL AND i.status IN ('PENDING','PROCESSING'))
       OR (p.choice IS NULL AND i.status='PENDING' AND (i.expires_at IS NULL OR i.expires_at>statement_timestamp()))
    ORDER BY i.created_at,i.id LIMIT 50 FOR UPDATE OF i SKIP LOCKED
)
UPDATE public.messenger_interactions i SET
    status=CASE WHEN s.choice IS NULL THEN i.status ELSE 'RESOLVED' END,
    expires_at=CASE WHEN s.choice IS NULL THEN statement_timestamp() ELSE i.expires_at END,
    resolved_at=CASE WHEN s.choice IS NULL THEN i.resolved_at ELSE statement_timestamp() END,
    processing_token=NULL,processing_expires_at=NULL,
    resolution=CASE WHEN s.choice IS NULL THEN i.resolution ELSE
        jsonb_build_object('interaction_id',i.id,'kind',i.kind,'option_id',s.choice,
            'metadata',i.metadata-'_body_html'-'_authorization_process_diagram'-'_reminder_delays'-'_reminder_due',
            'text',s.label) || CASE WHEN s.disconnected THEN '{"connection_unavailable":true}'::jsonb ELSE '{}'::jsonb END
        END
FROM selected s WHERE i.id=s.id RETURNING i.room_id,nullif(i.prompt_message_id,'')
