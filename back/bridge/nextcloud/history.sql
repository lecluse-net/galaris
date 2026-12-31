WITH events AS (
    SELECT item, n, item->>'id' AS remote, item->>'sender' AS sender,
           CASE WHEN item->>'sender'=$2::text THEN 'outbound' ELSE 'inbound' END AS direction
    FROM jsonb_array_elements($1::jsonb) WITH ORDINALITY AS page(item,n)
), latest AS (
    SELECT DISTINCT ON(remote,direction) * FROM events ORDER BY remote,direction,n DESC
), recorded AS (
    INSERT INTO public.messenger_messages AS m (
        id, connection_id, service_id, platform, remote_message_id, direction, messenger_room_id,
        messenger_user_id, sender_messenger_user_id, requester_user_id, counts_as_unread,
        room_id, user_id, text, attachments, status, metadata, created_at
    )
    SELECT gen_random_uuid(),$3,$4,'nextcloud_talk',remote,direction,$5,
           u.id,u.id,CASE WHEN direction='inbound' THEN u.galaris_user_id END,false,
           $6,NULLIF(sender,''),item->>'text',item->'files',
           CASE WHEN direction='inbound' THEN 'received' ELSE 'sent' END,
           jsonb_build_object('sender_id',sender,'sender_display_name',item->>'label',
               'sender_agent_id',NULL,'sender_is_ai',false,'sender_profile','{}'::jsonb,
               'recipient_id',$2::text,'recipient_display_name','','recipient_agent_id',NULL,
               'recipient_is_ai',false),
           CASE WHEN (item->>'timestamp')::bigint>0
                THEN to_timestamp((item->>'timestamp')::double precision) ELSE now() END
    FROM latest LEFT JOIN public.messenger_users u
      ON u.service_id=$4 AND u.external_id=sender AND u.deleted_at IS NULL
    ON CONFLICT(connection_id,remote_message_id,direction) DO UPDATE SET
        text=excluded.text, attachments=excluded.attachments, created_at=excluded.created_at,
        metadata=m.metadata || excluded.metadata, messenger_user_id=excluded.messenger_user_id,
        sender_messenger_user_id=excluded.sender_messenger_user_id, user_id=excluded.user_id
    WHERE m.messenger_room_id=excluded.messenger_room_id AND m.service_id=excluded.service_id
      AND m.platform=excluded.platform AND m.deleted_at IS NULL
      AND NOT (m.metadata ?| ARRAY['rust_external_delivery/v1','native_goal_reply','rust_external_observation'])
      AND (m.text,m.attachments,m.created_at,m.metadata,m.messenger_user_id,m.sender_messenger_user_id,m.user_id)
          IS DISTINCT FROM (excluded.text,excluded.attachments,excluded.created_at,m.metadata || excluded.metadata,
                            excluded.messenger_user_id,excluded.sender_messenger_user_id,excluded.user_id)
    RETURNING id,remote_message_id,direction
), visible AS (
    SELECT * FROM recorded
    UNION ALL
    -- Unchanged imports and protected live deliveries keep their existing IDs.
    -- The receiver holds the exact connection and room locks through the page.
    SELECT m.id,m.remote_message_id,m.direction FROM public.messenger_messages m
    JOIN latest ON latest.remote=m.remote_message_id AND latest.direction=m.direction
    WHERE m.connection_id=$3 AND m.service_id=$4 AND m.messenger_room_id=$5 AND m.platform='nextcloud_talk'
      AND m.deleted_at IS NULL AND NOT EXISTS (SELECT FROM recorded WHERE recorded.id=m.id)
)
SELECT recorded.id FROM events JOIN visible recorded
  ON recorded.remote_message_id=events.remote AND recorded.direction=events.direction
ORDER BY events.n
