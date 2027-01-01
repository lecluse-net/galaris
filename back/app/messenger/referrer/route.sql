SELECT m.messenger_room_id AS room,m.id AS source,$1::integer AS agent,u.id AS "user",
                m.connection_id AS connection,m.service_id AS service,CASE WHEN m.platform='matrix' THEN l.protocol_cursors->>'matrix_account' END AS account,
                CASE WHEN m.platform='telegram' THEN l.protocol_cursors->>'telegram_bot' END AS telegram_bot,
                CASE WHEN m.platform='whatsapp' THEN m.metadata->>'recipient_id' END AS whatsapp_number,
                CASE WHEN m.platform=$8 THEN rtrim(btrim(service.messenger_config#>>'{settings,base_url}'),'/') END AS provider_base,
                CASE WHEN m.platform='one_bot' THEN service.messenger_config#>>'{settings,platform}' END AS one_bot_platform
             FROM public.work w
             LEFT JOIN public.messenger_interactions i ON to_jsonb(i.id)=w.data#>'{input_request,key}'
             JOIN public.messenger_messages m ON m.connection_id=$2 AND m.user_id=$3
             JOIN public.services service ON service.id=m.service_id
             JOIN public.messenger_rooms r ON r.id=m.messenger_room_id AND r.kind='direct'
             JOIN public.users u ON u.id=m.requester_user_id AND u.is_active AND NOT u.invitation_pending
             LEFT JOIN LATERAL (SELECT protocol_cursors FROM public.messenger_listener_state
                WHERE connection_id=m.connection_id FOR SHARE) l ON true
             WHERE ($9::uuid IS NULL OR m.id=$9) AND w.id=$4 AND u.id=$5 AND m.platform=$6 AND m.direction='inbound'
               AND m.deleted_at IS NULL AND ((m.status='admitted' AND m.metadata ? 'rust_external_admitted_round')
                    OR (m.platform='one_bot' AND m.status='received' AND m.metadata ? 'rust_external_observation'
                        AND m.reply_to IS NULL AND service.messenger_config#>>'{settings,platform}' IS NOT NULL)
                    /* polling admission */)
               AND (CASE WHEN m.platform IN ('whatsapp',$8,'one_bot') THEN m.metadata->>'recipient_id'
                    ELSE l.protocol_cursors->>($7::text) END) IS NOT NULL AND r.deleted_at IS NULL
               AND (NOT w.data ? 'input_request' OR i.metadata->(m.platform||'_source')=to_jsonb(m.id))
             ORDER BY m.created_at DESC,m.id DESC LIMIT 1 FOR SHARE OF u
