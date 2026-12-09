# Reproduce the editor's versioned access save, without editing the source.
global_parent=$(sharing_new 'global parent' text)
global_child=$(sharing_new 'global nested data' data)
for global_doc in "$global_parent" "$global_child"; do
    [[ "$global_doc" =~ ^[0-9a-f-]{36}$ ]]
done
test "$(owner_order document "$global_child" ",\"parent_document_id\":\"$global_parent\"")" = 204
grant_set "$global_parent" user "$reader_id" false >/dev/null

global_payload() {
    printf '{"expected_revision":%s,"expected_lock_version":%s,"global_access":%s}' "$1" "$2" "$3"
}
global_status() {
    local id="$1" body="$2"
    shift 2
    document_status "$@" "${document_json[@]}" -X PATCH -d "$body" "$document_collection/$id/global-access"
}
global_write() {
    owner_write -X PATCH -d "$2" "$document_collection/$1/global-access"
}
global_content() {
    document_sql -c "SELECT d.id,d.revision,d.content_hash,d.resource_id,d.metadata,
        (SELECT count(*) FROM public.document_revisions r WHERE r.document_id=d.id)
        FROM public.documents d WHERE id IN ('$global_parent','$global_child') ORDER BY id"
    document_sql -c "SELECT user_id,document_id,parent_document_id,position FROM public.document_nesting
        WHERE document_id='$global_child'"
}
global_agent_grant() {
    document_sql -c "SELECT e.can_write FROM public.share_effective_access e JOIN public.documents d USING (share_id)
        WHERE d.id='$1' AND e.agent_id=$2"
}

global_before=$(global_content)
global_private_v=$(sharing_version "$global_parent")
global_read=$(global_payload 1 "$global_private_v" 1)
test "$(global_status "$global_parent" "$global_read")" = 401
test "$(global_status "$global_parent" "$global_read" "${document_reader[@]}")" = 403
test "$(global_status "$global_parent" "$(global_payload 2 "$global_private_v" 1)" "${document_owner[@]}")" = 409
test "$(global_status "$global_parent" "$(global_payload 1 "$global_private_v" 3)" "${document_owner[@]}")" = 422
test "$(global_status "$global_parent" "$(global_payload 1 "$global_private_v" -1)" "${document_owner[@]}")" = 422
test "$(sharing_version "$global_parent")" = "$global_private_v"
test "$(document_status "${collection_auth[@]}" "$document_collection/$global_parent")" = 403
test "$(document_status "${document_reader[@]}" "$document_collection/$global_parent?agent_id=$document_agent")" = 403
global_reply=$(global_write "$global_parent" "$global_read")
[[ "$global_reply" == *'"global_access":1'* && "$global_reply" == *'"revision":1'* && "$global_reply" == *'"can_write":true'* ]]
global_public_v=$(sed -n 's/.*"lock_version":\([0-9][0-9]*\).*/\1/p' <<<"$global_reply")
test "$global_public_v" = "$((global_private_v+1))"
test "$(global_status "$global_parent" "$global_read" "${document_owner[@]}")" = 409
for global_doc in "$global_parent" "$global_child"; do
    [[ "$(document_http --fail "${collection_auth[@]}" "$document_collection/$global_doc")" == *'"can_write":false'* ]]
    [[ "$(document_http --fail "${document_reader[@]}" "$document_collection/$global_doc?agent_id=$document_agent")" == *'"can_write":false'* ]]
    test "$(global_agent_grant "$global_doc" "$document_agent")" = f
done

# Unlike re-saving the effective sharing panel, this route explicitly
# replaces the local global level even when an ancestor masks the change.
global_child_v=$(sharing_version "$global_child")
global_reply=$(global_write "$global_child" "$(global_payload 1 "$global_child_v" 1)")
[[ "$global_reply" == *'"global_access":1'* ]]
test "$(sharing_intent "$global_child")" = '1|0|0'
global_reply=$(global_write "$global_child" '{"expected_revision":1,"global_access":0}')
[[ "$global_reply" == *'"global_access":1'* ]]
test "$(sharing_intent "$global_child")" = '0|0|0'

# A future Agent must receive the public rule through normal provisioning,
# not just through membership in the pre-existing Agent collection.
global_title=$(document_sql -c "SELECT title_id FROM public.agents WHERE id=$document_agent")
global_agent_body="{\"user_id\":$reader_id,\"title_id\":$global_title,\"code\":\"synthetic-global-arrival\",\"first_name\":\"Synthetic\",\"last_name\":\"Global arrival\",\"agent_driver\":\"internal\"}"
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -d "$global_agent_body" "$document_origin/agents")" = 201
global_future=$(document_sql -c "SELECT id FROM public.agents WHERE code='synthetic-global-arrival'")
[[ "$global_future" =~ ^[0-9]+$ ]]
test "$(global_agent_grant "$global_parent" "$global_future")" = f
test "$(global_agent_grant "$global_child" "$global_future")" = f
[[ "$(document_http --fail "${document_reader[@]}" "$document_collection/$global_parent?agent_id=$global_future")" == *'"can_write":false'* ]]

# The direct global setting replaces a legacy owner-group level, not the
# explicit reader grant, as in the reference implementation.
document_sql -q -v doc="$global_parent" <<'SQL' >/dev/null
UPDATE public.share_configs c SET group_access=1 FROM public.documents d
WHERE d.id=:'doc' AND c.id=d.share_id;
UPDATE public.document_sharing_intents i SET group_access=1 FROM public.documents d
WHERE d.id=:'doc' AND i.share_id=d.share_id;
SQL
global_reply=$(global_write "$global_parent" "$(global_payload 1 "$global_public_v" 2)")
[[ "$global_reply" == *'"global_access":2'* ]]
test "$(sharing_intent "$global_parent")" = '2|0|1'
test "$(global_agent_grant "$global_parent" "$global_future")" = t
test "$(global_agent_grant "$global_child" "$global_future")" = t
[[ "$(document_http --fail "${collection_auth[@]}" "$document_collection/$global_parent")" == *'"can_write":true'* ]]
global_write_v=$(sed -n 's/.*"lock_version":\([0-9][0-9]*\).*/\1/p' <<<"$global_reply")
global_revoke=$(global_payload 1 "$global_write_v" 0)
test "$(global_status "$global_parent" "$global_revoke" "${collection_auth[@]}")" = 403
test "$(sharing_version "$global_parent")" = "$global_write_v"
global_race() {
    printf '%s\n' "$(global_status "$global_parent" "$global_revoke" "${document_owner[@]}")"
}
global_results=$( { global_race & global_race & wait; } | sort)
test "$global_results" = $'200\n409'
test "$(sharing_intent "$global_parent")" = '0|0|1'
for global_doc in "$global_parent" "$global_child"; do
    test "$(document_status "${collection_auth[@]}" "$document_collection/$global_doc")" = 403
    test "$(document_status "${document_reader[@]}" "$document_collection/$global_doc?agent_id=$global_future")" = 403
    test -z "$(global_agent_grant "$global_doc" "$global_future")"
done
test "$(grant_direct "$global_parent" user "$reader_id")" = f
[[ "$(document_http --fail "${document_reader[@]}" "$document_collection/$global_parent")" == *'"global_access":0'* &&
   "$(document_http --fail "${document_reader[@]}" "$document_collection/$global_parent")" == *'"can_write":false'* ]]
test "$(global_content)" = "$global_before"
echo 'Document global access passed for autosave, live humans and future Agents, inherited and direct policies, revocation and unchanged sources.'
