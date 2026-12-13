# Reproduce a real editor collaborator save through a non-global Agent manager.
collab_title='Synthetic collaborator parent'
collab_parent=$(reader_write -d "{\"owner_kind\":\"user\",\"owner_id\":$reader_id,\"title\":\"$collab_title\"}" \
    "$document_collection" | new_id)
collab_child=$(reader_write -d "{\"owner_kind\":\"user\",\"owner_id\":$reader_id,\"title\":\"Synthetic collaborator child\",\"document_format\":\"data\"}" \
    "$document_collection" | new_id)
collab_agent_owned=$(reader_write -d "{\"owner_kind\":\"agent\",\"owner_id\":$document_agent,\"actor_agent_id\":$document_agent,\"title\":\"Synthetic collaborator owner\"}" \
    "$document_collection" | new_id)
for collab_doc in "$collab_parent" "$collab_child" "$collab_agent_owned"; do
    [[ "$collab_doc" =~ ^[0-9a-f-]{36}$ ]]
done
test "$(order_request document "$collab_child" ",\"parent_document_id\":\"$collab_parent\"" "${document_reader[@]}")" = 204
test "$(grant_status "$collab_parent" "$(grant_payload "$(sharing_version "$collab_parent")" user "$collection_user" true)" \
    "${document_reader[@]}")" = 200
test "$(grant_status "$collab_parent" "$(grant_payload "$(sharing_version "$collab_parent")" agent "$global_future" false)" \
    "${document_reader[@]}")" = 200

# Give the scope test a real, active Agent managed by a different account.
collab_foreign_body="{\"title_id\":$global_title,\"code\":\"synthetic-collaborator-foreign\",\"first_name\":\"Synthetic\",\"agent_driver\":\"internal\"}"
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -d "$collab_foreign_body" "$document_origin/agents")" = 201
collab_foreign=$(document_sql -c "SELECT id FROM public.agents WHERE code='synthetic-collaborator-foreign'")
[[ "$collab_foreign" =~ ^[0-9]+$ ]]

collab_url() { printf '%s/%s/collaborators/%s' "$document_collection" "$1" "$2"; }
collab_payload() { printf '{"can_write":%s,"expected_lock_version":%s}' "$1" "$2"; }
collab_status() {
    local id="$1" agent="$2" payload="$3"
    shift 3
    document_status "$@" "${document_json[@]}" -X PUT -d "$payload" "$(collab_url "$id" "$agent")"
}
collab_content() {
    document_sql -c "SELECT d.id,d.title,d.revision,d.content_hash,d.resource_id,d.metadata,
        (SELECT count(*) FROM public.document_revisions r WHERE r.document_id=d.id)
        FROM public.documents d WHERE id IN ('$collab_parent','$collab_child') ORDER BY id"
    document_sql -c "SELECT user_id,document_id,parent_document_id,position FROM public.document_nesting
        WHERE document_id='$collab_child'"
}
collab_other_grants() {
    document_sql -c "SELECT g.id,g.user_id,g.agent_id,g.can_write FROM public.share_grants g
        JOIN public.documents d USING (share_id)
        WHERE d.id IN ('$collab_parent','$collab_child') AND g.agent_id IS DISTINCT FROM $document_agent
        ORDER BY g.id"
}
collab_try_edit() {
    document_status "${document_reader[@]}" "${document_json[@]}" -X PATCH \
        -d "{\"title\":\"$collab_title\",\"expected_revision\":1,\"expected_lock_version\":$(sharing_version "$collab_parent")}" \
        "$document_collection/$collab_parent?actor_agent_id=$document_agent"
}

collab_before=$(collab_content)
collab_other_before=$(collab_other_grants)
collab_v=$(sharing_version "$collab_parent")
collab_read=$(collab_payload false "$collab_v")
test "$(collab_status "$collab_parent" "$document_agent" "$collab_read")" = 401
test "$(collab_status "$collab_parent" "$document_agent" "$collab_read" "${collection_auth[@]}")" = 403
test "$(collab_status "$collab_parent" "$collab_foreign" "$collab_read" "${document_reader[@]}")" = 404
test "$(collab_status "$collab_parent" 2147483647 "$collab_read" "${document_reader[@]}")" = 404
test "$(collab_status "$collab_parent" "$document_agent" "{\"expected_lock_version\":$collab_v}" \
    "${document_reader[@]}")" = 422
collab_owner_v=$(sharing_version "$collab_agent_owned")
test "$(collab_status "$collab_agent_owned" "$document_agent" "$(collab_payload false "$collab_owner_v")" \
    "${document_reader[@]}")" = 409
test "$(sharing_version "$collab_agent_owned")" = "$collab_owner_v"
test "$(collab_status "$collab_agent_owned" "$global_future" "$(collab_payload false "$collab_owner_v")" \
    "${document_reader[@]}")" = 200
test "$(grant_direct "$collab_agent_owned" agent "$global_future")" = f
test "$(sharing_version "$collab_parent")" = "$collab_v"
test "$(document_status "${document_reader[@]}" "$document_collection/$collab_parent?agent_id=$document_agent")" = 403

collab_reply=$(reader_write -X PUT -d "$collab_read" "$(collab_url "$collab_parent" "$document_agent")")
[[ "$collab_reply" == *'"id":"'"$collab_parent"'"'* && "$collab_reply" == *'"agent_id":'"$document_agent"* &&
   "$collab_reply" == *'"revision":1'* && "$collab_reply" == *'"global_access":0'* ]]
collab_read_v=$(sed -n 's/.*"lock_version":\([0-9][0-9]*\).*/\1/p' <<<"$collab_reply")
test "$collab_read_v" = "$((collab_v+1))"
test "$(collab_status "$collab_parent" "$document_agent" "$collab_read" "${document_reader[@]}")" = 409
for collab_doc in "$collab_parent" "$collab_child"; do
    [[ "$(document_http --fail "${document_reader[@]}" "$document_collection/$collab_doc?agent_id=$document_agent")" == *'"can_write":false'* ]]
    test "$(global_agent_grant "$collab_doc" "$document_agent")" = f
done
test "$(collab_try_edit)" = 403

collab_reply=$(reader_write -X PUT -d "$(collab_payload true "$collab_read_v")" "$(collab_url "$collab_parent" "$document_agent")")
[[ "$collab_reply" == *'"agent_id":'"$document_agent"* ]]
test "$(grant_direct "$collab_parent" agent "$document_agent")" = t
for collab_doc in "$collab_parent" "$collab_child"; do
    [[ "$(document_http --fail "${document_reader[@]}" "$document_collection/$collab_doc?agent_id=$document_agent")" == *'"can_write":true'* ]]
    test "$(global_agent_grant "$collab_doc" "$document_agent")" = t
done
test "$(collab_try_edit)" = 200
test "$(collab_status "$collab_parent" "$document_agent" '{"can_write":false}' "${document_reader[@]}")" = 200
test "$(collab_try_edit)" = 403
test "$(global_agent_grant "$collab_child" "$document_agent")" = f
test "$(collab_other_grants)" = "$collab_other_before"
test "$(collab_content)" = "$collab_before"
echo 'Document collaborator PUT passed for managed Agent scope, self-grant denial, version conflicts, live edit permission and unchanged other grants.'
