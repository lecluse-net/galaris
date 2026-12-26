# A rollback or disabled event triggers could conceal a CREATE SCHEMA. Deny
# it at the database level throughout installation, upgrade and replay.
database -c 'CREATE DATABASE model_preview' >/dev/null
database -d model_preview <<'SQL' >/dev/null
CREATE EXTENSION vector;
CREATE EXTENSION pg_trgm;
CREATE ROLE model_updater LOGIN PASSWORD 'synthetic-preview-only';
ALTER SCHEMA public OWNER TO model_updater;
CREATE SCHEMA galaris_memory_runtime AUTHORIZATION model_updater;
SQL
test "$(database -d model_preview -c "SELECT has_database_privilege('model_updater',current_database(),'CREATE')")" = f
model_preview_dbadmin() {
    "${compose[@]}" exec -T -e POSTGRES_DB=model_preview -e POSTGRES_USER=model_updater \
        -e POSTGRES_PASSWORD=synthetic-preview-only backend galaris-backend dbadmin "$@"
}
test "$(model_preview_dbadmin ddl models)" = "$model_ddl"
restricted_preview=$(model_preview_dbadmin synchronize --mode test --dry-run)
[[ "$restricted_preview" == *'"schema_changed":true'* ]]
test "$(database -d model_preview -c "SELECT to_regclass('public.users') IS NULL")" = t
installed=$(model_preview_dbadmin synchronize --mode test)
[[ "$installed" == *'"verdict":"converged"'* ]]
database -d model_preview <<'SQL' >/dev/null
ALTER TABLE public.users ALTER COLUMN email DROP NOT NULL;
DROP INDEX public.ix_users_display_name;
CREATE INDEX ix_users_display_name ON public.users (email);
ALTER TABLE public.users ADD COLUMN local_annotation text DEFAULT 'local';
CREATE INDEX local_annotation_index ON public.users(local_annotation);
INSERT INTO public.users(id,email,hashed_password,is_active)
VALUES (910000007,NULL,'synthetic',true);
SQL
pending=$(model_preview_dbadmin synchronize --mode test)
jq -e '.verdict == "converged" and .required_columns == ["users.email"] and (.warnings | any(contains("users.email")))' <<<"$pending" >/dev/null
test "$(database -d model_preview -c "SELECT email IS NULL AND local_annotation = 'local'
    FROM public.users WHERE id=910000007")" = t
test "$(database -d model_preview -c "SELECT pg_get_indexdef('public.ix_users_display_name'::regclass) LIKE '%(display_name)'
    AND to_regclass('public.local_annotation_index') IS NOT NULL")" = t
model_preview_dbadmin verify-online
model_preview_dbadmin synchronize --mode test | jq -e '.verdict == "converged" and (.schema_changed | not) and (.warnings | length > 0)' >/dev/null
database -d model_preview -c "UPDATE public.users SET email='backfill@example.invalid' WHERE id=910000007" >/dev/null
repaired=$(model_preview_dbadmin synchronize --mode test)
[[ "$repaired" == *'"verdict":"converged"'*'"schema_changed":true'* ]]
test "$(database -d model_preview -c "SELECT attnotnull FROM pg_attribute WHERE attrelid='public.users'::regclass AND attname='email'")" = t
replayed=$(model_preview_dbadmin synchronize --mode test)
[[ "$replayed" == *'"verdict":"converged"'*'"schema_changed":false'* ]]
test "$(database -d model_preview -c 'SELECT email FROM public.users WHERE id=910000007')" = backfill@example.invalid
# A dry-run must recognize the same legacy partial index as an actual upgrade,
# without releasing uniqueness or leaving either replacement behind.
database -d model_preview <<'SQL' >/dev/null
BEGIN;
DROP INDEX public.uq_llm_provider_chatgpt_owner, public.uq_llm_provider_catalog_code;
CREATE UNIQUE INDEX uq_llm_provider_catalog_code ON public.llm_providers (catalog_code) WHERE deleted_at IS NULL;
COMMIT;
SQL
provider_indexes() {
    database -d model_preview -c "SELECT indexdef FROM pg_indexes WHERE schemaname='public'
        AND indexname IN ('uq_llm_provider_chatgpt_owner','uq_llm_provider_catalog_code') ORDER BY indexname"
}
original_indexes=$(provider_indexes)
projected=$(model_preview_dbadmin synchronize --mode test --dry-run)
jq -e '.schema_projections | index("app.llm.coexist_provider_catalog_index") != null' <<<"$projected" >/dev/null
test "$(provider_indexes)" = "$original_indexes"
model_preview_dbadmin synchronize --mode test >/dev/null
test "$(provider_indexes | grep -c 'CREATE UNIQUE INDEX.*openai-chatgpt')" = 2
model_preview_dbadmin synchronize --mode test | jq -e '.verdict == "converged" and .schema_changed == false' >/dev/null
# Replay an installation with the previous pair of partial indexes.
database -d model_preview <<'SQL' >/dev/null
BEGIN;
DROP INDEX public.uq_llm_provider_chatgpt_owner, public.uq_llm_provider_catalog_code;
CREATE UNIQUE INDEX uq_llm_provider_catalog_code ON public.llm_providers (catalog_code)
    WHERE deleted_at IS NULL AND catalog_code <> 'openai-codex';
