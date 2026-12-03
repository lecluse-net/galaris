-- Read the installed model rather than inferring capabilities from its name.
BEGIN READ ONLY;
SELECT json_build_object(
    'provider', provider.catalog_code, 'model', model.llm_name,
    'primary_capability', model.primary_capability, 'service_capabilities', model.service_capabilities,
    'legacy_primary_chat_gate', model.primary_capability = 'chat',
    'declared_chat_capability', model.service_capabilities @> '["chat"]'::jsonb,
    'input_text', model.input_text, 'output_text', model.output_text,
    'selected_effort', profile.text_low_reasoning_effort, 'decision_model', profile.decision_llm_id,
    'provider_key_configured', provider.api_key IS NOT NULL
  )
  FROM public.agents AS agent
  JOIN public.users AS owner ON owner.id = agent.user_id
  JOIN public.llm_profiles AS profile ON profile.id = agent.profile_id
  JOIN public.llms AS model ON model.id = profile.text_low_llm_id
  JOIN public.llm_providers AS provider ON provider.id = model.llm_provider_id
  WHERE agent.code = 'first-native-text-agent' AND owner.email = 'first-install@example.com';
COMMIT;
