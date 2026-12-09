# Keep the PostgreSQL data untouched between the last Python request and the
# normal Rust DbAdmin convergence. No session or token rows are synthesized.
cutover_origin=http://127.0.0.1:8000
cutover_http() {
    "${compose[@]}" exec -T "$cutover_runtime" curl --silent --show-error --max-time 10 "$@"
}
cutover_status() { cutover_http -o /dev/null -w '%{http_code}' "$@"; }
cutover_rejects_other_grants() {
    local response
    response=$(cutover_status --data-urlencode 'grant_type=client_credentials' \
        --data-urlencode 'username=cutover@example.com' \
        --data-urlencode 'password=Synthetic!Cutover78' "$cutover_auth/login")
    if [[ "$response" != 422 ]]; then
        printf '%s returned HTTP %s for an unsupported OAuth2 grant, expected 422.\n' "$cutover_runtime" "$response" >&2
        return 1
    fi
}
cutover_db() {
    "${compose[@]}" exec -T postgres psql -XAt -v ON_ERROR_STOP=1 -U rust_test -d rust_cutover "$@"
}

cutover_runtime=python-reference
"${compose[@]}" up --no-build --detach --wait --wait-timeout 150 "$cutover_runtime"
echo 'Creating a browser session, personal API token, MFA and avatar through the Python backend.'
cutover_auth="$cutover_origin/api/auth"
cutover_user='{"email":"cutover@example.com","password":"Synthetic!Cutover78","display_name":"Synthetic cutover","language":"fr"}'
test "$(cutover_status "${json[@]}" -d "$cutover_user" "$cutover_auth/register")" = 201
cutover_rejects_other_grants
cutover_login=$(cutover_http --fail -i "${json[@]}" -d "$cutover_user" "$cutover_auth/login-json")
cutover_access=$(auth_value access_token <<<"$cutover_login")
cutover_cookie=$(auth_cookie <<<"$cutover_login")
[[ -n "$cutover_access" && -n "$cutover_cookie" ]]
for attribute in HttpOnly Path=/api/auth SameSite=lax Secure; do
    [[ "$cutover_login" == *"$attribute"* ]]
done
cutover_bearer=(-H "Authorization: Bearer $cutover_access")
cutover_profile=$(cutover_http --fail "${cutover_bearer[@]}" "$cutover_auth/me")
[[ "$cutover_profile" == *'"email":"cutover@example.com"'*'"language":"fr"'* ]]
cutover_id=$(auth_id <<<"$cutover_profile")
[[ "$cutover_id" =~ ^[0-9]+$ ]]

# Run the same credential invariants on the Python oracle using a separate
# synthetic user, without altering the credential bundle carried into Rust.
(
    auth_http() { cutover_http "$@"; }
    auth_db() { cutover_db "$@"; }
    source back-rust/tests/auth_security.sh
    exercise_auth_security Python "$cutover_auth" "$cutover_access"
)

# The old access format has a signed user ID but no auth version or family.
# Verify its account boundary against both readers using their own signing keys.
(
    rust_legacy_admin=$(auth_http --fail -H 'X-Forwarded-For: 192.0.2.43' \
        "${json[@]}" -d "$admin_json" "$auth_origin/auth/login-json" | auth_value access_token)
    test -n "$rust_legacy_admin"
    "${compose[@]}" exec -T -e AUTH_LEGACY_BASE=http://backend:8000 -e AUTH_LEGACY_RUNTIME=Rust \
        -e POSTGRES_DB=rust_test -e "AUTH_LEGACY_ADMIN_ACCESS=$rust_legacy_admin" \
        python-reference python - < back-rust/tests/auth_legacy_access.py
    "${compose[@]}" exec -T -e "AUTH_LEGACY_ADMIN_ACCESS=$cutover_access" \
        python-reference python - < back-rust/tests/auth_legacy_access.py
)

