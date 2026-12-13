# Revoke a direct right without revoking a right inherited from the parent.
revoke_collaborator() {
    local id="$1" agent="$2" query="$3"
    shift 3
    document_status "$@" -X DELETE "$(collab_url "$id" "$agent")$query"
}

revoke_before=$(collab_content)
revoke_other_before=$(collab_other_grants)
revoke_parent_v=$(sharing_version "$collab_parent")
revoke_child_v=$(sharing_version "$collab_child")
revoke_child_query="?expected_lock_version=$revoke_child_v"
test "$(revoke_collaborator "$collab_child" "$document_agent" "$revoke_child_query")" = 401
test "$(revoke_collaborator "$collab_child" "$document_agent" "$revoke_child_query" "${collection_auth[@]}")" = 403
test "$(revoke_collaborator "$collab_child" "$collab_foreign" "$revoke_child_query" "${document_reader[@]}")" = 404
test "$(revoke_collaborator "$collab_child" "$document_agent" '?expected_lock_version=0' "${document_reader[@]}")" = 422
test "$(revoke_collaborator "$collab_child" "$document_agent" '?expected_lock_version=invalid' "${document_reader[@]}")" = 422
test "$(revoke_collaborator "$collab_child" "$document_agent" "$revoke_child_query" "${document_reader[@]}")" = 200
test "$(sharing_version "$collab_child")" = "$revoke_child_v"
test "$(global_agent_grant "$collab_child" "$document_agent")" = f
test -z "$(grant_direct "$collab_child" agent "$document_agent")"

# Give the child its own write grant. Removing it must reveal the inherited
# read level while leaving the source and grants of its parent untouched.
test "$(collab_status "$collab_child" "$document_agent" "$(collab_payload true "$revoke_child_v")" \
    "${document_reader[@]}")" = 200
test "$(global_agent_grant "$collab_child" "$document_agent")" = t
test "$(revoke_collaborator "$collab_child" "$document_agent" "$revoke_child_query" "${document_reader[@]}")" = 409
test "$(grant_direct "$collab_child" agent "$document_agent")" = t
revoke_child_v=$(sharing_version "$collab_child")
revoke_child_query="?expected_lock_version=$revoke_child_v"
revoke_reply=$(reader_write -X DELETE "$(collab_url "$collab_child" "$document_agent")$revoke_child_query")
[[ "$revoke_reply" == *'"id":"'"$collab_child"'"'* && "$revoke_reply" == *'"agent_id":'"$document_agent"* &&
   "$revoke_reply" == *'"revision":1'* ]]
test "$(sharing_version "$collab_child")" = "$((revoke_child_v+1))"
test -z "$(grant_direct "$collab_child" agent "$document_agent")"
test "$(global_agent_grant "$collab_child" "$document_agent")" = f
[[ "$(document_http --fail "${document_reader[@]}" "$document_collection/$collab_child?agent_id=$document_agent")" == *'"can_write":false'* ]]
test "$(grant_direct "$collab_parent" agent "$document_agent")" = f
test "$(sharing_version "$collab_parent")" = "$revoke_parent_v"
test "$(revoke_collaborator "$collab_child" "$document_agent" '' "${document_reader[@]}")" = 200
test "$(sharing_version "$collab_child")" = "$((revoke_child_v+1))"

# One revocation consumes the version and the other sees the new version.
revoke_parent_query="?expected_lock_version=$revoke_parent_v"
revoke_race() {
    printf '%s\n' "$(revoke_collaborator "$collab_parent" "$document_agent" "$revoke_parent_query" "${document_reader[@]}")"
}
revoke_outcomes=$( { revoke_race & revoke_race & wait; } | sort)
test "$revoke_outcomes" = $'200\n409'
for revoke_doc in "$collab_parent" "$collab_child"; do
    test "$(document_status "${document_reader[@]}" "$document_collection/$revoke_doc?agent_id=$document_agent")" = 403
    test -z "$(global_agent_grant "$revoke_doc" "$document_agent")"
    test "$(global_agent_grant "$revoke_doc" "$global_future")" = f
done
test "$(collab_other_grants)" = "$revoke_other_before"
test "$(collab_content)" = "$revoke_before"

# Implicit ownership is not a direct collaborator grant and is never removed.
revoke_owned_v=$(sharing_version "$collab_agent_owned")
test "$(revoke_collaborator "$collab_agent_owned" "$document_agent" "?expected_lock_version=$revoke_owned_v" \
    "${document_reader[@]}")" = 200
test "$(sharing_version "$collab_agent_owned")" = "$revoke_owned_v"
test "$(global_agent_grant "$collab_agent_owned" "$document_agent")" = t

# An administrator acting only through a collaborator can remove that right
# but must not receive the now-inaccessible public Document in the response.
revoke_self=$(reader_write -d "{\"owner_kind\":\"user\",\"owner_id\":$reader_id,\"title\":\"Synthetic revoke acting collaborator\"}" \
    "$document_collection" | new_id)
[[ "$revoke_self" =~ ^[0-9a-f-]{36}$ ]]
test "$(grant_status "$revoke_self" "$(grant_payload "$(sharing_version "$revoke_self")" agent "$collab_foreign" true)" \
    "${document_reader[@]}")" = 200
test "$(document_status "${document_owner[@]}" "$document_collection/$revoke_self?agent_id=$collab_foreign")" = 200
revoke_self_v=$(sharing_version "$revoke_self")
test "$(revoke_collaborator "$revoke_self" "$collab_foreign" "?expected_lock_version=$revoke_self_v" "${document_owner[@]}")" = 404
test "$(sharing_version "$revoke_self")" = "$((revoke_self_v+1))"
test -z "$(grant_direct "$revoke_self" agent "$collab_foreign")"
test "$(document_status "${document_owner[@]}" "$document_collection/$revoke_self")" = 403
echo 'Document collaborator DELETE passed for direct and inherited rights, revocation from descendants, stable retries, version races and safe self-revocation.'
