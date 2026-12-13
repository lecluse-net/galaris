# Transfer a source between personal trees without moving its placements.
ownership_old=$(owner_write -d '{"name":"Synthetic previous owner folder"}' "$document_collection/tags" | new_id)
ownership_new=$(reader_write -d '{"name":"Synthetic next owner folder"}' "$document_collection/tags" | new_id)
ownership_doc=$(sharing_new 'owner parent' text)
ownership_child=$(sharing_new 'owner child' data)
ownership_goal=$(sharing_new 'protected owner' text)
for ownership_id in "$ownership_old" "$ownership_new" "$ownership_doc" "$ownership_child" "$ownership_goal"; do
    [[ "$ownership_id" =~ ^[0-9a-f-]{36}$ ]]
done

ownership_payload() {
    printf '{"expected_revision":%s,"expected_lock_version":%s,"kind":"%s","id":%s%s}' "$1" "$2" "$3" "$4" "${5:-}"
}
ownership_status() {
    local id="$1" payload="$2"
    shift 2
    document_status "$@" "${document_json[@]}" -X PATCH -d "$payload" "$document_collection/$id/owner"
}
ownership_content() {
    document_sql -c "SELECT d.id,d.revision,d.content_hash,d.resource_id,d.metadata,
        (SELECT count(*) FROM public.document_revisions r WHERE r.document_id=d.id)
        FROM public.documents d WHERE id IN ('$ownership_doc','$ownership_child') ORDER BY id"
}
ownership_placements() {
    document_sql -c "SELECT tag_id,position FROM public.document_tag_assignments
        WHERE document_id='$ownership_doc' ORDER BY tag_id"
    document_sql -c "SELECT user_id,document_id,parent_document_id,position FROM public.document_nesting
        WHERE parent_document_id='$ownership_doc' ORDER BY user_id,document_id"
}
ownership_beneficiary() {
    document_sql -c "SELECT e.can_write FROM public.share_effective_access e JOIN public.documents d USING (share_id)
        WHERE d.id='$1' AND e.user_id=$collection_user"
}
ownership_row() {
    document_sql -c "SELECT owner_user_id,owner_agent_id,revision,lock_version,keywords
        FROM public.documents WHERE id='$1'"
}
ownership_recipient_write="[{\"kind\":\"user\",\"id\":$collection_user,\"can_write\":true}]"
ownership_recipient_read="[{\"kind\":\"user\",\"id\":$collection_user,\"can_write\":false}]"
collection_put "$ownership_old" "$(sharing_payload "$(collection_version "$ownership_old")" private false "$ownership_recipient_write")" >/dev/null
test "$(collection_status "$ownership_new" "$(sharing_payload "$(collection_version "$ownership_new")" private false "$ownership_recipient_read")" \
    "${document_reader[@]}")" = 200
test "$(owner_order document "$ownership_doc" ",\"parent_id\":\"$ownership_old\"")" = 204
test "$(owner_order document "$ownership_child" ",\"parent_document_id\":\"$ownership_doc\"")" = 204
grant_set "$ownership_doc" user "$reader_id" false >/dev/null
test "$(order_request document "$ownership_doc" ",\"parent_id\":\"$ownership_new\"" "${document_reader[@]}")" = 204
test "$(ownership_beneficiary "$ownership_doc")" = t
test "$(ownership_beneficiary "$ownership_child")" = t

ownership_before=$(ownership_row "$ownership_doc")
ownership_sources=$(ownership_content)
ownership_places=$(ownership_placements)
ownership_v=$(sharing_version "$ownership_doc")
ownership_request=$(ownership_payload 1 "$ownership_v" user "$reader_id" ',"keywords":["  Transféré  ","transféré","routeownerkey"]')
test "$(ownership_status "$ownership_doc" "$ownership_request")" = 401
test "$(ownership_status "$ownership_doc" "$ownership_request" "${document_reader[@]}")" = 403
test "$(ownership_status "$ownership_doc" "$(ownership_payload 1 "$ownership_v" user "$collection_user")" \
    "${collection_auth[@]}")" = 403
test "$(ownership_status "$ownership_doc" "$(ownership_payload 2 "$ownership_v" user "$reader_id")" "${document_owner[@]}")" = 409
test "$(ownership_status "$ownership_doc" "$(ownership_payload 1 "$ownership_v" agent 2147483647)" "${document_owner[@]}")" = 404
test "$(ownership_status "$ownership_doc" "$(ownership_payload 1 "$ownership_v" user 2147483647)" "${document_owner[@]}")" = 422
test "$(ownership_status "$ownership_doc" "{\"expected_revision\":1,\"kind\":\"user\",\"id\":$reader_id,\"keywords\":[]}" \
    "${document_owner[@]}")" = 422
test "$(ownership_row "$ownership_doc")" = "$ownership_before"

