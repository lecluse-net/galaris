# Sourced by bin/test-back-rust.sh in its disposable stack. The database starts
# with DbAdmin seed data and no users. Inputs and credentials are synthetic.
auth_origin=http://127.0.0.1:8000/api
auth_http() {
    "${compose[@]}" exec -T backend curl --silent --show-error --max-time 10 "$@"
}
auth_db() {
    "${compose[@]}" exec -T postgres psql -XAt -v ON_ERROR_STOP=1 -U rust_test -d rust_test "$@"
}
auth_status() { auth_http -o /dev/null -w '%{http_code}' "$@"; }
auth_value() { sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p"; }
auth_id() { sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p'; }
auth_cookie() { sed -n 's/^[Ss]et-[Cc]ookie: galaris_refresh=\([^;]*\);.*/\1/p'; }

admin_json='{"email":"admin@example.com","password":"Synthetic!Admin42","display_name":"Synthetic Admin"}'
other_json='{"email":"other@example.com","password":"Synthetic!Other53"}'
json=(-H 'Content-Type: application/json')
[[ "$(auth_http --fail "$auth_origin/auth/registration-status")" == *'"initial_admin_required":true'* ]]

# Only one simultaneous bootstrap wins. A losing request never receives the role.
mapfile -t bootstrap < <(printf '%s\n' "$(auth_status "${json[@]}" -d "$admin_json" "$auth_origin/auth/register")" &
    printf '%s\n' "$(auth_status "${json[@]}" -d "$admin_json" "$auth_origin/auth/register")" & wait)
[[ "${bootstrap[*]}" == '201 403' || "${bootstrap[*]}" == '403 201' ]]
test "$(auth_db -c "SELECT count(*) FROM users u JOIN assignments a ON a.user_id=u.id JOIN roles r ON r.id=a.role_id WHERE r.code='admin' AND is_default")" = 1
test "$(auth_status "${json[@]}" -d "$other_json" "$auth_origin/auth/register")" = 403

# The committed signup proposes the assistant and grants its access atomically.
assistant_id=$(auth_db -c "SELECT value FROM params WHERE name='galaris.agent_id'")
[[ "$assistant_id" =~ ^[0-9]+$ ]]
test "$(auth_db -v assistant="$assistant_id" <<'SQL'
SELECT count(*) FROM agents g JOIN assignments a ON a.user_id=g.user_id
 JOIN roles r ON r.id=a.role_id
 WHERE g.id=:assistant AND g.code='galaris' AND g.agent_driver='internal' AND g.profile_id IS NULL
   AND g.avatar IS NOT NULL AND r.code='admin' AND a.deleted_at IS NULL;
SQL
)" = 1
test "$(auth_db -v assistant="$assistant_id" <<'SQL'
SELECT string_agg(s.code,',' ORDER BY s.code)
 FROM connections c JOIN services s ON s.id=c.service_id
 WHERE c.agent_id=:assistant AND c.active AND s.code IN ('agent','chat','galaris','lab','service','topic','work');
SQL
)" = 'agent,chat,galaris,lab,service,topic,work'
test "$(auth_db -v assistant="$assistant_id" <<'SQL'
SELECT string_agg(s.code,',' ORDER BY s.code)
 FROM agent_skills a JOIN skills s ON s.id=a.skill_id
 WHERE a.agent_id=:assistant AND a.active AND NOT s.global_enabled;
SQL
)" = 'galaris-knowledge,galaris-lab,galaris-plugin-development'
test "$(auth_db -v assistant="$assistant_id" <<'SQL'
SELECT count(*) FROM connections c JOIN services s ON s.id=c.service_id
 JOIN connection_function_state f ON f.connection_id=c.id
 JOIN connection_params p ON p.connection_id=c.id
 WHERE c.agent_id=:assistant AND s.code='agent' AND f.function_name='agent_list'
   AND f.state='enabled' AND p.param_name='services.management_scope' AND p.param_value='all';
SQL
)" = 1

echo 'Rust signup proposed the installation assistant with its initial Services and skills.'

