# Shared Rust/Python journey. Runtime wrappers provide auth_http and auth_db.
exercise_auth_security() (
    set -Eeuo pipefail
    local runtime=$1 origin=$2 owner=$3
    trap 'printf "%s credential journey failed at step line %s\n" "$runtime" "$LINENO" >&2' ERR
    local email='credential-journey@example.com'
    local previous='Synthetic!BrowserBase62' current
    current="Chardon!42$(printf 'é%.0s' {1..31})"
    test "$(printf '%s' "$current" | wc -c)" -eq 72
    local -a web_admin=(-H "Authorization: Bearer $owner")
    local -a password_client=(-H 'X-Forwarded-For: 192.0.2.41') mfa_client=(-H 'X-Forwarded-For: 192.0.2.42')

    status() { auth_http -o /dev/null -w '%{http_code}' "$@"; }
    credentials() { printf '{"email":"%s","password":"%s"}' "$email" "$1"; }
    login_status() { status "${password_client[@]}" "${json[@]}" -d "$(credentials "$1")" "$origin/login-json"; }
    session() { auth_http --fail -i "${password_client[@]}" "${json[@]}" -d "$(credentials "$1")" "$origin/login-json"; }
    refresh() { auth_http -X POST -H 'Host: app.example.com' -H 'Origin: https://app.example.com' -b "galaris_refresh=$1" "${@:2}" "$origin/refresh"; }
    me() { status -H "Authorization: Bearer $1" "$origin/me"; }
    rejects_password() {
        local scenario=$1 kind=$2 message=$3
        shift 3
        local result expected
        result=$(auth_http -w '\n%{http_code}' "$@")
        expected=$(printf '{"detail":[{"loc":["body","password"],"msg":"%s","type":"%s"}]}\n422' "$message" "$kind")
        if [[ "$result" != "$expected" ]]; then
            # Never log the body of a validator under test: it might echo a secret.
            printf '%s failed sanitized password validation contract (%s, HTTP %s)\n' \
                "$runtime" "$scenario" "${result##*$'\n'}" >&2
            return 1
        fi
    }
    mfa_code() { printf '{"code":"%s"}' "$1"; }
    mfa_disable() { printf '{"code":"%s","password":"%s"}' "$1" "$2"; }
    mfa_login() { auth_http "${mfa_client[@]}" "${json[@]}" -d "{\"email\":\"$email\",\"password\":\"$current\",\"otp_code\":\"$1\"}" "${@:2}" "$origin/login-json"; }
    recovery_codes() { grep -oE '[A-F0-9]{4}(-[A-F0-9]{4}){3}'; }
    has_ten_recovery_hashes() {
        test "$(auth_db -c "SELECT count(*)=10 AND bool_and(code ~ '^[0-9a-f]{64}$')
            FROM users CROSS JOIN LATERAL json_array_elements_text(recovery_code_hashes) AS codes(code) WHERE id=$1")" = t
    }
    totp() {
        # Independent client calculation. This does not read the server's
        # signing key or use its verifier or PostgreSQL extensions.
        local key counter mac offset
        key=$(printf '%s' "$1" | base32 --decode | od -An -v -tx1 | tr -d '[:space:]')
        counter=$(printf '%016x' "$(( $(date +%s) / 30 ))")
        mac=$(printf '%b' "$(sed 's/../\\x&/g' <<<"$counter")" |
            openssl dgst -sha1 -mac HMAC -macopt "hexkey:$key" -binary | od -An -v -tx1 | tr -d '[:space:]')
        [[ "$mac" =~ ^[0-9a-f]{40}$ ]]
        offset=$((16#${mac:39:1} * 2))
        printf '%06d\n' "$(( (16#${mac:offset:8} & 0x7fffffff) % 1000000 ))"
    }

    local short='s3cr!' too_many weak='password-123'
    local min='String should have at least 12 characters' max='String should have at most 72 characters'
    local byte_max='Value error, Password must not exceed 72 UTF-8 bytes'
    local predictable='Value error, Choose a less predictable password'
    too_many=$(printf 'x%.0s' {1..73})
    rejects_password register-short string_too_short "$min" \
        "${json[@]}" -d "$(credentials "$short")" "$origin/register"
    rejects_password register-characters string_too_long "$max" \
        "${json[@]}" -d "$(credentials "$too_many")" "$origin/register"
    rejects_password register-bytes value_error "$byte_max" \
        "${json[@]}" -d "$(credentials "${current}x")" "$origin/register"
    rejects_password register-weak value_error "$predictable" \
        "${json[@]}" -d "$(credentials "$weak")" "$origin/register"
    rejects_password admin-create string_too_short "$min" \
        "${web_admin[@]}" "${json[@]}" -d "$(credentials "$short")" "$origin/users"
    rejects_password invitation value_error "$predictable" \
        "${json[@]}" -d "{\"token\":\"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\",\"password\":\"$weak\",\"password_confirmation\":\"$weak\"}" "$origin/invitations/accept"
    test "$(auth_db -c "SELECT count(*) FROM users WHERE email='credential-journey@example.com'")" = 0

    local created id first second first_access second_access first_cookie second_cookie changed
    created=$(auth_http --fail "${web_admin[@]}" "${json[@]}" -d "$(credentials "$previous")" "$origin/users")
    id=$(auth_id <<<"$created")
    [[ "$id" =~ ^[0-9]+$ ]]
    first=$(session "$previous")
    second=$(session "$previous")
    first_access=$(auth_value access_token <<<"$first")
    second_access=$(auth_value access_token <<<"$second")
    first_cookie=$(auth_cookie <<<"$first")
    second_cookie=$(auth_cookie <<<"$second")
    [[ -n "$first_access" && -n "$second_access" && -n "$first_cookie" && -n "$second_cookie" && "$first_cookie" != "$second_cookie" ]]
    test "$(auth_db -c "SELECT count(DISTINCT family_id) FROM user_refresh_sessions WHERE user_id=$id AND revoked_at IS NULL")" = 2
    rejects_password admin-update value_error "$byte_max" \
        -X PUT "${web_admin[@]}" "${json[@]}" -d "{\"password\":\"${current}x\"}" "$origin/users/$id"
    rejects_password self-update value_error "$byte_max" \
        -X PUT -H "Authorization: Bearer $first_access" "${json[@]}" -d "{\"password\":\"${current}x\"}" "$origin/me"
    test "$(auth_db -c "SELECT count(DISTINCT family_id) FROM user_refresh_sessions WHERE user_id=$id AND revoked_at IS NULL")" = 2
    changed=$(auth_http --fail -X PUT -H "Authorization: Bearer $first_access" "${json[@]}" \
        -d "{\"password\":\"$current\"}" "$origin/me")
    [[ "$(auth_id <<<"$changed")" == "$id" && "$changed" != *"$previous"* && "$changed" != *"$current"* ]]
    # Check before trying a refresh, which could otherwise hide a delayed revocation.
    test "$(auth_db -c "SELECT count(*) FROM user_refresh_sessions WHERE user_id=$id AND revoked_at IS NULL")" = 0
    test "$(me "$first_access")" = 401
    test "$(me "$second_access")" = 401
    test "$(refresh "$first_cookie" -o /dev/null -w '%{http_code}')" = 401
    test "$(refresh "$second_cookie" -o /dev/null -w '%{http_code}')" = 401
    test "$(login_status "$previous")" = 401

    local after cookie rotation rotated_cookie access sibling sibling_access api_token created_api
    after=$(session "$current")
    cookie=$(auth_cookie <<<"$after")
    [[ -n "$cookie" && "$cookie" != "$first_cookie" && "$cookie" != "$second_cookie" ]]
    rotation=$(refresh "$cookie" --fail -i)
    rotated_cookie=$(auth_cookie <<<"$rotation")
    access=$(auth_value access_token <<<"$rotation")
    [[ -n "$access" && -n "$rotated_cookie" && "$rotated_cookie" != "$cookie" ]]
    test "$(me "$access")" = 200
    sibling=$(session "$current")
    sibling_access=$(auth_value access_token <<<"$sibling")
    [[ -n "$sibling_access" && "$sibling_access" != "$access" ]]
    local -a browser=(-H "Authorization: Bearer $access")
    echo "$runtime returned the sanitized password field errors on all five routes and accepted the 72-byte boundary."
    echo "$runtime self password change revoked both prior families and refreshed a new browser session."

    created_api=$(auth_http --fail "${browser[@]}" "${json[@]}" -d '{"label":"Synthetic credential journey"}' "$origin/me/tokens")
    api_token=$(auth_value token <<<"$created_api")
    [[ "$api_token" == ut_* ]]
    local -a api=(-H "Authorization: Bearer $api_token")
    test "$(me "$api_token")" = 200
    test "$(status -X PUT "${api[@]}" "${json[@]}" -d '{"password":"Synthetic!DeniedChange28"}' "$origin/me")" = 403
    test "$(status "${api[@]}" "$origin/mfa/status")" = 403
    test "$(status -X POST "${api[@]}" "$origin/mfa/setup")" = 403
    test "$(status "${api[@]}" "${json[@]}" -d '{"code":"123456"}' "$origin/mfa/confirm")" = 403
    test "$(status "${api[@]}" "${json[@]}" -d '{"code":"123456"}' "$origin/mfa/recovery-codes")" = 403
    test "$(status "${api[@]}" "${json[@]}" -d "$(mfa_disable '123456' "$current")" "$origin/mfa/disable")" = 403
    local before
    before=$(auth_http --fail "${browser[@]}" "$origin/mfa/status")
    [[ "$before" == *'"enabled":false'* && "$before" == *'"setup_pending":false'* && "$before" == *'"recovery_codes_remaining":0'* ]]

    local setup secret encrypted code confirmed status_after missing used used_access used_cookie replay
    local digest_first digest_next regenerated obsolete current_status
    local -a batch=() next_batch=()
    setup=$(auth_http --fail -X POST "${browser[@]}" "$origin/mfa/setup")
    secret=$(auth_value secret <<<"$setup")
    [[ "$secret" =~ ^[A-Z2-7]{32}$ ]]
    encrypted=$(auth_db -c "SELECT totp_secret_encrypted FROM users WHERE id=$id")
    [[ -n "$encrypted" && "$encrypted" != *"$secret"* ]]
    status_after=$(auth_http --fail "${browser[@]}" "$origin/mfa/status")
    [[ "$status_after" == *'"enabled":false'* && "$status_after" == *'"setup_pending":true'* ]]
    code=$(totp "$secret")
    confirmed=$(auth_http --fail "${browser[@]}" "${json[@]}" -d "$(mfa_code "$code")" "$origin/mfa/confirm")
    mapfile -t batch < <(recovery_codes <<<"$confirmed")
    test "${#batch[@]}" = 10
    test "$(printf '%s\n' "${batch[@]}" | sort -u | wc -l)" = 10
    test "$(status -X POST "${browser[@]}" "$origin/mfa/setup")" = 409
    test "$(me "$sibling_access")" = 401
    test "$(me "$access")" = 200
    has_ten_recovery_hashes "$id"
    missing=$(auth_http "${mfa_client[@]}" "${json[@]}" -d "$(credentials "$current")" -w '\n%{http_code}' "$origin/login-json")
    [[ "${missing##*$'\n'}" == 401 && "$missing" == *'"code":"mfa_required"'* ]]
    used=$(mfa_login "${batch[0]}" --fail -i)
    used_access=$(auth_value access_token <<<"$used")
    used_cookie=$(auth_cookie <<<"$used")
    [[ -n "$used_access" && -n "$used_cookie" ]]
    replay=$(mfa_login "${batch[0]}" -w '\n%{http_code}')
    [[ "${replay##*$'\n'}" == 401 && "$replay" == *'"code":"invalid_mfa_code"'* ]]
    status_after=$(auth_http --fail "${browser[@]}" "$origin/mfa/status")
    [[ "$status_after" == *'"recovery_codes_remaining":9'* ]]

    digest_first=$(auth_db -c "SELECT md5(recovery_code_hashes::text) FROM users WHERE id=$id")
    regenerated=$(auth_http --fail "${browser[@]}" "${json[@]}" -d "$(mfa_code "${batch[1]}")" "$origin/mfa/recovery-codes")
    mapfile -t next_batch < <(recovery_codes <<<"$regenerated")
    test "${#next_batch[@]}" = 10
    test "$(printf '%s\n' "${batch[@]}" "${next_batch[@]}" | sort -u | wc -l)" = 20
    has_ten_recovery_hashes "$id"
    digest_next=$(auth_db -c "SELECT md5(recovery_code_hashes::text) FROM users WHERE id=$id")
    [[ "$digest_first" =~ ^[0-9a-f]{32}$ && "$digest_next" =~ ^[0-9a-f]{32}$ && "$digest_first" != "$digest_next" ]]
    test "$(me "$used_access")" = 401
    test "$(refresh "$used_cookie" -o /dev/null -w '%{http_code}')" = 401
    test "$(me "$access")" = 200
    obsolete=$(mfa_login "${batch[2]}" -w '\n%{http_code}')
    [[ "${obsolete##*$'\n'}" == 401 && "$obsolete" == *'"code":"invalid_mfa_code"'* ]]
    test "$(mfa_login "${next_batch[0]}" -o /dev/null -w '%{http_code}')" = 200
    test "$(status "${browser[@]}" "${json[@]}" -d "$(mfa_disable "${next_batch[1]}" 'wrong')" "$origin/mfa/disable")" = 400
    test "$(status "${browser[@]}" "${json[@]}" -d "$(mfa_disable "${next_batch[1]}" "$current")" "$origin/mfa/disable")" = 204
    current_status=$(auth_http --fail "${browser[@]}" "$origin/mfa/status")
    [[ "$current_status" == *'"enabled":false'* && "$current_status" == *'"setup_pending":false'* && "$current_status" == *'"recovery_codes_remaining":0'* ]]
    test "$(me "$api_token")" = 200
    echo "$runtime refused every MFA API-token operation and retired unused recovery codes on rotation."
)
