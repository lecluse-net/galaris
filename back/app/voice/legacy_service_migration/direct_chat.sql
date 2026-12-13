-- Convert this test's destination to Chat, without modifying an existing Chat definition.
INSERT INTO public.services (code, label, description, connection_schema, can_disable, messenger_config)
VALUES ('chat', 'Synthetic Chat', 'Synthetic transfer destination', '{"params":{}}', false, '{"service":"internal"}')
ON CONFLICT (code) DO NOTHING;
UPDATE public.connections c SET service_id = chat.id FROM public.services chat, public.services conversation
WHERE c.service_id = conversation.id AND conversation.code = 'conversation' AND chat.code = 'chat';
DELETE FROM public.services WHERE code = 'conversation';
