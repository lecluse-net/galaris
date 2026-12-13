# Use the same effective payload sent by the sharing panel and reopen it.
sharing_new() {
    new_document "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Synthetic sharing $1\",\"document_format\":\"$2\"}" | new_id
}
sharing_parent=$(sharing_new parent text)
sharing_child=$(sharing_new inherited data)
sharing_direct=$(sharing_new weaker text)
sharing_mind=$(sharing_new map mindmap)
for sharing_id in "$sharing_parent" "$sharing_child" "$sharing_direct" "$sharing_mind"; do
    [[ "$sharing_id" =~ ^[0-9a-f-]{36}$ ]]
done

sharing_version() {
    document_sql -c "SELECT lock_version FROM documents WHERE id='$1'"
}
sharing_payload() {
    printf '{"expected_lock_version":%s,"level":"%s","can_write":%s,"grants":%s}' "$1" "$2" "$3" "$4"
}
sharing_status() {
    local id="$1" payload="$2"
    shift 2
    document_status "$@" "${document_json[@]}" -X PUT -d "$payload" "$document_collection/$id/sharing-level"
}
owner_sharing_level() {
    owner_write -X PUT -d "$2" "$document_collection/$1/sharing-level"
}
sharing_intent() {
    document_sql -c "SELECT i.global_access,i.group_access,jsonb_array_length(i.grants)
        FROM document_sharing_intents i JOIN documents d USING (share_id) WHERE d.id='$1'"
}
sharing_reader_grant() {
    document_sql -c "SELECT can_write FROM share_effective_access e JOIN documents d USING (share_id)
        WHERE d.id='$1' AND e.user_id=$reader_id"
}
sharing_content() {
    document_sql -c "SELECT d.id,d.revision,d.content_hash,d.resource_id,d.keywords,d.metadata,
        (SELECT count(*) FROM document_revisions r WHERE r.document_id=d.id)
        FROM documents d WHERE d.id IN ('$sharing_parent','$sharing_child','$sharing_direct','$sharing_mind') ORDER BY d.id"
}

sharing_before=$(sharing_content)
reader_read="[{\"kind\":\"user\",\"id\":$reader_id,\"can_write\":false}]"
reader_write_grant="[{\"kind\":\"user\",\"id\":$reader_id,\"can_write\":true}]"
sharing_v=$(sharing_version "$sharing_direct")
sharing_body=$(sharing_payload "$sharing_v" private false "$reader_read")
test "$(sharing_status "$sharing_direct" "$sharing_body")" = 401
test "$(sharing_status "$sharing_direct" "$(sharing_payload "$sharing_v" private false \
    '[{"kind":"user","id":2147483647,"can_write":false}]')" "${document_owner[@]}")" = 404
test "$(sharing_status "$sharing_direct" "$(sharing_payload "$sharing_v" private false \
    "[{\"kind\":\"user\",\"id\":$reader_id},{\"kind\":\"user\",\"id\":$reader_id}]")" "${document_owner[@]}")" = 422
test "$(sharing_version "$sharing_direct")" = "$sharing_v"
test "$(document_status "${document_reader[@]}" "$document_collection/$sharing_direct")" = 403
sharing_state=$(owner_sharing_level "$sharing_direct" "$sharing_body")
[[ "$sharing_state" == *'"can_manage":true'*'"grants":[{'*'"level":"private"'* ]]
test "$(sharing_reader_grant "$sharing_direct")" = f
test "$(sharing_status "$sharing_direct" "$sharing_body" "${document_owner[@]}")" = 409

for sharing_id in "$sharing_child" "$sharing_direct"; do
    test "$(owner_order document "$sharing_id" ",\"parent_document_id\":\"$sharing_parent\"")" = 204
done
sharing_v=$(sharing_version "$sharing_parent")
sharing_state=$(owner_sharing_level "$sharing_parent" "$(sharing_payload "$sharing_v" public false "$reader_write_grant")")
[[ "$sharing_state" == *'"level":"public","can_write":false'* ]]
for sharing_id in "$sharing_child" "$sharing_direct"; do
    [[ "$(document_http --fail "${document_reader[@]}" "$document_collection/$sharing_id")" == *'"can_write":true'* ]]
    test "$(sharing_reader_grant "$sharing_id")" = t
done

# Give this actor the edit privilege so the denial exercises management
# authorization, not just the route's coarse privilege.
document_sql -q <<'SQL' >/dev/null
INSERT INTO public.role_privileges(role_id,privilege_id)
SELECT r.id,p.id FROM public.roles r CROSS JOIN public.privileges p
WHERE r.code='synthetic-document-reader' AND p.code='DOCUMENT_EDIT'
ON CONFLICT DO NOTHING;
SQL
sharing_v=$(sharing_version "$sharing_child")
sharing_body=$(sharing_payload "$sharing_v" public false "$reader_write_grant")
test "$(sharing_status "$sharing_child" "$sharing_body" "${document_reader[@]}")" = 403
test "$(sharing_version "$sharing_child")" = "$sharing_v"

