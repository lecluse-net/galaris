# Use credentials persisted in the former server format on a disposable database.
# The historical client and the Rust server never share application code.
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

cutover_auth="$cutover_origin/api/auth"
cutover_user='{"email":"cutover@example.com","password":"Synthetic!Cutover78"}'
credentials=$("${compose[@]}" run --rm --no-deps -T auth-client auth_fixture.py)
IFS='|' read -r cutover_id cutover_access cutover_cookie cutover_api cutover_token_id \
    cutover_recovery cutover_avatar cutover_png <<<"$credentials"
unset credentials
[[ "$cutover_id" =~ ^[0-9]+$ && "$cutover_token_id" =~ ^[0-9]+$ && "$cutover_api" == ut_* && -n "$cutover_png" ]]
cutover_bearer=(-H "Authorization: Bearer $cutover_access")
cutover_api_bearer=(-H "Authorization: Bearer $cutover_api")
cutover_key=$(cutover_db -c "SELECT md5(value) FROM params WHERE name='AUTH_SECRET_KEY'")
[[ "$cutover_key" =~ ^[0-9a-f]{32}$ ]]

cutover_runtime=rust-cutover
echo "Converging persisted credentials with Rust DbAdmin before resuming the same client."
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
printf '%s\n' "$cutover_access" | "${compose[@]}" run --rm --no-deps -T auth-client auth_legacy_access.py
# Test the original credentials on the new transport as well as over REST.
# The client starts with HTTP polling, then upgrades like the browser client.
printf '%s\n' "$cutover_access" "$cutover_api" | "${compose[@]}" run --rm --no-deps -T \
    auth-client -c '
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
    for attribute in HttpOnly Path=/api/auth SameSite=lax Secure; do
        [[ "$response" == *"$attribute"* ]] || return 1
    done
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
echo 'Rust cutover from the historical credential format preserved the signing key, browser and API credentials, MFA and profile data. Rust rotated and revoked the migrated credentials.'
