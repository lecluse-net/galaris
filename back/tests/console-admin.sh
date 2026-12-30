# The Console API is exercised over HTTP, PostgreSQL, the real manager socket,
# and a pinned OpenSSH connection inside an isolated Compose project.
console_origin=http://127.0.0.1:8000/api
console_http() {
    "${compose[@]}" exec -T backend curl --silent --show-error --max-time 25 "$@"
}
console_db() {
    "${compose[@]}" exec -T postgres psql -XAt -v ON_ERROR_STOP=1 -U rust_test -d rust_test "$@"
}
console_code() { console_http -o /dev/null -w '%{http_code}' "$@"; }
console_field() { sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p"; }
console_number() { sed -n "s/.*\"$1\":\([0-9][0-9]*\).*/\1/p"; }

admin_json='{"email":"console-admin@example.com","password":"Synthetic!Console42"}'
outsider_json='{"email":"console-guest@example.com","password":"Synthetic!Console58"}'
json=(-H 'Content-Type: application/json')
console_http --fail "${json[@]}" -d "$admin_json" "$console_origin/auth/register" >/dev/null
login=$(console_http --fail "${json[@]}" -d "$admin_json" "$console_origin/auth/login-json")
admin_access=$(console_field access_token <<<"$login")
[[ -n "$admin_access" ]]
admin=(-H "Authorization: Bearer $admin_access")
profile=$(console_http --fail "${admin[@]}" "$console_origin/auth/me")
owner=$(console_number id <<<"$profile")
[[ "$owner" =~ ^[0-9]+$ ]]
console_http --fail "${admin[@]}" "${json[@]}" -d "$outsider_json" "$console_origin/auth/users" >/dev/null
login=$(console_http --fail "${json[@]}" -d "$outsider_json" "$console_origin/auth/login-json")
outsider_access=$(console_field access_token <<<"$login")
[[ -n "$outsider_access" ]]
outsider=(-H "Authorization: Bearer $outsider_access")

console_db -v owner="$owner" >/dev/null <<'SQL'
INSERT INTO titles (label,gender) VALUES ('Console fixture','n');
INSERT INTO agents (user_id,title_id,first_name,last_name,code,agent_driver)
SELECT :owner,id,'Synthetic','Console','console-fixture','internal' FROM titles WHERE label='Console fixture';
SQL
agent=$(console_db -c "SELECT id FROM agents WHERE code='console-fixture'")
[[ "$agent" =~ ^[0-9]+$ ]]
test "$(console_code "$console_origin/console/executor/status")" = 401
test "$(console_code "${outsider[@]}" "$console_origin/console/executor/status")" = 403

status=$(console_http --fail-with-body "${admin[@]}" "$console_origin/console/executor/status")
[[ "$status" == *'"ok":true'* ]]
test "$(console_http --fail "${admin[@]}" "$console_origin/console/executor/availability")" = '{"in_use":false}'
test "$(console_code "${admin[@]}" "${json[@]}" -d '{"operation":"ensure_user"}' "$console_origin/console/executor/action")" = 400
status=$(console_http --fail-with-body "${admin[@]}" "${json[@]}" -d '{"operation":"health"}' "$console_origin/console/executor/action")
[[ "$status" == *'"ok":true'*'"ssh_host_key":"ssh-ed25519 '* ]]
scan=$(console_http --fail-with-body "${admin[@]}" "${json[@]}" -d '{"host":"ssh-executor"}' "$console_origin/console/host-key/scan")
pin=$(console_field key <<<"$scan")
[[ -n "$pin" && "$scan" == *'"fingerprint":"SHA256:'* && "$status" == *"$pin"* ]]
test "$(console_db -c "SELECT count(*) FROM connections c JOIN services s ON s.id=c.service_id WHERE s.code='console'")" = 0

created=$(console_http --fail-with-body "${admin[@]}" "${json[@]}" -d "{\"agent_id\":$agent}" "$console_origin/console/embedded/provision") || { printf "Provisioning failed: %s\n" "$created" >&2; return 1; }
account=$(console_number connection_id <<<"$created")
[[ "$account" =~ ^[0-9]+$ && "$created" == *'"public_key":"ssh-ed25519 '* && "$created" != *'PRIVATE KEY'* ]]
[[ "$created" == *'"authenticated":true'*'"host_key_verified":true'* ]]
test "$(console_http --fail "${admin[@]}" "$console_origin/console/executor/availability")" = '{"in_use":true}'
test "$(console_code "${outsider[@]}" -X POST "$console_origin/console/connections/$account/test")" = 403
test "$(console_code "${outsider[@]}" -X POST "$console_origin/console/connections/$account/install-helper")" = 403
test "$(console_code "${outsider[@]}" -X POST "$console_origin/console/connections/$account/install-editor")" = 403
healthy=$(console_http --fail-with-body "${admin[@]}" -X POST "$console_origin/console/connections/$account/test")
[[ "$healthy" == *'"home_writable":true'* && "$healthy" == *'"mode":"enhanced"'* && "$healthy" == *'"operation_recovery_available":true'* ]] || { printf "Unexpected Console status: %s\n" "$healthy" >&2; return 1; }
software=$(console_http --fail "${admin[@]}" "$console_origin/console/connections/$account/software")
[[ "$software" == *'"editor_configured":true'* && "$software" == *'"helper":"current"'* ]]
helper=$(console_http --fail-with-body "${admin[@]}" -X POST "$console_origin/console/connections/$account/install-helper")
[[ "$helper" == *'"version":"2"'* ]]
agent_database_tests
test "$(console_code "${admin[@]}" -X DELETE "$console_origin/console/connections/$account/helper")" = 400
test "$(console_code "${admin[@]}" -X POST "$console_origin/console/connections/$account/install-editor")" = 400

# Pin mismatch is reported without trusting the observed host or sending the key.
test "$(console_db -c "SELECT count(*) FROM connection_params WHERE connection_id=$account AND param_name='private_key' AND param_value LIKE 'gAAAAA%'")" = 1
masked=$(console_http --fail "${admin[@]}" "$console_origin/connections/$account/params")
[[ "$masked" == *'"private_key":null'* && "$masked" == *'"configured_params"'* && "$masked" != *'PRIVATE KEY'* && "$masked" != *'gAAAAA'* ]]
key=$(console_http --fail-with-body "${admin[@]}" -X POST "$console_origin/console/connections/$account/generate-key")
new_public=$(console_field public_key <<<"$key")
[[ "$new_public" == 'ssh-ed25519 '* && "$key" != *'PRIVATE KEY'* ]]
console_http --fail-with-body "${admin[@]}" "${json[@]}" -X PATCH \
    -d "{\"param_value\":\"$new_public\"}" "$console_origin/connections/$account/params/known_host_key" >/dev/null
bad=$(console_http --fail-with-body "${admin[@]}" -X POST "$console_origin/console/connections/$account/test")
[[ "$bad" == *'"host_key_verified":false'*'did not match the configured pin'* ]]

# Provisioning an existing account rotates atomically and reuses the same row.
rotated=$(console_http --fail-with-body "${admin[@]}" "${json[@]}" -d "{\"agent_id\":$agent}" "$console_origin/console/embedded/provision")
test "$(console_number connection_id <<<"$rotated")" = "$account"
[[ "$rotated" == *'"host_key_verified":true'* ]]
test "$(console_db -c "SELECT count(*) FROM connections c JOIN services s ON s.id=c.service_id WHERE c.agent_id=$agent AND s.code='console'")" = 1
# DbAdmin may be replayed without replacing the connection or resealing its key.
before=$(console_db -c "SELECT md5(param_value) FROM connection_params WHERE connection_id=$account AND param_name='private_key'")
"${compose[@]}" exec -T backend galaris-backend dbadmin synchronize --mode test >/dev/null
test "$(console_db -c "SELECT md5(param_value) FROM connection_params WHERE connection_id=$account AND param_name='private_key'")" = "$before"
echo 'Rust Console administration passed with PostgreSQL and the real embedded OpenSSH executor.'

# Replay the existing File Browser contract on the provisioned account.
# Use the actual executor to create wholly synthetic files and an outside alias.
"${compose[@]}" exec -T --user console-fixture ssh-executor sh -ec '
home=/data/ssh-executor/home/console-fixture
mkdir "$home/reports"
printf "bonjour-console\n" > "$home/reports/a #é.txt"
printf "other\n" > "$home/reports/b.txt"
printf "<script>fixture</script>\n" > "$home/reports/demo.html"
ln -s /etc/passwd "$home/reports/outside"
'
file_browser="$console_origin/file-share/browser"
uri='console://reports/a%20%23%C3%A9.txt'
selection=(--data-urlencode "agent_id=$agent")
get_file() { console_http "${admin[@]}" --get --data-urlencode "agent_id=$agent" "$@"; }
scheme=$(get_file --fail "$file_browser/schemes")
[[ "$scheme" == *'"scheme":"console"'* ]]
[ "$(console_code "${outsider[@]}" --get "${selection[@]}" "$file_browser/schemes")" = 403 ]
home_page=$(get_file --fail-with-body --data-urlencode 'uri=console://' --data-urlencode 'limit=50' --data-urlencode 'management=false' "$file_browser/entries")
[[ "$home_page" == *'"uri":"console://reports/"'* ]]
page=$(get_file --fail --data-urlencode 'uri=console://reports/' --data-urlencode 'limit=1' "$file_browser/entries")
[[ "$page" == *"$uri"* && "$page" == *'"truncated":true'* && "$page" != *'"next_cursor":null'* ]]
metadata=$(get_file --fail --data-urlencode "uri=$uri" "$file_browser/info")
[[ "$metadata" == *"$uri"* && "$metadata" == *'"size":16'* ]]
absolute=$(get_file --fail --data-urlencode "uri=console:///data/ssh-executor/home/console-fixture/reports/a%20%23%C3%A9.txt" "$file_browser/info")
[[ "$absolute" == *"$uri"* ]]
search=$(get_file --fail --data-urlencode 'uri=console://reports/' --data-urlencode 'query=B.TXT' "$file_browser/search")
[[ "$search" == *'console://reports/b.txt'* && "$search" != *"$uri"* ]]
[ "$(get_file --fail --data-urlencode "uri=$uri" "$file_browser/content")" = 'bonjour-console' ]
range=$(get_file --fail -i -H 'Range: bytes=0-6' --data-urlencode "uri=$uri" "$file_browser/content")
[[ "$range" == *'206 Partial Content'*'content-range: bytes 0-6/16'*'bonjour' ]]
test "$(console_code "${admin[@]}" --get "${selection[@]}" --data-urlencode 'uri=console://reports/outside' "$file_browser/content")" = 404
test "$(console_code "${admin[@]}" --get "${selection[@]}" --data-urlencode 'uri=console://reports/%2e%2e' "$file_browser/info")" = 422
html=$(get_file --fail -i --data-urlencode 'uri=console://reports/demo.html' "$file_browser/content")
[[ "$html" == *'text/plain; charset=utf-8'*'nosniff'* && "$html" == *'<script>fixture</script>'* ]]
entry="$file_browser/entry?agent_id=$agent"
test "$(console_code "${admin[@]}" "${json[@]}" -XPATCH -d '{"name":"b.txt"}' "$entry&uri=console%3A%2F%2Freports%2Fa%2520%2523%25C3%25A9.txt")" = 409
rename=$(console_http --fail-with-body "${admin[@]}" "${json[@]}" -XPATCH -d '{"name":"résultat.txt"}' "$entry&uri=console%3A%2F%2Freports%2Fa%2520%2523%25C3%25A9.txt")
[[ "$rename" == *'console://reports/r%C3%A9sultat.txt'*'"moved":true'* || "$rename" == *'"moved":true'*'console://reports/r%C3%A9sultat.txt'* ]]
test "$(console_code "${admin[@]}" -XDELETE "$entry&uri=console%3A%2F%2Freports%2F")" = 422
removed=$(console_http --fail "${admin[@]}" -XDELETE "$entry&uri=console%3A%2F%2Freports%2Fr%25C3%25A9sultat.txt")
[[ "$removed" == *'"state":"deleted"'* ]]
test "$(console_code "${admin[@]}" --get "${selection[@]}" --data-urlencode 'uri=console://reports/r%C3%A9sultat.txt' "$file_browser/info")" = 404
# Code can register and reopen this checkout by its durable identity. A revoked
# grant cannot be restored by reopening the same repository from File Share.
"${compose[@]}" exec -T --user console-fixture ssh-executor git init -q /data/ssh-executor/home/console-fixture/atelier
repository="$console_origin/code/agents/$agent/repository?uri=console%3A%2F%2Fatelier%2F"
checkout=$(console_http --fail-with-body "${admin[@]}" -XPOST "$repository")
workspace=$(console_field id <<<"$checkout")
[[ "$workspace" =~ ^[0-9a-f-]{36}$ && "$checkout" == *'"label":"atelier"'* && "$checkout" == *'"mode":"edit"'* ]]
test "$(console_http --fail "${admin[@]}" "$console_origin/code/workspaces/$workspace")" = "$checkout"
test "$(console_http --fail "${admin[@]}" -XPOST "$repository")" = "$checkout"
test "$(console_code "${outsider[@]}" "$console_origin/code/workspaces/$workspace")" = 403
console_db -c "DELETE FROM code_grants WHERE workspace_id='$workspace' AND user_id=$owner" >/dev/null
test "$(console_code "${admin[@]}" "$console_origin/code/workspaces/$workspace")" = 404
test "$(console_code "${admin[@]}" -XPOST "$repository")" = 403
echo 'Rust registered and reopened the same Code checkout without restoring a revoked grant.'
console_db -c "UPDATE connections SET active=false WHERE id=$account" >/dev/null
remaining=$(get_file --fail "$file_browser/schemes")
[[ "$remaining" != *'"scheme":"console"'* && "$remaining" == *'"scheme":"file"'* ]]
test "$(console_code "${admin[@]}" --get "${selection[@]}" --data-urlencode 'uri=console://reports/' "$file_browser/entries")" = 404
echo 'Rust Console File Browser passed with the real SFTP account.'

# A v2 installation is removable only when no other configured Console still shares it.
console_http --fail-with-body "${admin[@]}" "${json[@]}" -XPATCH \
    -d '{"param_value":"console-legacy"}' "$console_origin/connections/$account/params/host" >/dev/null
"${compose[@]}" exec -T --user console-fixture ssh-executor sh -ec '
home=/data/ssh-executor/home/console-fixture
mkdir -m 700 -p "$home/.galaris/bin"
cp /usr/local/bin/galaris-exec "$home/.galaris/bin/galaris-exec"
'
peer=$(console_db -v original="$account" <<'SQL'
WITH agent AS (
    INSERT INTO agents (user_id,title_id,first_name,last_name,code,agent_driver)
    SELECT user_id,title_id,'Synthetic','Peer','console-shared-fixture','internal' FROM agents WHERE code='console-fixture'
    RETURNING id
), account AS (
    INSERT INTO connections (service_id,agent_id,singleton_key,active)
    SELECT c.service_id, agent.id, 0, false FROM connections c CROSS JOIN agent WHERE c.id=:original
    RETURNING id
)
INSERT INTO connection_params (connection_id,param_name,param_value)
SELECT account.id, p.param_name, p.param_value FROM connection_params p CROSS JOIN account WHERE p.connection_id=:original
RETURNING connection_id;
SQL
)
peer=${peer%%$'\n'*}
[[ "$peer" =~ ^[0-9]+$ ]]
test "$(console_code "${admin[@]}" -XDELETE "$console_origin/console/connections/$account/helper")" = 409
"${compose[@]}" exec -T --user console-fixture ssh-executor test -f /data/ssh-executor/home/console-fixture/.galaris/bin/galaris-exec
console_db -c "DELETE FROM connections WHERE id=$peer" >/dev/null
test "$(console_code "${admin[@]}" -XDELETE "$console_origin/console/connections/$account/helper")" = 204
"${compose[@]}" exec -T --user console-fixture ssh-executor test ! -f /data/ssh-executor/home/console-fixture/.galaris/bin/galaris-exec
test "$(console_code "${admin[@]}" -XDELETE "$console_origin/console/connections/$account/helper")" = 204
echo 'Rust removed the isolated legacy helper and preserved the shared installation until its peer was removed.'
