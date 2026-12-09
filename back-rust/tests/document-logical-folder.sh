# Runs after document-classification.sh, which provides the Agent and folder fixtures.
logical_id=$(new_document "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Synthetic logical folder\"}" | new_id)
[[ "$logical_id" =~ ^[0-9a-f-]{36}$ ]]
logical_uri="$document_collection/$logical_id/folder"
document_sql -q -v id="$logical_id" -v folder="$owner_folder" -v reader="$reader_id" <<'SQL' >/dev/null
UPDATE public.documents SET metadata='{"topic_assignment":{"fixture":true},"document_attachments":[],"document_path":"Before"}'::jsonb
WHERE id=:'id';
INSERT INTO public.document_tag_assignments(id,tag_id,document_id)
VALUES (gen_random_uuid(),:'folder',:'id');
INSERT INTO public.share_grants(id,share_id,user_id,can_write)
SELECT gen_random_uuid(),share_id,:'reader',false FROM public.documents WHERE id=:'id'
ON CONFLICT DO NOTHING;
SQL
logical_snapshot() {
    document_sql -c "SELECT d.revision,d.content_hash,d.share_id,
        d.metadata-'document_path',
        (SELECT count(*) FROM document_tag_assignments a WHERE a.document_id=d.id AND a.tag_id='$owner_folder'),
        (SELECT count(*) FROM share_grants g WHERE g.share_id=d.share_id AND g.user_id=$reader_id AND NOT g.can_write),
        (SELECT count(*) FROM document_revisions r WHERE r.document_id=d.id)
        FROM documents d WHERE d.id='$logical_id'"
}
folder_before=$(logical_snapshot)
folder_lock=$(document_sql -c "SELECT lock_version FROM documents WHERE id='$logical_id'")
logical_request="{\"expected_revision\":1,\"expected_lock_version\":$folder_lock,\"folder\":\"  / Projet \\\\ Notes / \"}"

test "$(document_status -X PATCH "${document_json[@]}" -d "$logical_request" "$logical_uri")" = 401
test "$(document_status -X PATCH "${document_reader[@]}" "${document_json[@]}" -d "$logical_request" "$logical_uri")" = 403
test "$(document_status -X PATCH "${document_owner[@]}" "${document_json[@]}" -d '{"expected_revision":1,"folder":"A/../B"}' "$logical_uri")" = 422
test "$(document_status -X PATCH "${document_owner[@]}" "${document_json[@]}" -d '{"expected_revision":2,"folder":"Stale revision"}' "$logical_uri")" = 409
logical_saved=$(owner_write -X PATCH -d "$logical_request" "$logical_uri")
[[ "$logical_saved" == *'"document_path":"Projet/Notes"'* && "$logical_saved" == *'"topic_assignment":{"fixture":true}'* ]]
test "$(logical_snapshot)" = "$folder_before"
test "$(document_sql -c "SELECT lock_version FROM documents WHERE id='$logical_id'")" = "$((folder_lock + 1))"
test "$(document_status -X PATCH "${document_owner[@]}" "${document_json[@]}" -d "$logical_request" "$logical_uri")" = 409

[[ "$(owner_write -X PATCH -d '{"expected_revision":1,"folder":"Projet/Notes"}' "$logical_uri")" == *'"document_path":"Projet/Notes"'* ]]
test "$(document_sql -c "SELECT lock_version FROM documents WHERE id='$logical_id'")" = "$((folder_lock + 1))"

# Two genuine edits with the same version cannot both succeed.
folder_race() {
    local response body
    body="{\"expected_revision\":1,\"expected_lock_version\":$((folder_lock + 1)),\"folder\":\"$1\"}"
    response=$(document_status -X PATCH "${document_owner[@]}" "${document_json[@]}" -d "$body" "$logical_uri")
    printf '%s\n' "$response"
}
folder_outcomes=$( { folder_race Left & folder_race Right & wait; } | sort)
test "$folder_outcomes" = $'200\n409'
test "$(logical_snapshot)" = "$folder_before"
[[ "$(owner_write -X PATCH -d '{"expected_revision":1}' "$logical_uri")" != *'"document_path"'* ]]
test "$(logical_snapshot)" = "$folder_before"

# The manager does not need a direct human grant on their own Agent's document.
facet_lock=$(document_sql -c "SELECT lock_version FROM documents WHERE id='$facet_id'")
facet_move="{\"expected_revision\":1,\"expected_lock_version\":$facet_lock,\"folder\":\"Synthetic/B\"}"
facet_saved=$(document_http --fail -X PATCH "${document_reader[@]}" "${document_json[@]}" -d "$facet_move" "$document_collection/$facet_id/folder")
[[ "$facet_saved" == *'"can_write":true'* && "$facet_saved" == *'"document_path":"Synthetic/B"'* ]]
test "$(document_http --fail "${document_reader[@]}" "$document_collection/folders?agent_id=$document_agent")" = '["Synthetic/B"]'

for logical_format in data mindmap; do
    typed_folder_id=$(new_document "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Synthetic $logical_format logical path\",\"document_format\":\"$logical_format\"}" | new_id)
    [[ "$typed_folder_id" =~ ^[0-9a-f-]{36}$ ]]
    typed_before=$(document_sql -c "SELECT revision,content_hash,resource_id FROM documents WHERE id='$typed_folder_id'")
    typed_moved=$(owner_write -X PATCH -d '{"expected_revision":1,"folder":"Synthetic/Typed"}' "$document_collection/$typed_folder_id/folder")
    [[ "$typed_moved" == *'"document_path":"Synthetic/Typed"'* ]]
    test "$(document_sql -c "SELECT revision,content_hash,resource_id FROM documents WHERE id='$typed_folder_id'")" = "$typed_before"
done
echo 'Logical Document folder move passed for managed Agent scope, live denial, racing writes, readback and invariant content, rights and personal placement.'
