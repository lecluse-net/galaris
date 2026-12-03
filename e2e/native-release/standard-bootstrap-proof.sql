BEGIN READ ONLY;
SELECT json_build_object(
  'assistant', agent.code, 'driver', agent.agent_driver,
  'explicit_profile', agent.profile_id, 'effective_profile', profile.id,
  'decision_model', decision.llm_name, 'conversation_model', conversation.llm_name,
  'conversation_effort', profile.text_low_reasoning_effort,
  'topic_model', dream.llm_name, 'topic_effort', profile.text_ultra_low_reasoning_effort,
  'topic_creation_mode', (SELECT value FROM public.params WHERE name = 'DREAM_TOPIC_CREATION_MODE'),
  'decision_fallback_policy', profile.decision_fallback_policy,
  'captures', (SELECT jsonb_object_agg(name, value) FROM public.params
    WHERE name IN ('CONTACT_CAPTURE_ENABLED', 'MEMORY_CAPTURE_ENABLED', 'MEMORY_CONTEXT_ENABLED')),
  'skills', (SELECT jsonb_agg(skill.code ORDER BY skill.code)
    FROM public.skills AS skill
    LEFT JOIN public.agent_skills AS assignment ON assignment.agent_id = agent.id AND assignment.skill_id = skill.id
    LEFT JOIN public.agent_skill_categories AS category ON category.agent_id = agent.id AND category.category_id = skill.category_id
    WHERE (skill.owner_agent_id IS NULL AND skill.enabled AND coalesce(assignment.active, category.active, skill.global_enabled))
       OR (skill.owner_agent_id = agent.id AND assignment.active IS TRUE)),
  'connections', (SELECT jsonb_agg(jsonb_build_array(service.code, connection.active) ORDER BY service.code, connection.id)
    FROM public.connections AS connection JOIN public.services AS service ON service.id = connection.service_id
    WHERE connection.agent_id = agent.id),
  'function_policy_fingerprint', (SELECT md5(coalesce(string_agg(state.capability_kind || ':' || state.function_name || ':' ||
    coalesce(state.state, state.enabled::text), ',' ORDER BY state.connection_id, state.capability_kind, state.function_name), ''))
    FROM public.connection_function_state AS state JOIN public.connections AS connection ON connection.id = state.connection_id
    WHERE connection.agent_id = agent.id)
)
FROM public.agents AS agent JOIN public.users AS owner ON owner.id = agent.user_id
JOIN public.params AS current_profile ON current_profile.name = 'llm_profile_id'
JOIN public.llm_profiles AS profile ON profile.id = coalesce(agent.profile_id, current_profile.value::integer)
JOIN public.llms AS decision ON decision.id = profile.decision_llm_id
JOIN public.llms AS conversation ON conversation.id = profile.text_low_llm_id
JOIN public.llms AS dream ON dream.id = profile.text_ultra_low_llm_id
WHERE agent.code = 'galaris' AND owner.email = 'first-install@example.com'
  AND decision.llm_name = 'typesafe/jev-1.13'
  AND conversation.llm_name = 'deepseek/deepseek-v4.1-flash-1017' AND dream.id = conversation.id
  AND NOT EXISTS (SELECT FROM public.agents WHERE code = 'first-native-text-agent');
COMMIT;
