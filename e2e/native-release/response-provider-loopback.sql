-- The administrator created the actual OpenRouter credential through HTTP.
-- Replace only the endpoint on the isolated database to avoid external traffic.
BEGIN;

UPDATE public.llm_providers SET base_url = 'http://127.0.0.1:19091/api/v1'
  WHERE catalog_code = 'openrouter' AND user_id IS NULL AND deleted_at IS NULL
    AND base_url = 'https://openrouter.ai/api/v1' AND api_key IS NOT NULL AND is_active
RETURNING true AS configured_fixture \gset
\echo Rebound only the OpenRouter URL and preserved the credential supplied through the public API

COMMIT;