admin_login=$(auth_http --fail -i "${json[@]}" -d "$admin_json" "$auth_origin/auth/login-json")
admin_access=$(auth_value access_token <<<"$admin_login")
admin_cookie=$(auth_cookie <<<"$admin_login")
[[ -n "$admin_access" && -n "$admin_cookie" && "$admin_login" == *'HttpOnly'*'Path=/api/auth'*'SameSite=lax'* ]]
admin=(-H "Authorization: Bearer $admin_access")
admin_profile=$(auth_http --fail "${admin[@]}" "$auth_origin/auth/me")
admin_id=$(auth_id <<<"$admin_profile")
[[ "$admin_profile" == *'"email":"admin@example.com"'* && -n "$admin_id" ]]
assistant_profile=$(auth_http --fail "${admin[@]}" "$auth_origin/agents/$assistant_id")
[[ "$assistant_profile" == *'"first_name":"Galaris"'* && "$assistant_profile" == *'"has_avatar":true'* ]]
assistant_avatar_type=$(auth_http --fail -o /dev/null -w '%{content_type}' "${admin[@]}" "$auth_origin/agents/$assistant_id/avatar")
test "$assistant_avatar_type" = image/jpeg

# Retention runs at startup and must leave the existing login plus replay
# evidence intact across a server restart.
auth_db -v owner="$admin_id" >/dev/null <<'SQL'
INSERT INTO user_refresh_sessions (user_id,family_id,token_hash,expires_at,revoked_at) VALUES
 (:owner,'fixture-old',repeat('1',64),clock_timestamp()-interval '8 days',now()),
 (:owner,'fixture-recent',repeat('2',64),clock_timestamp()-interval '1 day',now()),
 (:owner,'fixture-replayed',repeat('3',64),clock_timestamp()+interval '1 day',now());
SQL
"${compose[@]}" restart backend
"${compose[@]}" up --no-build --detach --wait --wait-timeout 30 backend
for _ in {1..20}; do
    retained=$(auth_db -c "SELECT string_agg(family_id,',' ORDER BY family_id) FROM user_refresh_sessions WHERE family_id LIKE 'fixture-%'")
    if [[ "$retained" == 'fixture-recent,fixture-replayed' ]]; then break; fi
    sleep 0.1
done
test "$retained" = 'fixture-recent,fixture-replayed'
test "$(auth_status "${admin[@]}" "$auth_origin/auth/me")" = 200

test "$(auth_status -X DELETE "${admin[@]}" "$auth_origin/auth/me")" = 409
test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"is_active":false}' "$auth_origin/auth/me")" = 409
test "$(auth_status -X PUT "${admin[@]}" "$auth_origin/auth/me/help-dismissals/synthetic-help")" = 204
test "$(auth_http --fail "${admin[@]}" "$auth_origin/auth/me/help-dismissals")" = '["synthetic-help"]'

admin_role=$(auth_db -c "SELECT id FROM roles WHERE code='admin'")
admin_assignment=$(auth_db -c "SELECT id FROM assignments WHERE user_id=$admin_id AND is_default")
[[ "$(auth_http --fail "${admin[@]}" "$auth_origin/authorize/users/$admin_id/assignments")" == *'"role":{"id":'*'"code":"admin"'* ]]
test "$(auth_status -X PUT "${admin[@]}" "$auth_origin/authorize/assignments/$admin_assignment/default")" = 200
test "$(auth_status "${admin[@]}" "${json[@]}" -d "{\"role_id\":$admin_role}" "$auth_origin/authorize/switch-role")" = 200
test "$(auth_status "${admin[@]}" "${json[@]}" -d '{"role_id":2147483647}' "$auth_origin/authorize/switch-role")" = 403
auth_db -v owner="$admin_id" >/dev/null <<'SQL'
INSERT INTO share_configs (id,resource_kind,global_access) VALUES
 ('00000000-0000-4000-8000-000000000101','document',2),
 ('00000000-0000-4000-8000-000000000102','document',0);
INSERT INTO documents (id,title,provider_code,resource_id,content_hash,owner_user_id,share_id,share_kind)
 SELECT id, 'Synthetic access fixture', 'native', id::text, repeat('0',64), :owner, id, 'document'
 FROM share_configs WHERE id IN ('00000000-0000-4000-8000-000000000101','00000000-0000-4000-8000-000000000102');
SQL
other=$(auth_http --fail "${admin[@]}" "${json[@]}" -d "$other_json" "$auth_origin/auth/users")
other_id=$(auth_id <<<"$other")
[[ "$other" == *'"email":"other@example.com"'* && -n "$other_id" ]]
test "$(auth_db -c "SELECT share_id,can_write FROM share_effective_access WHERE user_id=$other_id")" = '00000000-0000-4000-8000-000000000101|t'
test "$(auth_status "${admin[@]}" "${json[@]}" -d "$other_json" "$auth_origin/auth/users")" = 400
listing=$(auth_http --fail -i "${admin[@]}" "$auth_origin/auth/users?include_access=true&search=other&limit=1")
[[ "$listing" == *'x-total-count: 1'*'"email":"other@example.com"'*'"assignments":[]'* ]]

