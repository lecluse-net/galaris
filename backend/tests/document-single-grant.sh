# An individual grant acts on direct intent, including when its effect is masked.
grant_parent=$(sharing_new 'grant parent' text)
grant_child=$(sharing_new 'grant child' data)
grant_public=$(sharing_new 'grant public map' mindmap)
grant_team=$(document_sql -q -c "INSERT INTO public.agent_groups(name)
    VALUES('Synthetic unaffected grant team') RETURNING id")
for grant_document in "$grant_parent" "$grant_child" "$grant_public"; do
    [[ "$grant_document" =~ ^[0-9a-f-]{36}$ ]]
done
[[ "$grant_team" =~ ^[0-9]+$ ]]

grant_payload() {
    printf '{"expected_lock_version":%s,"kind":"%s","id":%s,"can_write":%s}' "$1" "$2" "$3" "$4"
}
grant_status() {
    local id="$1" payload="$2"
    shift 2
    document_status "$@" "${document_json[@]}" -X PUT -d "$payload" "$document_collection/$id/sharing"
}
grant_set() {
    local id="$1"
    owner_write -X PUT -d "$(grant_payload "$(sharing_version "$id")" "$2" "$3" "$4")" \
        "$document_collection/$id/sharing"
}
grant_direct() {
    document_sql -c "SELECT g.can_write FROM public.document_sharing_intents i
        JOIN public.documents d USING (share_id)
        CROSS JOIN LATERAL jsonb_to_recordset(i.grants) AS g(kind text,id integer,can_write boolean)
        WHERE d.id='$1' AND g.kind='$2' AND g.id=$3"
}
grant_related_rows() {
    document_sql -c "SELECT g.id,g.can_write FROM public.share_grants g JOIN public.documents d
        ON d.share_id=g.share_id WHERE d.id='$grant_child' AND (g.agent_id=$document_agent OR g.team_id=$grant_team)
        ORDER BY g.id"
}
grant_content() {
    document_sql -c "SELECT d.id,d.revision,d.content_hash,d.resource_id,d.metadata,
        (SELECT count(*) FROM document_revisions r WHERE r.document_id=d.id)
        FROM documents d WHERE d.id IN ('$grant_parent','$grant_child','$grant_public') ORDER BY d.id"
}

grant_content_before=$(grant_content)
test "$(owner_order document "$grant_child" ",\"parent_document_id\":\"$grant_parent\"")" = 204
grant_v=$(sharing_version "$grant_parent")
grant_body=$(grant_payload "$grant_v" user "$reader_id" true)
test "$(grant_status "$grant_parent" "$grant_body")" = 401
test "$(grant_status "$grant_parent" "{\"expected_lock_version\":$grant_v,\"kind\":\"user\",\"id\":$reader_id}" \
    "${document_owner[@]}")" = 422
test "$(grant_status "$grant_parent" "$(grant_payload "$grant_v" user 2147483647 true)" "${document_owner[@]}")" = 404
test "$(grant_status "$grant_parent" "$(grant_payload "$grant_v" user "$owner_id" true)" "${document_owner[@]}")" = 404
test "$(sharing_version "$grant_parent")" = "$grant_v"
test "$(document_status "${document_reader[@]}" "$document_collection/$grant_child")" = 403
grant_set "$grant_parent" user "$reader_id" true >/dev/null
test "$(grant_status "$grant_parent" "$grant_body" "${document_owner[@]}")" = 409
test "$(grant_direct "$grant_parent" user "$reader_id")" = t
test "$(sharing_reader_grant "$grant_child")" = t
[[ "$(document_http --fail "${document_reader[@]}" "$document_collection/$grant_child")" == *'"can_write":true'* ]]
grant_v=$(sharing_version "$grant_child")
test "$(grant_status "$grant_child" "$(grant_payload "$grant_v" user "$reader_id" null)" \
    "${document_reader[@]}")" = 403
test "$(sharing_version "$grant_child")" = "$grant_v"

grant_set "$grant_child" user "$reader_id" null >/dev/null
test -z "$(grant_direct "$grant_child" user "$reader_id")"
test "$(sharing_reader_grant "$grant_child")" = t
grant_set "$grant_child" user "$reader_id" false >/dev/null
test "$(grant_direct "$grant_child" user "$reader_id")" = f
test "$(sharing_reader_grant "$grant_child")" = t

grant_set "$grant_child" agent "$document_agent" true >/dev/null
grant_state=$(grant_set "$grant_child" team "$grant_team" false)
[[ "$grant_state" == *'"level":"groups"'* ]]
test "$grant_state" = "$(owner_write "$document_collection/$grant_child/sharing")"
test "$(grant_direct "$grant_child" agent "$document_agent")" = t
test "$(grant_direct "$grant_child" team "$grant_team")" = f
grant_others=$(grant_related_rows)
test "$(wc -l <<<"$grant_others")" = 2
grant_set "$grant_parent" user "$reader_id" null >/dev/null
test "$(document_status "${document_reader[@]}" "$document_collection/$grant_parent")" = 403
test "$(sharing_reader_grant "$grant_child")" = f
[[ "$(document_http --fail "${document_reader[@]}" "$document_collection/$grant_child")" == *'"can_write":false'* ]]
[[ "$(document_http --fail "${document_reader[@]}" "$document_collection/$grant_child?agent_id=$document_agent")" == *'"can_write":true'* ]]

grant_v=$(sharing_version "$grant_child")
grant_race() {
    printf '%s\n' "$(grant_status "$grant_child" "$(grant_payload "$grant_v" user "$reader_id" "$1")" "${document_owner[@]}")"
}
grant_outcomes=$( { grant_race true & grant_race null & wait; } | sort)
test "$grant_outcomes" = $'200\n409'
test "$(sharing_version "$grant_child")" = "$((grant_v+1))"
grant_set "$grant_child" user "$reader_id" null >/dev/null
test -z "$(sharing_reader_grant "$grant_child")"
test "$(grant_related_rows)" = "$grant_others"
grant_set "$grant_child" agent "$document_agent" null >/dev/null
test "$(document_status "${document_reader[@]}" "$document_collection/$grant_child")" = 403
test "$(grant_direct "$grant_child" team "$grant_team")" = f

# Public and legacy owner-group levels are independent of single-grant edits.
sharing_v=$(sharing_version "$grant_public")
owner_sharing_level "$grant_public" "$(sharing_payload "$sharing_v" public false '[]')" >/dev/null
document_sql -q -v doc="$grant_public" <<'SQL' >/dev/null
UPDATE public.share_configs c SET group_access=1 FROM public.documents d
WHERE d.id=:'doc' AND c.id=d.share_id;
UPDATE public.document_sharing_intents i SET group_access=1 FROM public.documents d
WHERE d.id=:'doc' AND i.share_id=d.share_id;
SQL
grant_state=$(grant_set "$grant_public" user "$reader_id" true)
[[ "$grant_state" == *'"level":"public","can_write":false'* ]]
test "$(sharing_reader_grant "$grant_public")" = t
grant_set "$grant_public" user "$reader_id" null >/dev/null
test "$(sharing_reader_grant "$grant_public")" = f
test "$(sharing_intent "$grant_public")" = '1|1|0'
test "$(grant_content)" = "$grant_content_before"
echo 'Document single grant passed for User, Agent and Team, required nullable field, inherited rights, unrelated grants, conflicts and unchanged sharing levels.'
