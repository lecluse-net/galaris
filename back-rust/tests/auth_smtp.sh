# Runs inside auth.sh on the isolated relay and Kerberos realm.
smtp_setting() {
    test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d "{\"value\":\"$2\"}" "$auth_origin/params/PLATFORM_SMTP_$1")" = 200
}
smtp_submit() {
    auth_status "${admin[@]}" "${json[@]}" -d "{\"recipient\":\"$1\"}" "$auth_origin/auth/platform-smtp/test"
}
smtp_logs() { "${compose[@]}" logs --no-log-prefix smtp; }
smtp_expect() {
    local status
    status=$(smtp_submit "$1")
    if [[ "$status" != 204 ]]; then
        printf 'SMTP fixture expected %s over %s, got HTTP %s\n' "$2" "$3" "$status" >&2
        return 1
    fi
    [[ "$(smtp_logs)" == *"RECEIVED $1 $2 $3"* ]]
}

smtp_setting HOST smtp
smtp_setting PORT 2525
smtp_setting SECURITY none
smtp_setting AUTHENTICATION none
smtp_setting FROM sender@example.com
smtp_expect check@example.com none plain

smtp_setting AUTHENTICATION password
smtp_setting USERNAME synthetic-relay
smtp_setting PASSWORD synthetic:relay@password
smtp_expect check-auth@example.com PLAIN plain

# Imported plaintext and current authenticated envelopes are both
# supported for this managed secret. A damaged envelope is not plaintext.
auth_db <<'SQL' >/dev/null
UPDATE public.params SET value=overlay(value PLACING
    CASE substring(value FROM 40 FOR 1) WHEN 'A' THEN 'B' ELSE 'A' END FROM 40 FOR 1)
WHERE name='PLATFORM_SMTP_PASSWORD';
SQL
test "$(smtp_submit damaged-envelope@example.com)" = 500
[[ "$(smtp_logs)" != *'RECEIVED damaged-envelope@example.com'* ]]
auth_db -c "UPDATE public.params SET value='synthetic:relay@password' WHERE name='PLATFORM_SMTP_PASSWORD'" >/dev/null
smtp_expect legacy-password@example.com PLAIN plain
smtp_setting PASSWORD synthetic:relay@password

# No AUTH advertised even though the relay would accept mail. An explicit
# password policy must not send a message on that connection.
smtp_setting PORT 2526
test "$(smtp_submit forbidden-downgrade@example.com)" = 502
[[ "$(smtp_logs)" != *'RECEIVED forbidden-downgrade@example.com'* ]]
smtp_setting SECURITY starttls
test "$(smtp_submit forbidden-plaintext@example.com)" = 502
[[ "$(smtp_logs)" != *'RECEIVED forbidden-plaintext@example.com'* ]]

smtp_setting PORT 2527
smtp_setting AUTHENTICATION cram-md5
smtp_expect cram@example.com CRAM-MD5 tls
smtp_setting AUTHENTICATION auto
smtp_expect auto@example.com CRAM-MD5 tls
smtp_setting PORT 2525
smtp_setting SECURITY none
smtp_expect auto-fallback@example.com PLAIN plain

smtp_setting PORT 2528
smtp_setting SECURITY tls
smtp_setting AUTHENTICATION password
smtp_expect login@example.com LOGIN tls
smtp_setting HOST smtp-other
test "$(smtp_submit wrong-host@example.com)" = 502
[[ "$(smtp_logs)" != *'RECEIVED wrong-host@example.com'* ]]
smtp_setting HOST smtp

smtp_setting PORT 2529
smtp_setting SECURITY none
smtp_setting AUTHENTICATION ntlm
smtp_setting USERNAME 'SYNTHETIC\\mail-user'
smtp_setting PASSWORD sample-ntlm-credential
smtp_expect ntlm@example.com NTLM plain

smtp_setting AUTHENTICATION gssapi
# GSSAPI must use the backend ticket even with stale password settings.
smtp_setting HOST smtp.fixture.test
smtp_setting PORT 2530
smtp_expect kerberos@example.com GSSAPI plain
smtp_setting PORT 2531
smtp_setting SECURITY starttls
smtp_expect kerberos-tls@example.com GSSAPI tls
smtp_setting HOST smtp-other.fixture.test
smtp_setting PORT 2530
smtp_setting SECURITY none
test "$(smtp_submit wrong-principal@example.com)" = 502
[[ "$(smtp_logs)" != *'RECEIVED wrong-principal@example.com'* ]]

smtp_setting HOST smtp
smtp_setting PORT 2525
smtp_setting AUTHENTICATION none
echo 'SMTP none, password, CRAM-MD5, auto, NTLM, GSSAPI, TLS and STARTTLS passed.'
source back-rust/tests/auth_invitations.sh
