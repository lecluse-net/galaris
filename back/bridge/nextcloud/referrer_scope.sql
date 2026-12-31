OR (m.platform=$8 AND m.status='received' AND m.remote_message_id ~ '^[1-9][0-9]*$'
                        AND NOT m.metadata ? 'native_goal_reply' AND service.messenger_config#>>'{settings,base_url}' IS NOT NULL)
