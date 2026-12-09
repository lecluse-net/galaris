# Runs after document-source.sh in the same disposable stack.
document_collection="$document_origin/documents"
owner_id=$(document_sql -c "SELECT id FROM users WHERE email='document-owner@example.com'")
reader_id=$(document_sql -c "SELECT id FROM users WHERE email='document-reader@example.com'")
new_document() {
    local response
    response=$(document_http --fail -w '\n%{http_code}' "${document_owner[@]}" "${document_json[@]}" -d "$1" "$document_collection")
    [[ "${response##*$'\n'}" == 201 ]] || return 1
    printf '%s\n' "${response%$'\n'*}"
}
new_id() { sed -n 's/.*"id":"\([0-9a-f-]*\)".*/\1/p'; }

for format in text data mindmap; do
    response=$(new_document "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"  Synthetic $format  \",\"document_format\":\"$format\",\"folder\":\" A / B \"}")
    id=$(new_id <<<"$response")
    [[ "$id" =~ ^[0-9a-f-]{36}$ ]]
    [[ "$response" == *'"title":"Synthetic '"$format"'"'* && "$response" == *'"document_path":"A/B"'* && "$response" == *'"visibility":"private"'* ]]
    reopened=$(document_http --fail "${document_owner[@]}" "$document_collection/$id")
    [[ "$reopened" == *'"id":"'"$id"'"'* && "$reopened" == *'"document_format":"'"$format"'"'* && "$reopened" == *'"can_write":true'* ]]
    test "$(document_status "${document_reader[@]}" "$document_collection/$id")" = 403
    test "$(document_http --fail "${document_owner[@]}" "$document_collection/$id/source")" = "$(case "$format" in
        data) printf '[]' ;;
        mindmap) printf '%s' '{"version":1,"nodes":[{"id":"root","parent":null,"title":""}]}' ;;
    esac)"
    version=$(document_http --fail "${document_owner[@]}" "$document_collection/$id/content-revisions/1")
    [[ "$version" == *'"revision":1'* && "$version" == *'"author_user_id":'"$owner_id"* ]]
    if [[ "$format" == data ]]; then
        [[ "$response" == *'"primary_url":"data://'"$id"'"'* ]]
        test "$(document_sql -c "SELECT count(*) FROM datasets WHERE id='$id'")" = 0
    fi
done

body="{\"owner_kind\":\"agent\",\"owner_id\":$document_agent,\"title\":\"Synthetic agent draft\"}"
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -d "$body" "$document_collection")" = 422
body="{\"owner_kind\":\"agent\",\"owner_id\":$document_agent,\"actor_agent_id\":$document_agent,\"title\":\"Synthetic agent-owned draft\"}"
test "$(document_status "${document_reader[@]}" "${document_json[@]}" -d "$body" "$document_collection")" = 403
response=$(new_document "$body")
id=$(new_id <<<"$response")
[[ "$id" =~ ^[0-9a-f-]{36}$ && "$response" == *'"owner_agent_id":'"$document_agent"* && "$response" == *'"owner_user_id":null'* ]]
test "$(document_status "${document_reader[@]}" "$document_collection/$id")" = 200
version=$(document_http --fail "${document_reader[@]}" "$document_collection/$id/content-revisions/1")
[[ "$version" == *'"author_agent_id":'"$document_agent"* ]]

body="{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"actor_agent_id\":$document_agent,\"title\":\"Synthetic human-owned draft\"}"
response=$(new_document "$body")
id=$(new_id <<<"$response")
[[ "$response" == *'"owner_agent_id":null'* && "$response" == *'"grants":[]'* ]]
test "$(document_status "${document_reader[@]}" "$document_collection/$id?agent_id=$document_agent")" = 403

document_sql >/dev/null <<'SQL'
INSERT INTO role_privileges(role_id,privilege_id)
SELECT r.id,p.id FROM roles r CROSS JOIN privileges p
WHERE r.code='synthetic-document-reader' AND p.code='DOCUMENT_EDIT';
SQL
body="{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Synthetic owner transfer refused\"}"
test "$(document_status "${document_reader[@]}" "${document_json[@]}" -d "$body" "$document_collection")" = 403
body="{\"owner_kind\":\"user\",\"owner_id\":$reader_id,\"title\":\"Synthetic cross-user owner\"}"
response=$(new_document "$body")
id=$(new_id <<<"$response")
[[ "$response" == *'"can_read":false'* && "$response" == *'"owner_user_id":'"$reader_id"* ]]
test "$(document_status "${document_owner[@]}" "$document_collection/$id")" = 403
test "$(document_status "${document_reader[@]}" "$document_collection/$id")" = 200

body="{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"I can keep a secret: surprise\"}"
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -d "$body" "$document_collection")" = 201
before=$(document_sql -c "SELECT count(*) FROM share_configs WHERE resource_kind='document'")
body="{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Password: SyntheticOnly\"}"
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -d "$body" "$document_collection")" = 422
body="{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Synthetic traversal\",\"folder\":\"A/../B\"}"
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -d "$body" "$document_collection")" = 422
document_sql >/dev/null <<'SQL'
CREATE FUNCTION public.reject_synthetic_first_revision() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.title = 'Synthetic rollback' THEN RAISE EXCEPTION 'synthetic snapshot failure'; END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER reject_synthetic_first_revision BEFORE INSERT ON public.document_revisions
FOR EACH ROW EXECUTE FUNCTION public.reject_synthetic_first_revision();
SQL
body="{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Synthetic rollback\"}"
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -d "$body" "$document_collection")" = 500
test "$(document_sql -c "SELECT count(*) FROM documents WHERE title='Synthetic rollback'")" = 0
test "$(document_sql -c "SELECT count(*) FROM share_configs WHERE resource_kind='document'")" = "$before"
echo 'Document creation passed for native Text, Data and Mind Map, ownership and atomic rollback.'