cutover_token=$(cutover_http --fail "${cutover_bearer[@]}" "${json[@]}" -d '{"label":"Synthetic Python client"}' "$cutover_auth/me/tokens")
cutover_api=$(auth_value token <<<"$cutover_token")
cutover_token_id=$(auth_id <<<"$cutover_token")
[[ "$cutover_api" == ut_* && "$cutover_token_id" =~ ^[0-9]+$ ]]
cutover_api_bearer=(-H "Authorization: Bearer $cutover_api")
test "$(cutover_status "${cutover_api_bearer[@]}" "$cutover_auth/me")" = 200
test "$(cutover_status "${cutover_api_bearer[@]}" "$cutover_auth/me/tokens")" = 403

cutover_setup=$(cutover_http --fail -X POST "${cutover_bearer[@]}" "$cutover_auth/mfa/setup")
cutover_secret=$(auth_value secret <<<"$cutover_setup")
[[ -n "$cutover_secret" ]]
# Compute a client code with only the Python standard library, independently
# of either server's implementation.
cutover_code=$("${compose[@]}" exec -T "$cutover_runtime" python -c '
import base64, hmac, sys, time
secret = sys.stdin.read().strip()
key = base64.b32decode(secret + "=" * (-len(secret) % 8))
digest = hmac.digest(key, (int(time.time()) // 30).to_bytes(8, "big"), "sha1")
offset = digest[-1] & 15
print(f"{(int.from_bytes(digest[offset:offset+4], "big") & 0x7fffffff) % 1000000:06}")
' <<<"$cutover_secret")
cutover_codes=$(cutover_http --fail "${cutover_bearer[@]}" "${json[@]}" -d "{\"code\":\"$cutover_code\"}" "$cutover_auth/mfa/confirm")
cutover_recovery=$(sed -n 's/.*"recovery_codes":\["\([^"]*\)".*/\1/p' <<<"$cutover_codes")
[[ -n "$cutover_recovery" ]]
cutover_png='iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Y9Z05sAAAAASUVORK5CYII='
cutover_avatar=$(printf '%s' "$cutover_png" | base64 -d | cutover_http --fail "${cutover_bearer[@]}" -F 'file=@-;filename=synthetic.png;type=image/png' "$cutover_auth/me/avatar" | auth_value avatar_url)
[[ "$cutover_avatar" == /api/auth/avatars/* ]]
test "$(cutover_http --fail "$cutover_origin$cutover_avatar" | base64 -w 0)" = "$cutover_png"
test "$(cutover_status -X PUT "${cutover_bearer[@]}" "$cutover_auth/me/help-dismissals/cutover-help")" = 204
cutover_key=$(cutover_db -c "SELECT md5(value) FROM params WHERE name='AUTH_SECRET_KEY'")
[[ "$cutover_key" =~ ^[0-9a-f]{32}$ ]]

"${compose[@]}" stop "$cutover_runtime"
cutover_runtime=rust-cutover
echo 'Converging the Python database with Rust DbAdmin before resuming the same client.'
"${compose[@]}" run --rm --no-deps "$cutover_runtime" dbadmin synchronize --mode test >/dev/null
"${compose[@]}" up --no-build --detach --wait --wait-timeout 60 "$cutover_runtime"
test "$(cutover_db -c "SELECT md5(value) FROM params WHERE name='AUTH_SECRET_KEY'")" = "$cutover_key"
cutover_rust_profile=$(cutover_http --fail "${cutover_bearer[@]}" "$cutover_auth/me")
test "$(auth_id <<<"$cutover_rust_profile")" = "$cutover_id"
[[ "$cutover_rust_profile" == *'"email":"cutover@example.com"'*'"language":"fr"'* ]]
test "$(auth_value avatar_url <<<"$cutover_rust_profile")" = "$cutover_avatar"
test "$(cutover_http --fail "$cutover_origin$cutover_avatar" | base64 -w 0)" = "$cutover_png"
test "$(cutover_http --fail "${cutover_bearer[@]}" "$cutover_auth/me/help-dismissals")" = '["cutover-help"]'
test "$(cutover_status "${cutover_bearer[@]}" "$cutover_auth/users")" = 200
test "$(cutover_status "${cutover_api_bearer[@]}" "$cutover_auth/me")" = 200
test "$(cutover_status "${cutover_api_bearer[@]}" "$cutover_auth/me/tokens")" = 403
cutover_token_list=$(cutover_http --fail "${cutover_bearer[@]}" "$cutover_auth/me/tokens")
[[ "$cutover_token_list" == *'"label":"Synthetic Python client"'* && "$cutover_token_list" != *"$cutover_api"* ]]
cutover_rejects_other_grants
# Test the original credentials on the new transport as well as over REST.
# The client starts with HTTP polling, then upgrades like the browser client.
printf '%s\n' "$cutover_access" "$cutover_api" | "${compose[@]}" run --rm --no-deps -T \
    --entrypoint python python-reference -c '
import asyncio
import sys
import socketio

async def check():
    for token in sys.stdin.read().splitlines():
        client = socketio.AsyncClient(reconnection=False)
        try:
            await client.connect("http://rust-cutover:8000", auth={"token": token, "events": []}, wait_timeout=4)
            assert client.connected and client.transport() == "websocket"
        finally:
            await client.shutdown()

asyncio.run(check())
'

cutover_refresh() {
    local response
    response=$(cutover_http --fail -i -X POST -H 'Host: app.example.com' \
        -H 'Origin: https://app.example.com' -b "galaris_refresh=$cutover_cookie" "$cutover_auth/refresh") || return
    printf '%s|%s\n' "$(auth_cookie <<<"$response")" "$(auth_value access_token <<<"$response")"
}
# Two tabs can renew the same migrated cookie concurrently. Both must get
# the same replacement without revoking the migrated family.
mapfile -t cutover_rotations < <(cutover_refresh & cutover_refresh & wait)
test "${#cutover_rotations[@]}" = 2
IFS='|' read -r cutover_replacement cutover_renewed <<<"${cutover_rotations[0]}"
IFS='|' read -r cutover_other_replacement cutover_other_renewed <<<"${cutover_rotations[1]}"
[[ -n "$cutover_replacement" && "$cutover_replacement" != "$cutover_cookie" &&
    "$cutover_replacement" == "$cutover_other_replacement" && -n "$cutover_renewed" && -n "$cutover_other_renewed" ]]
cutover_renewed_bearer=(-H "Authorization: Bearer $cutover_renewed")
test "$(cutover_status "${cutover_renewed_bearer[@]}" "$cutover_auth/users")" = 200
cutover_mfa=$(cutover_http --fail "${cutover_renewed_bearer[@]}" "$cutover_auth/mfa/status")
[[ "$cutover_mfa" == *'"enabled":true'* ]]
test "$(cutover_status "${json[@]}" -d "$cutover_user" "$cutover_auth/login-json")" = 401
cutover_mfa_login="${cutover_user%\}},\"otp_code\":\"$cutover_recovery\"}"
cutover_mfa_access=$(cutover_http --fail "${json[@]}" -d "$cutover_mfa_login" "$cutover_auth/login-json" | auth_value access_token)
[[ -n "$cutover_mfa_access" ]]
test "$(cutover_status "${json[@]}" -d "$cutover_mfa_login" "$cutover_auth/login-json")" = 401
test "$(cutover_status -X POST -b "galaris_refresh=$cutover_replacement" "$cutover_auth/logout")" = 200
test "$(cutover_status "${cutover_bearer[@]}" "$cutover_auth/me")" = 401
test "$(cutover_status "${cutover_renewed_bearer[@]}" "$cutover_auth/me")" = 401
test "$(cutover_status -X POST -b "galaris_refresh=$cutover_replacement" "$cutover_auth/refresh")" = 401
test "$(cutover_status "${cutover_api_bearer[@]}" "$cutover_auth/me")" = 200
test "$(cutover_status -X DELETE -H "Authorization: Bearer $cutover_mfa_access" "$cutover_auth/me/tokens/$cutover_token_id")" = 204
test "$(cutover_status "${cutover_api_bearer[@]}" "$cutover_auth/me")" = 401
echo 'Python-to-Rust cutover preserved the signing key, browser and API credentials, MFA and profile data. Rust rotated and revoked the migrated credentials.'