# OAuth2 form and Web login share the same persistent session implementation.
other_login=$(auth_http --fail -i --data-urlencode 'username=other@example.com' --data-urlencode 'password=Synthetic!Other53' "$auth_origin/auth/login")
other_cookie=$(auth_cookie <<<"$other_login")
other_access=$(auth_value access_token <<<"$other_login")
other_bearer=(-H "Authorization: Bearer $other_access")
test "$(auth_status "${other_bearer[@]}" "$auth_origin/auth/users")" = 403
test "$(auth_status "${other_bearer[@]}" "$auth_origin/authorize/users/$admin_id/assignments")" = 403
test "$(auth_status -X PUT "${other_bearer[@]}" "$auth_origin/authorize/assignments/$admin_assignment/default")" = 403
test "$(auth_status -X PUT "${other_bearer[@]}" "${json[@]}" -d '{"display_name":"Synthetic Update","language":"fr"}' "$auth_origin/auth/me")" = 200
source back-rust/tests/auth_parity.sh

api=$(auth_http --fail "${other_bearer[@]}" "${json[@]}" -d '{"label":"Synthetic API token"}' "$auth_origin/auth/me/tokens")
api_token=$(auth_value token <<<"$api")
api_id=$(auth_id <<<"$api")
[[ "$api_token" == ut_* && -n "$api_id" ]]
api_bearer=(-H "Authorization: Bearer $api_token")
test "$(auth_status "${api_bearer[@]}" "$auth_origin/auth/me")" = 200
test "$(auth_status "${api_bearer[@]}" "$auth_origin/auth/me/tokens")" = 403
test "$(auth_status -X POST "${api_bearer[@]}" "$auth_origin/auth/keep-alive")" = 403
test "$(auth_status "${api_bearer[@]}" "${json[@]}" -d "{\"role_id\":$admin_role}" "$auth_origin/authorize/switch-role")" = 403
test "$(auth_status "${api_bearer[@]}" "$auth_origin/auth/mfa/status")" = 403
test "$(auth_status "${api_bearer[@]}" "$auth_origin/llm-budget/me")" = 403
(
    mcp_url="$auth_origin/agents/$assistant_id/mcp-tokens"
    test "$(auth_status "${api_bearer[@]}" "$mcp_url")" = 403
    test "$(auth_status "${other_bearer[@]}" "$mcp_url")" = 403
    created=$(auth_http --fail "${admin[@]}" "${json[@]}" -d '{"label":"Synthetic integration"}' "$mcp_url")
    value=$(auth_value token <<<"$created")
    identity=$(auth_id <<<"$created")
    [[ "$value" == mcp_* && ${#value} == 68 && -n "$identity" ]]
    listed=$(auth_http --fail "${admin[@]}" "$mcp_url")
    [[ "$listed" != *"$value"* && "$listed" == *"${value:0:8}...${value: -8}"* ]]
    test "$(auth_status -X DELETE -H "Authorization: Bearer $value" "$mcp_url/$identity")" = 401
    test "$(auth_status -X PUT "${api_bearer[@]}" "${json[@]}" -d '{"enabled":false}' "$mcp_url/$identity")" = 403
    disabled=$(auth_http --fail -X PUT "${admin[@]}" "${json[@]}" -d '{"enabled":false}' "$mcp_url/$identity")
    [[ "$disabled" != *"$value"* && "$disabled" == *'"enabled":false'* ]]
    test "$(auth_status -X DELETE "${admin[@]}" "$mcp_url/$identity")" = 204
    test "$(auth_status -X DELETE "${admin[@]}" "$mcp_url/$identity")" = 404
)
test "$(auth_status -X DELETE "${admin[@]}" "$auth_origin/auth/me/tokens/$api_id")" = 404
[[ "$(auth_http --fail "${other_bearer[@]}" "$auth_origin/auth/me/tokens")" != *"$api_token"* ]]
test "$(auth_status -X PUT "${other_bearer[@]}" "${json[@]}" -d '{"enabled":false}' "$auth_origin/auth/me/tokens/$api_id")" = 200
test "$(auth_status "${api_bearer[@]}" "$auth_origin/auth/me")" = 401
test "$(auth_status -X DELETE "${other_bearer[@]}" "$auth_origin/auth/me/tokens/$api_id")" = 204

source back-rust/tests/auth_security.sh
exercise_auth_security Rust "$auth_origin/auth" "$admin_access"

test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"password":"Synthetic!Changed68"}' "$auth_origin/auth/users/$other_id")" = 200
test "$(auth_status -X POST -b "galaris_refresh=$other_cookie" "$auth_origin/auth/refresh")" = 401
test "$(auth_status "${other_bearer[@]}" "$auth_origin/auth/me")" = 401
test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"is_active":false}' "$auth_origin/auth/users/$other_id")" = 200
test "$(auth_db -c "SELECT count(*) FROM share_effective_access WHERE user_id=$other_id")" = 0
test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"is_active":true}' "$auth_origin/auth/users/$other_id")" = 200
test "$(auth_db -c "SELECT share_id,can_write FROM share_effective_access WHERE user_id=$other_id")" = '00000000-0000-4000-8000-000000000101|t'
test "$(auth_status -X DELETE "${admin[@]}" "$auth_origin/auth/users/$other_id")" = 204

