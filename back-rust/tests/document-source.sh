# Run in the disposable Rust stack. Only synthetic accounts and documents are used.
document_origin=http://127.0.0.1:8000/api
document_http() {
    "${compose[@]}" exec -T backend curl --silent --show-error --max-time 10 "$@"
}
document_sql() {
    "${compose[@]}" exec -T postgres psql -XAt -v ON_ERROR_STOP=1 -U rust_test -d rust_test "$@"
}
document_status() { document_http -o /dev/null -w '%{http_code}' "$@"; }
document_token() { sed -n 's/.*"access_token":"\([^"]*\)".*/\1/p'; }

document_json=(-H 'Content-Type: application/json')
document_owner_json='{"email":"document-owner@example.com","password":"Synthetic!Document42"}'
document_reader_json='{"email":"document-reader@example.com","password":"Synthetic!Document53"}'
test "$(document_status "${document_json[@]}" -d "$document_owner_json" "$document_origin/auth/register")" = 201
document_owner_token=$(document_http --fail "${document_json[@]}" -d "$document_owner_json" "$document_origin/auth/login-json" | document_token)
test -n "$document_owner_token"
document_owner=(-H "Authorization: Bearer $document_owner_token")
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -d "$document_reader_json" "$document_origin/auth/users")" = 201
document_reader_token=$(document_http --fail "${document_json[@]}" -d "$document_reader_json" "$document_origin/auth/login-json" | document_token)
test -n "$document_reader_token"
document_reader=(-H "Authorization: Bearer $document_reader_token")

document_id=77000000-0000-4000-8000-000000000001
document_share=77000000-0000-4000-8000-000000000002
document_file=77000000-0000-4000-8000-000000000003
document_store=$(document_sql -c "INSERT INTO file_stores(id,code) VALUES ('77000000-0000-4000-8000-000000000004','disk') ON CONFLICT(code) DO NOTHING; SELECT id FROM file_stores WHERE code='disk'" | tail -n 1)
document_url="$document_origin/documents/$document_id/source"
document_detail_url="$document_origin/documents/$document_id"
document_history_url="$document_detail_url/content-revisions"
document_sql -v id="$document_id" -v share="$document_share" -v file="$document_file" >/dev/null <<'SQL'
INSERT INTO share_configs(id,resource_kind) VALUES (:'share','document');
INSERT INTO documents(id,title,document_format,provider_code,resource_id,content,content_hash,revision,owner_user_id,share_id,share_kind)
SELECT :'id','Synthetic recovery','synthetic.unavailable','native',:'id','<p>Current résumé</p>',
       encode(sha256(convert_to('<p>Current résumé</p>','UTF8')),'hex'),2,id,:'share','document'
FROM users WHERE email='document-owner@example.com';
INSERT INTO files(id,name,media_type,size_bytes,sha256,backend,storage_key)
VALUES (:'file','old.bin','application/octet-stream',3,encode(sha256(decode('0041ff','hex')),'hex'),'disk','77/00/' || :'file');
INSERT INTO document_revisions(id,document_id,revision,provider_code,resource_id,content_hash,
    content_type,media_type,title,storage_kind,file_id)
VALUES ('77000000-0000-4000-8000-000000000005',:'id',1,'native',:'file',
    encode(sha256(decode('0041ff','hex')),'hex'),'binary','application/octet-stream','Synthetic previous snapshot','file',:'file');
INSERT INTO document_revisions(id,document_id,revision,provider_code,resource_id,content_hash,
    content_type,media_type,title,document_content_version,content)
VALUES ('77000000-0000-4000-8000-000000000007',:'id',2,'native',:'id',
    encode(sha256(convert_to('<p>Current résumé</p>','UTF8')),'hex'),'text','text/html',
    'Synthetic mutable draft',false,'<p>Current résumé</p>');
SQL
"${compose[@]}" exec -T backend sh -ec '
    printf "%s\n" "$1" > "$GALARIS_FILE_ROOT/.store-uuid"
    mkdir -p "$GALARIS_FILE_ROOT/77/00"
    printf "\000\101\377" > "$GALARIS_FILE_ROOT/77/00/$2"
' _ "$document_store" "$document_file"

test "$(document_status "$document_url")" = 401
test "$(document_status "${document_reader[@]}" "$document_url")" = 403
test "$(document_http --fail "${document_owner[@]}" "$document_url")" = '<p>Current résumé</p>'
document_detail=$(document_http --fail "${document_owner[@]}" "$document_detail_url")
[[ "$document_detail" == *'"can_read":true'* && "$document_detail" == *'"can_write":true'* &&
   "$document_detail" == *'"document_format":"synthetic.unavailable"'* &&
   "$document_detail" == *'"text":"<p>Current résumé</p>"'* && "$document_detail" == *'"base64":null'* ]]
document_response=$(document_http --fail -i "${document_owner[@]}" "$document_url")
[[ "$document_response" == *'content-type: text/html; charset=utf-8'* &&
   "$document_response" == *'content-disposition: attachment; filename="document-source"'* ]]
