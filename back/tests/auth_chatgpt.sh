# The administrator controls one shared pool. Consent is always personal.
(
    set -euo pipefail
    limit="$auth_origin/llm-providers/catalog/openai-chatgpt/concurrency"
    own="$auth_origin/llm/me/chatgpt"
    enabled='{"subscription_acknowledged":true}'
    disabled='{"subscription_acknowledged":false}'
    test "$(auth_status -X PUT "${other_bearer[@]}" "${json[@]}" -d '{"max_concurrent_calls":1}' "$limit")" = 403
    test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"max_concurrent_calls":true}' "$limit")" = 422
    test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"max_concurrent_calls":0}' "$limit")" = 200
    test "$(auth_db -c 'SELECT max_concurrent_calls FROM llm_chatgpt_settings WHERE id=1')" = 0
    test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d "$enabled" "$own")" = 200
    test "$(auth_http --fail "${other_bearer[@]}" "$own")" = null
    test "$(auth_status -X PUT "${other_bearer[@]}" "${json[@]}" -d "$enabled" "$own")" = 200
    test "$(auth_db -c "SELECT count(DISTINCT user_id) FROM llm_providers WHERE catalog_code='openai-chatgpt' AND is_active AND user_id IN ($admin_id,$other_id)")" = 2
    test "$(auth_status -X PUT "${other_bearer[@]}" "${json[@]}" -d "$disabled" "$own")" = 200
    test "$(auth_http --fail "${other_bearer[@]}" "$own")" = null
    [[ $(auth_http --fail "${admin[@]}" "$own") == *'"subscription_acknowledged":true'* ]]
)