# Existing bcrypt hashes use Python-compatible $2b$ encoding. Stored lockout
# state, not the HTTP worker's in-memory throttle, protects this account.
legacy_client=(-H 'X-Forwarded-For: 192.0.2.10')
auth_db -c 'CREATE EXTENSION IF NOT EXISTS pgcrypto' >/dev/null
auth_db -c "INSERT INTO users (email,hashed_password,is_active) VALUES
  ('legacy@example.com',overlay(crypt('Synthetic!Legacy64',gen_salt('bf',4)) placing 'b' from 3 for 1),true)" >/dev/null
for _ in {1..5}; do
    test "$(auth_status "${legacy_client[@]}" "${json[@]}" -d '{"email":"legacy@example.com","password":"incorrect"}' "$auth_origin/auth/login-json")" = 401
done
legacy_json='{"email":"legacy@example.com","password":"Synthetic!Legacy64"}'
locked=$(auth_http -i "${legacy_client[@]}" "${json[@]}" -d "$legacy_json" "$auth_origin/auth/login-json")
[[ "$locked" == *'423 Locked'*'retry-after:'*'"code":"account_locked"'* ]]
auth_db -c "UPDATE users SET locked_until=clock_timestamp()-interval '1 second' WHERE email='legacy@example.com'" >/dev/null
test "$(auth_status "${legacy_client[@]}" "${json[@]}" -d "$legacy_json" "$auth_origin/auth/login-json")" = 200
test "$(auth_db -c "SELECT failed_login_attempts FROM users WHERE email='legacy@example.com'")" = 0

source back-rust/tests/auth_smtp.sh

test "$(auth_status -X POST -H 'Origin: https://unrelated.example.com' -b "galaris_refresh=$admin_cookie" "$auth_origin/auth/refresh")" = 403
rotated=$(auth_http --fail -i -X POST -b "galaris_refresh=$admin_cookie" "$auth_origin/auth/refresh")
rotated_cookie=$(auth_cookie <<<"$rotated")
[[ -n "$rotated_cookie" && "$rotated_cookie" != "$admin_cookie" ]]
# Retrying with the previous cookie must return the same live replacement.
retry=$(auth_http --fail -i -X POST -b "galaris_refresh=$admin_cookie" "$auth_origin/auth/refresh")
[[ "$(auth_cookie <<<"$retry")" == "$rotated_cookie" ]]
renewed=$(auth_http --fail -X POST "${admin[@]}" "$auth_origin/auth/keep-alive" | auth_value access_token)
[[ -n "$renewed" ]]
test "$(auth_status -H "Authorization: Bearer $renewed" "$auth_origin/auth/me")" = 200
test "$(auth_status -X POST -b "galaris_refresh=$rotated_cookie" "$auth_origin/auth/logout")" = 200
test "$(auth_status "${admin[@]}" "$auth_origin/auth/me")" = 401
test "$(auth_status -H "Authorization: Bearer $renewed" "$auth_origin/auth/me")" = 401
test "$(auth_db -c "SELECT value FROM params WHERE name='galaris.agent_id'")" = "$assistant_id"
echo 'Rust HTTP authentication, account controls, MFA and API tokens passed on PostgreSQL.'