CREATE UNIQUE INDEX uq_llm_provider_chatgpt_owner ON public.llm_providers (user_id)
    WHERE deleted_at IS NULL AND catalog_code = 'openai-codex';
INSERT INTO public.llm_providers(id,name,catalog_code,provider_type,base_url,user_id,oauth_credentials,subscription_acknowledged)
VALUES (910000001,'Synthetic owner','openai-codex','openai_codex','https://example.invalid',910000007,'synthetic',true),
       (910000002,'Synthetic template','openai-codex','openai_codex','https://example.invalid',NULL,NULL,false),
       (910000003,'Synthetic API','openai-api','openai_compatible','https://example.invalid',NULL,NULL,false);
COMMIT;
SQL
original_indexes=$(provider_indexes)
model_preview_dbadmin synchronize --mode test --dry-run | jq -e '.schema_projections | index("app.llm.coexist_provider_catalog_index") != null' >/dev/null
test "$(provider_indexes)" = "$original_indexes"
test "$(database -d model_preview -c "SELECT count(*) FROM llm_providers WHERE catalog_code='openai-codex'")" = 2
model_preview_dbadmin synchronize --mode test | jq -e '.verdict == "converged"' >/dev/null
model_preview_dbadmin synchronize --mode test | jq -e '.verdict == "converged" and .schema_changed == false' >/dev/null
test "$(database -d model_preview -c "SELECT count(*) FROM llm_providers WHERE
    (catalog_code='openai-chatgpt' AND provider_type='openai_chatgpt' AND
      ((id=910000001 AND user_id=910000007 AND subscription_acknowledged AND oauth_credentials='synthetic')
        OR (id=910000002 AND user_id IS NULL)))
    OR (id=910000003 AND catalog_code='openai-api' AND provider_type='openai_compatible')")" = 3
if duplicate=$(database -d model_preview -c "UPDATE llm_providers SET user_id=910000007 WHERE id=910000002" 2>&1); then
    echo 'Duplicate personal ChatGPT account accepted.' >&2
    exit 1
fi
[[ "$duplicate" == *'uq_llm_provider_chatgpt_owner'* ]]
# A modified index is repaired automatically. Preview leaves it in place.
database -d model_preview <<'SQL' >/dev/null
BEGIN;
-- Retire the extra template so the intentionally stricter index can be installed.
UPDATE public.llm_providers SET deleted_at=now() WHERE id=910000002;
DROP INDEX public.uq_llm_provider_catalog_code;
CREATE UNIQUE INDEX uq_llm_provider_catalog_code ON public.llm_providers (catalog_code) WHERE deleted_at IS NULL AND catalog_code IS NOT NULL;
COMMIT;
SQL
unexpected_indexes=$(provider_indexes)
model_preview_dbadmin synchronize --mode test --dry-run | jq -e '.schema_changed' >/dev/null
test "$(provider_indexes)" = "$unexpected_indexes"
model_preview_dbadmin synchronize --mode test | jq -e '.verdict == "converged" and .schema_changed' >/dev/null
test "$(provider_indexes | grep -c 'CREATE UNIQUE INDEX.*openai-chatgpt')" = 2
model_preview_dbadmin synchronize --mode test | jq -e '.verdict == "converged" and (.schema_changed | not)' >/dev/null
database -c 'DROP DATABASE model_preview' >/dev/null
database -c 'DROP ROLE model_updater' >/dev/null
echo 'Model export, installation, upgrade and replay succeeded without database CREATE privileges.'
