# Run after configuring the isolated SMTP relay in auth_smtp.sh.
(
    set -Eeuo pipefail
    users="$auth_origin/auth/users"
    accept_url="$auth_origin/auth/invitations/accept"
    smtp_test_url="$auth_origin/auth/platform-smtp/test"
    browser=(-H 'Accept-Language: en')
    # Keep this synthetic journey's login count independent of earlier scenarios.
    login_client=(-H 'X-Forwarded-For: 192.0.2.31')
    request_invite='{"email":"invited@example.com","invite":true}'
    smtp_test='{"recipient":"invitation-test@example.com"}'
    passwd_a='Cedar branches by the coast'
    passwd_b='Copper roofs above the valley'

    last_invitation() { smtp_logs | sed -n 's/^INVITATION //p' | tail -1; }
    invitation_token() { [[ "$1" =~ ^[A-Za-z0-9_-]{43}$ ]]; }
    invite_form() { printf '{"token":"%s","password":"%s","password_confirmation":"%s"}' "$1" "$2" "${3-$2}"; }
    redeem() { auth_status "${json[@]}" -d "$(invite_form "$@")" "$accept_url"; }
    login_form() { printf '{"email":"%s","password":"%s"}' "$1" "$2"; }
    invite_login() { auth_status "${login_client[@]}" "${json[@]}" -d "$(login_form "$@")" "$auth_origin/auth/login-json"; }

    test "$(auth_status "${json[@]}" -d "$smtp_test" "$smtp_test_url")" = 401
    smtp_setting HOST ''
    test "$(auth_status "${admin[@]}" "${json[@]}" -d "$smtp_test" "$smtp_test_url")" = 409
    test "$(auth_status "${admin[@]}" "${json[@]}" -d "$request_invite" "$users")" = 503
    test "$(auth_db -c "SELECT count(*) FROM users WHERE email='invited@example.com'")" = 0
    smtp_setting HOST smtp

    # A refused transport leaves a recoverable account in the pending state.
    smtp_setting PORT 1
    test "$(auth_status "${admin[@]}" "${json[@]}" -d "$smtp_test" "$smtp_test_url")" = 502
    test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"language":"fr"}' "$auth_origin/auth/me")" = 200
    created=$(auth_http --fail "${admin[@]}" "${browser[@]}" "${json[@]}" -d "$request_invite" "$users")
    invited_id=$(auth_id <<<"$created")
    [[ "$invited_id" =~ ^[0-9]+$ ]]
    [[ "$created" == *'"is_active":false'*'"invitation_pending":true'*'"invitation_sent":false'* ]]
    pending="$users/$invited_id"
    resend="$pending/invitation"
    test "$(auth_status -X POST "${admin[@]}" "$resend")" = 502
    test "$(invite_login invited@example.com "$passwd_a")" = 401
    test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"is_active":true}' "$pending")" = 409
    test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"password":"Synthetic!NeverSet96"}' "$pending")" = 409
    test "$(auth_db -c "SELECT is_active,invitation_pending FROM users WHERE id=$invited_id")" = 'f|t'

    smtp_setting PORT 2525
    test "$(auth_status "${admin[@]}" "${json[@]}" -d '{"recipient":"first@example.com, second@example.com"}' "$smtp_test_url")" = 422
    test "$(smtp_submit invitation-test@example.com)" = 204
    [[ "$(smtp_logs)" == *'RECEIVED invitation-test@example.com none plain'* &&
        "$(smtp_logs)" != *'INVITATION_LANGUAGE invitation-test@example.com'* ]]
    test "$(auth_status -X POST "${admin[@]}" "${browser[@]}" "$resend")" = 204
    [[ "$(smtp_logs)" == *'INVITATION_LANGUAGE invited@example.com fr'* ]]
    expired=$(last_invitation)
    invitation_token "$expired"
    expected_digest=$(printf '%s' "$expired" | sha256sum | cut -d' ' -f1)
    test "$(auth_db -c "SELECT invitation_digest,invitation_expires_at>now() FROM users WHERE id=$invited_id")" = "$expected_digest|t"
    auth_db -c "UPDATE users SET invitation_expires_at=clock_timestamp()-interval '1 second' WHERE id=$invited_id" >/dev/null
    test "$(redeem "$expired" "$passwd_a")" = 400

    test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"language":"zh"}' "$pending")" = 200
    test "$(auth_status -X POST "${admin[@]}" "${browser[@]}" "$resend")" = 204
    [[ "$(smtp_logs)" == *'INVITATION_LANGUAGE invited@example.com zh'* ]]
    replaced=$(last_invitation)
    test "$(auth_status -X POST "${admin[@]}" "$resend")" = 204
    old_address=$(last_invitation)
    invitation_token "$replaced"
    invitation_token "$old_address"
    [[ "$expired" != "$replaced" && "$replaced" != "$old_address" ]]
    test "$(redeem "$replaced" "$passwd_a")" = 400

    test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"email":"updated-invite@example.com"}' "$pending")" = 200
    test "$(auth_db -c "SELECT invitation_pending,invitation_digest IS NULL,invitation_expires_at IS NULL FROM users WHERE id=$invited_id")" = 't|t|t'
    test "$(redeem "$old_address" "$passwd_a")" = 400
    test "$(auth_status -X POST "${admin[@]}" "$resend")" = 204
    [[ "$(smtp_logs)" == *'INVITATION_LANGUAGE updated-invite@example.com zh'* ]]
    valid=$(last_invitation)
    invitation_token "$valid"
    [[ "$valid" != "$old_address" ]]
    weak='password-123'
    rejected=$(auth_http "${json[@]}" -d "$(invite_form "$valid" "$weak")" -w '\n%{http_code}' "$accept_url")
    [[ "${rejected##*$'\n'}" == 422 && "$rejected" != *"$weak"* && "$rejected" != *"$valid"* ]]
    test "$(redeem "$valid" "$passwd_a" 'mismatch')" = 422

    # Hold the real pending row until both requests reach its write path. This
    # cannot pass by accidentally running the two HTTP requests one after another.
    coproc INVITE_GATE { auth_db; }
    gate_write=${INVITE_GATE[1]}
    gate_read=${INVITE_GATE[0]}
    gate_process=$INVITE_GATE_PID
    printf 'BEGIN;\nSELECT id FROM users WHERE id=%s FOR UPDATE;\nSELECT '\''held:'\'' || pg_backend_pid();\n' \
        "$invited_id" >&"$gate_write"
    held=''
    while IFS= read -r -t 4 -u "$gate_read" line; do
        if [[ "$line" =~ ^held:([0-9]+)$ ]]; then held=${BASH_REMATCH[1]}; break; fi
    done
    [[ "$held" =~ ^[0-9]+$ ]]
    exec {responses}< <(
        printf 'a:%s\n' "$(redeem "$valid" "$passwd_a")" &
        request_a=$!
        printf 'b:%s\n' "$(redeem "$valid" "$passwd_b")" &
        request_b=$!
        wait "$request_a" "$request_b"
    )
    waiting=0
    for _ in {1..20}; do
        waiting=$(auth_db -c "WITH RECURSIVE blocked(pid) AS (
            VALUES ($held)
            UNION
            SELECT s.pid FROM pg_stat_activity s JOIN blocked b ON b.pid=ANY(pg_blocking_pids(s.pid))
            WHERE s.datname=current_database()
        ) SELECT count(*)-1 FROM blocked")
        if [[ "$waiting" == 2 ]]; then break; fi
        sleep .1
    done
    printf 'ROLLBACK;\n\\q\n' >&"$gate_write"
    wait "$gate_process"
    [[ "$waiting" == 2 ]]
    # Keep statuses associated with their passwords so a 204 alone cannot mask
    # a credential overwritten by the losing request.
    mapfile -t outcomes <&"$responses"
    exec {responses}<&-
    case "${outcomes[*]}" in
        'a:204 b:400'|'b:400 a:204') winner=$passwd_a; loser=$passwd_b ;;
        'a:400 b:204'|'b:204 a:400') winner=$passwd_b; loser=$passwd_a ;;
        *) printf 'Concurrent acceptance returned unexpected statuses: %s\n' "${outcomes[*]}" >&2; exit 1 ;;
    esac
    test "$(auth_db -c "SELECT is_active,invitation_pending,invitation_digest IS NULL,invitation_expires_at IS NULL FROM users WHERE id=$invited_id")" = 't|f|t|t'
    test "$(redeem "$valid" "$winner")" = 400
    test "$(auth_status -X POST "${admin[@]}" "$resend")" = 409
    test "$(invite_login invited@example.com "$winner")" = 401
    test "$(invite_login updated-invite@example.com "$loser")" = 401
    login=$(auth_http --fail "${login_client[@]}" "${json[@]}" -d "$(login_form updated-invite@example.com "$winner")" "$auth_origin/auth/login-json")
    member_access=$(auth_value access_token <<<"$login")
    test -n "$member_access"
    member_bearer=(-H "Authorization: Bearer $member_access")
    test "$(auth_status -X POST "${member_bearer[@]}" "$resend")" = 403
    test "$(auth_status "${member_bearer[@]}" "${json[@]}" -d '{"email":"unauthorized-invite@example.com","invite":true}' "$users")" = 403
    test "$(auth_status "${member_bearer[@]}" "${json[@]}" -d '{"recipient":"unauthorized-smtp@example.com"}' "$smtp_test_url")" = 403
    [[ "$(smtp_logs)" != *'RECEIVED unauthorized-smtp@example.com'* ]]

    # Without a recipient or inviter preference, the stored instance language wins.
    auth_db -v admin="$admin_id" >/dev/null <<'SQL'
UPDATE public.users SET language=NULL WHERE id=:admin;
SQL
    # Publish the change through the same API that refreshes cached settings.
    test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"value":"zh"}' "$auth_origin/params/DEFAULT_LANGUAGE")" = 200
    test "$(auth_status "${admin[@]}" "${browser[@]}" "${json[@]}" -d '{"email":"instance-locale@example.com","invite":true}' "$users")" = 201
    [[ "$(smtp_logs)" == *'INVITATION_LANGUAGE instance-locale@example.com zh'* ]]
    test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"language":"en"}' "$auth_origin/auth/me")" = 200
    echo 'Invitation retry, expiry, email change, one-time concurrent acceptance and persisted login passed.'
)