# Persisting the effective public/read and explicit inherited write shown by
# the editor must not turn them into direct grants on either child.
for sharing_id in "$sharing_child" "$sharing_direct"; do
    sharing_v=$(sharing_version "$sharing_id")
    sharing_body=$(sharing_payload "$sharing_v" public false "$reader_write_grant")
    sharing_state=$(owner_sharing_level "$sharing_id" "$sharing_body")
    [[ "$sharing_state" == *'"level":"public","can_write":false'* ]]
    test "$(sharing_version "$sharing_id")" = "$((sharing_v+1))"
    [[ "$(owner_write "$document_collection/$sharing_id/sharing")" == "$sharing_state" ]]
done
test "$(sharing_intent "$sharing_child")" = '0|0|0'
test "$(sharing_intent "$sharing_direct")" = '0|0|1'

sharing_v=$(sharing_version "$sharing_parent")
sharing_body=$(sharing_payload "$sharing_v" private false '[]')
sharing_race=$(
    (printf '%s\n' "$(sharing_status "$sharing_parent" "$sharing_body" "${document_owner[@]}")") &
    (printf '%s\n' "$(sharing_status "$sharing_parent" "$sharing_body" "${document_owner[@]}")") &
    wait
)
test "$(sort <<<"$sharing_race")" = $'200\n409'
for sharing_id in "$sharing_parent" "$sharing_child"; do
    test "$(document_status "${document_reader[@]}" "$document_collection/$sharing_id")" = 403
    test -z "$(sharing_reader_grant "$sharing_id")"
done
[[ "$(document_http --fail "${document_reader[@]}" "$document_collection/$sharing_direct")" == *'"can_write":false'* ]]
test "$(sharing_reader_grant "$sharing_direct")" = f

# A standalone format can use a direct team policy, without creating
# placement-based inheritance for that format.
sharing_team=$(document_sql -q -c "INSERT INTO public.agent_groups(name)
    VALUES('Synthetic sharing route team') RETURNING id")
[[ "$sharing_team" =~ ^[0-9]+$ ]]
document_sql -q -c "INSERT INTO public.team_users(team_id,user_id) VALUES($sharing_team,$reader_id)" >/dev/null
sharing_v=$(sharing_version "$sharing_mind")
sharing_team_grant="[{\"kind\":\"team\",\"id\":$sharing_team,\"can_write\":false}]"
sharing_state=$(owner_sharing_level "$sharing_mind" "$(sharing_payload "$sharing_v" groups false "$sharing_team_grant")")
[[ "$sharing_state" == *'"level":"groups"'* ]]
[[ "$(document_http --fail "${document_reader[@]}" "$document_collection/$sharing_mind")" == *'"can_write":false'* ]]
test "$(sharing_reader_grant "$sharing_mind")" = f
sharing_v=$(sharing_version "$sharing_mind")
sharing_state=$(owner_sharing_level "$sharing_mind" "$(sharing_payload "$sharing_v" private false '[]')")
[[ "$sharing_state" == *'"grants":[]'*'"level":"private"'* ]]
test "$(document_status "${document_reader[@]}" "$document_collection/$sharing_mind")" = 403
test "$(sharing_content)" = "$sharing_before"

# An Agent's manager can edit the Agent's sharing with DOCUMENT_EDIT,
# without needing the document administrator privilege.
sharing_managed=$(reader_write -d "{\"owner_kind\":\"agent\",\"owner_id\":$document_agent,\"actor_agent_id\":$document_agent,\"title\":\"Synthetic managed sharing\"}" "$document_collection" | new_id)
[[ "$sharing_managed" =~ ^[0-9a-f-]{36}$ ]]
sharing_v=$(sharing_version "$sharing_managed")
sharing_state=$(reader_write -X PUT -d "$(sharing_payload "$sharing_v" public true '[]')" \
    "$document_collection/$sharing_managed/sharing-level")
[[ "$sharing_state" == *'"level":"public","can_write":true'* ]]
document_sql -q -c "UPDATE documents SET read_only=true WHERE id='$sharing_managed'" >/dev/null
test "$(sharing_status "$sharing_managed" "$(sharing_payload "$(sharing_version "$sharing_managed")" private false '[]')" \
    "${document_reader[@]}")" = 403
echo 'Document sharing level passed for direct and inherited ACLs, revocation from descendants, masked writes, team grants, conflicts and unchanged content.'
