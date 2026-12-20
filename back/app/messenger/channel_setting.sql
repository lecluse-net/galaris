LEFT JOIN LATERAL (
    SELECT param_value FROM public.connection_params
    WHERE connection_id=c.id AND param_name='chat.channel_enabled' FOR SHARE
) setting ON true