test "$(document_http --fail "${document_owner[@]}" "$document_url?revision=1" | od -An -v -tx1 | tr -d '[:space:]')" = 0041ff
test "$(document_status "${document_owner[@]}" "$document_url?revision=3")" = 404
test "$(document_status "${document_owner[@]}" "$document_url?revision=0")" = 422
document_history=$(document_http --fail "${document_owner[@]}" "$document_history_url")
[[ "$document_history" == *'"total":1'* && "$document_history" == *'"revision":1'* &&
   "$document_history" == *'"limit":50'* && "$document_history" == *'"has_more":false'* &&
   "$document_history" != *'"revision":2'* && "$document_history" != *'Current résumé'* ]]
[[ "$(document_http --fail "${document_owner[@]}" "$document_history_url?limit=500&offset=1")" == *'"items":[]'* ]]
test "$(document_status "${document_owner[@]}" "$document_history_url?limit=501")" = 422
document_revision=$(document_http --fail "${document_owner[@]}" "$document_history_url/1")
[[ "$document_revision" == *'"base64":"AEH/"'* && "$document_revision" == *'"application/octet-stream"'* ]]
test "$(document_status "${document_owner[@]}" "$document_history_url/2")" = 404

document_sql -v share="$document_share" >/dev/null <<'SQL'
INSERT INTO roles(code,display_name) VALUES ('synthetic-document-reader','Synthetic document reader');
INSERT INTO role_privileges(role_id,privilege_id)
SELECT r.id,p.id FROM roles r CROSS JOIN privileges p WHERE r.code='synthetic-document-reader' AND p.code='DOCUMENT_ACCESS';
INSERT INTO assignments(user_id,role_id,is_default)
SELECT u.id,r.id,true FROM users u CROSS JOIN roles r WHERE u.email='document-reader@example.com' AND r.code='synthetic-document-reader';
INSERT INTO share_grants(id,share_id,user_id)
SELECT '77000000-0000-4000-8000-000000000006',:'share',id FROM users WHERE email='document-reader@example.com';
SQL
document_reader_token=$(document_http --fail "${document_json[@]}" -d "$document_reader_json" "$document_origin/auth/login-json" | document_token)
test -n "$document_reader_token"
document_reader=(-H "Authorization: Bearer $document_reader_token")
test "$(document_http --fail "${document_reader[@]}" "$document_url")" = '<p>Current résumé</p>'
document_detail=$(document_http --fail "${document_reader[@]}" "$document_detail_url")
[[ "$document_detail" == *'"can_read":true'* && "$document_detail" == *'"can_write":false'* ]]
document_sql -v share="$document_share" >/dev/null <<'SQL'
INSERT INTO share_effective_access(share_id,user_id,can_write)
SELECT :'share',id,false FROM users WHERE email='document-reader@example.com';
DELETE FROM share_grants WHERE share_id=:'share';
SQL
test "$(document_status "${document_reader[@]}" "$document_url?revision=1")" = 403
test "$(document_status "${document_reader[@]}" "$document_detail_url")" = 403
test "$(document_status "${document_reader[@]}" "$document_history_url")" = 403
test "$(document_status "${document_reader[@]}" "$document_history_url/1")" = 403

document_agent=$(document_sql -q -v share="$document_share" <<'SQL'
INSERT INTO titles(label,gender) VALUES ('Synthetic reader title','X');
INSERT INTO agents(code,user_id,title_id,first_name,last_name)
SELECT 'synthetic-document-reader',u.id,t.id,'Synthetic','Reader' FROM users u CROSS JOIN titles t
WHERE u.email='document-reader@example.com' AND t.label='Synthetic reader title';
INSERT INTO agent_groups(name) VALUES ('Synthetic document team');
INSERT INTO team_users(team_id,user_id)
SELECT t.id,u.id FROM agent_groups t CROSS JOIN users u
WHERE t.name='Synthetic document team' AND u.email='document-owner@example.com';
INSERT INTO agent_teams(team_id,agent_id)
SELECT t.id,a.id FROM agent_groups t CROSS JOIN agents a
WHERE t.name='Synthetic document team' AND a.code='synthetic-document-reader';
UPDATE share_configs SET group_access=1 WHERE id=:'share';
SELECT id FROM agents WHERE code='synthetic-document-reader';
SQL
)
[[ "$document_agent" =~ ^[0-9]+$ ]]
test "$(document_status "${document_reader[@]}" "$document_url")" = 403
test "$(document_http --fail "${document_reader[@]}" "$document_url?agent_id=$document_agent")" = '<p>Current résumé</p>'
[[ "$(document_http --fail "${document_reader[@]}" "$document_detail_url")" == *'"agent_id":'"$document_agent"* ]]
test "$(document_status "${document_reader[@]}" "$document_history_url")" = 200
document_sql -v agent="$document_agent" >/dev/null <<'SQL'
DELETE FROM agent_teams WHERE agent_id=:'agent';
SQL
test "$(document_status "${document_reader[@]}" "$document_url?agent_id=$document_agent")" = 403
test "$(document_status "${document_reader[@]}" "$document_detail_url")" = 403
document_sql -v id="$document_id" >/dev/null <<'SQL'
UPDATE documents SET content='tampered' WHERE id=:'id';
SQL
test "$(document_status "${document_owner[@]}" "$document_url")" = 409
echo 'Document detail, paginated history and source recovery passed with synthetic text/binary snapshots, live permissions and integrity checks.'