# Fail the effective owner projection after the owner row and intent are
# rewritten. The old owner, grant and version must all survive rollback.
document_sql -q -v doc="$ownership_doc" -v reader="$reader_id" <<'SQL' >/dev/null
CREATE FUNCTION public.reject_synthetic_ownership_projection() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'synthetic ownership projection failure';
END;
$$;
SELECT share_id AS tested_share FROM public.documents WHERE id=:'doc' \gset
CREATE TRIGGER reject_synthetic_ownership_projection BEFORE UPDATE OF can_write ON public.share_effective_access
FOR EACH ROW WHEN (NEW.share_id=:'tested_share' AND NEW.user_id=:'reader' AND NEW.can_write)
EXECUTE FUNCTION public.reject_synthetic_ownership_projection();
SQL
test "$(ownership_status "$ownership_doc" "$ownership_request" "${document_owner[@]}")" = 500
test "$(ownership_row "$ownership_doc")" = "$ownership_before"
test "$(grant_direct "$ownership_doc" user "$reader_id")" = f
test "$(ownership_beneficiary "$ownership_doc")" = t
document_sql -q <<'SQL' >/dev/null
DROP TRIGGER reject_synthetic_ownership_projection ON public.share_effective_access;
DROP FUNCTION public.reject_synthetic_ownership_projection();
SQL

ownership_reply=$(owner_write -X PATCH -d "$ownership_request" "$document_collection/$ownership_doc/owner")
[[ "$ownership_reply" == *'"owner_user_id":'"$reader_id"* && "$ownership_reply" == *'"keywords":["Transféré","routeownerkey"]'* &&
   "$ownership_reply" == *'"can_write":true'* ]]
test "$(grant_direct "$ownership_doc" user "$owner_id")" = t
test -z "$(grant_direct "$ownership_doc" user "$reader_id")"
test "$(document_sql -c "SELECT count(*) FROM public.share_grants g JOIN public.documents d USING (share_id)
    WHERE d.id='$ownership_doc' AND g.user_id=$reader_id")" = 0
test "$(ownership_beneficiary "$ownership_doc")" = f
test "$(ownership_beneficiary "$ownership_child")" = t
[[ "$(document_http --fail "${collection_auth[@]}" "$document_collection/$ownership_doc")" == *'"can_write":false'* ]]
[[ "$(document_http --fail "${collection_auth[@]}" "$document_collection/$ownership_child")" == *'"can_write":true'* ]]
[[ "$(reader_write -d "{\"query\":\"routeownerkey\",\"document_ids\":[\"$ownership_doc\"]}" \
    "$document_collection/library")" == *"$ownership_doc"* ]]
test "$(ownership_status "$ownership_doc" "$ownership_request" "${document_owner[@]}")" = 409

# The next owner cannot assign other humans without the assignment privilege.
ownership_v=$(sharing_version "$ownership_doc")
test "$(ownership_status "$ownership_doc" "$(ownership_payload 1 "$ownership_v" user "$collection_user")" \
    "${document_reader[@]}")" = 403
test "$(ownership_status "$ownership_doc" "$(ownership_payload 1 "$ownership_v" user "$reader_id")" \
    "${document_reader[@]}")" = 200
test "$(sharing_version "$ownership_doc")" = "$ownership_v"

# Transfer to a managed Agent, then transfer back while acting solely
# through that Agent. Both editing identities keep the appropriate write.
test "$(grant_status "$ownership_doc" "$(grant_payload "$ownership_v" agent "$document_agent" false)" \
    "${document_reader[@]}")" = 200
ownership_v=$(sharing_version "$ownership_doc")
ownership_reply=$(reader_write -X PATCH -d "$(ownership_payload 1 "$ownership_v" agent "$document_agent")" \
    "$document_collection/$ownership_doc/owner")
[[ "$ownership_reply" == *'"owner_agent_id":'"$document_agent"* && "$ownership_reply" == *'"owner_user_id":null'* ]]
test -z "$(grant_direct "$ownership_doc" agent "$document_agent")"
test "$(grant_direct "$ownership_doc" user "$reader_id")" = t
test "$(grant_status "$ownership_doc" "$(grant_payload "$(sharing_version "$ownership_doc")" user "$reader_id" null)" \
    "${document_reader[@]}")" = 200
test -z "$(sharing_reader_grant "$ownership_doc")"
ownership_reply=$(reader_write -X PATCH -d "$(ownership_payload 1 "$(sharing_version "$ownership_doc")" user "$reader_id")" \
    "$document_collection/$ownership_doc/owner")
[[ "$ownership_reply" == *'"owner_user_id":'"$reader_id"* && "$ownership_reply" == *'"can_write":true'* ]]
test "$(grant_direct "$ownership_doc" agent "$document_agent")" = t
test "$(grant_direct "$ownership_doc" user "$owner_id")" = t
test "$(ownership_placements)" = "$ownership_places"
test "$(ownership_content)" = "$ownership_sources"

document_sql -q -c "UPDATE public.documents SET metadata=jsonb_build_object(
    'goal_document_kind','tracking','goal_id',gen_random_uuid()) WHERE id='$ownership_goal'" >/dev/null
ownership_before=$(ownership_row "$ownership_goal")
test "$(ownership_status "$ownership_goal" "$(ownership_payload 1 "$(sharing_version "$ownership_goal")" user "$reader_id")" \
    "${document_owner[@]}")" = 403
test "$(ownership_row "$ownership_goal")" = "$ownership_before"
echo 'Document ownership passed for human and Agent transfers, live scope, inherited grants, rollback, protected Goal documents and unchanged versions of content.'
