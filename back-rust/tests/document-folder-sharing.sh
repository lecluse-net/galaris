# Share a personal branch, including an owned descendant under a received document.
collection_root=$(owner_write -d '{"name":"Synthetic shareable collection"}' "$document_collection/tags" | new_id)
collection_sub=$(owner_write -d "{\"name\":\"Synthetic collection subfolder\",\"parent_id\":\"$collection_root\"}" \
    "$document_collection/tags" | new_id)
collection_other=$(owner_write -d '{"name":"Synthetic unaffected collection"}' "$document_collection/tags" | new_id)
collection_plain=$(sharing_new 'collection direct' text)
collection_deep=$(sharing_new 'collection nested' data)
collection_unrelated=$(sharing_new 'collection unrelated' text)

# A third account owns the received document and shares it only with the
# collection owner, not the reader who will receive the collection.
collection_user_json='{"email":"document-collection-other@example.com","password":"Synthetic!Collection694"}'
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -d "$collection_user_json" \
    "$document_origin/auth/users")" = 201
collection_user=$(document_sql -q <<'SQL'
INSERT INTO public.assignments(user_id,role_id,is_default)
SELECT u.id,r.id,true FROM public.users u CROSS JOIN public.roles r
WHERE u.email='document-collection-other@example.com' AND r.code='synthetic-document-reader'
RETURNING user_id;
SQL
)
[[ "$collection_user" =~ ^[0-9]+$ ]]
collection_token=$(document_http --fail "${document_json[@]}" -d "$collection_user_json" \
    "$document_origin/auth/login-json" | document_token)
test -n "$collection_token"
collection_auth=(-H "Authorization: Bearer $collection_token")
collection_foreign=$(document_http --fail "${collection_auth[@]}" "${document_json[@]}" \
    -d "{\"owner_kind\":\"user\",\"owner_id\":$collection_user,\"title\":\"Synthetic collection received\"}" \
    "$document_collection" | new_id)
for collection_id in "$collection_root" "$collection_sub" "$collection_other" "$collection_plain" \
    "$collection_deep" "$collection_unrelated" "$collection_foreign"; do
    [[ "$collection_id" =~ ^[0-9a-f-]{36}$ ]]
done
test "$(grant_status "$collection_foreign" "$(grant_payload "$(sharing_version "$collection_foreign")" user "$owner_id" false)" \
    "${collection_auth[@]}")" = 200
test "$(owner_order document "$collection_foreign" ",\"parent_id\":\"$collection_sub\"")" = 204
test "$(owner_order document "$collection_deep" ",\"parent_document_id\":\"$collection_foreign\"")" = 204
test "$(owner_order document "$collection_plain" ",\"parent_id\":\"$collection_sub\"")" = 204
test "$(owner_order document "$collection_unrelated" ",\"parent_id\":\"$collection_other\"")" = 204
grant_set "$collection_plain" user "$reader_id" false >/dev/null

collection_version() {
    document_sql -c "SELECT lock_version FROM public.document_tags WHERE id='$1'"
}
collection_status() {
    local id="$1" body="$2"
    shift 2
    document_status "$@" "${document_json[@]}" -X PUT -d "$body" "$document_collection/tags/$id/sharing"
}
collection_put() {
    owner_write -X PUT -d "$2" "$document_collection/tags/$1/sharing"
}
collection_policies() {
    document_sql -c "SELECT t.id,t.lock_version,s.revision,s.global_access,s.group_access,i.grants,
        (SELECT jsonb_agg(g.user_id ORDER BY g.user_id) FROM public.share_grants g WHERE g.share_id=t.share_id)
        FROM public.document_tags t JOIN public.share_configs s ON s.id=t.share_id
        LEFT JOIN public.document_sharing_intents i ON i.share_id=t.share_id
        WHERE t.id IN ('$collection_root','$collection_sub','$collection_other') ORDER BY t.id"
    document_sql -c "SELECT d.id,d.lock_version,d.visibility,s.revision,s.global_access,
        (SELECT e.can_write FROM public.share_effective_access e WHERE e.share_id=d.share_id AND e.user_id=$reader_id)
        FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
        WHERE d.id IN ('$collection_plain','$collection_deep','$collection_foreign','$collection_unrelated') ORDER BY d.id"
}
collection_content() {
    document_sql -c "SELECT d.id,d.revision,d.content_hash,d.resource_id,d.metadata,
        (SELECT count(*) FROM public.document_revisions r WHERE r.document_id=d.id)
        FROM public.documents d WHERE d.id IN ('$collection_plain','$collection_deep','$collection_foreign','$collection_unrelated')
        ORDER BY d.id"
}
collection_isolation() {
    document_sql -c "SELECT id,lock_version,updated_at,visibility,share_id FROM public.documents
        WHERE id IN ('$collection_foreign','$collection_unrelated') ORDER BY id"
    document_sql -c "SELECT id,lock_version,updated_at,share_id FROM public.document_tags WHERE id='$collection_other'"
}

collection_content_before=$(collection_content)
collection_isolation_before=$(collection_isolation)
collection_before=$(collection_policies)
collection_up=$(sharing_payload "$(collection_version "$collection_root")" private false "$reader_write_grant")
test "$(collection_status "$collection_root" "$collection_up")" = 401
test "$(collection_status "$collection_root" "$collection_up" "${document_reader[@]}")" = 404
test "$(collection_status "$collection_root" '{"expected_lock_version":0,"level":"private","grants":[]}' \
    "${document_owner[@]}")" = 422
test "$(collection_status "$collection_root" "$(sharing_payload "$(collection_version "$collection_root")" private false \
    '[{"kind":"user","id":2147483647,"can_write":false}]')" "${document_owner[@]}")" = 404
test "$(collection_policies)" = "$collection_before"

# A failure after the folder intent was written must roll back both the
# folder and its descendants. Keep the same version usable after the retry.
document_sql -q -v id="$collection_deep" <<'SQL' >/dev/null
CREATE FUNCTION public.reject_synthetic_folder_projection() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'synthetic descendant sharing failure';
END;
$$;
CREATE TRIGGER reject_synthetic_folder_projection BEFORE UPDATE OF visibility ON public.documents
FOR EACH ROW WHEN (OLD.id=:'id') EXECUTE FUNCTION public.reject_synthetic_folder_projection();
SQL
test "$(collection_status "$collection_root" "$collection_up" "${document_owner[@]}")" = 500
test "$(collection_policies)" = "$collection_before"
test "$(document_status "${document_reader[@]}" "$document_collection/$collection_deep")" = 403
document_sql -q <<'SQL' >/dev/null
DROP TRIGGER reject_synthetic_folder_projection ON public.documents;
DROP FUNCTION public.reject_synthetic_folder_projection();
SQL

collection_state=$(collection_put "$collection_root" "$collection_up")
[[ "$collection_state" == *'"can_manage":true'*'"grants":[{'* ]]
test "$collection_state" = "$(owner_write "$document_collection/tags/$collection_root/sharing")"
test "$(collection_status "$collection_root" "$collection_up" "${document_owner[@]}")" = 409
test "$(collection_status "$collection_root" "$collection_up" "${document_reader[@]}")" = 404
test "$(document_status "${document_reader[@]}" "$document_collection/tags/$collection_root/sharing")" = 404
for collection_id in "$collection_plain" "$collection_deep"; do
    test "$(sharing_reader_grant "$collection_id")" = t
    [[ "$(document_http --fail "${document_reader[@]}" "$document_collection/$collection_id")" == *'"can_write":true'* ]]
done
for collection_id in "$collection_foreign" "$collection_unrelated"; do
    test "$(document_status "${document_reader[@]}" "$document_collection/$collection_id")" = 403
done
test "$(collection_isolation)" = "$collection_isolation_before"

# Re-saving an inherited subfolder grant must not convert it to direct intent.
collection_sub_v=$(collection_version "$collection_sub")
collection_sub_state=$(collection_put "$collection_sub" "$(sharing_payload "$collection_sub_v" private false "$reader_write_grant")")
[[ "$collection_sub_state" == *'"grants":[{'* ]]
test "$(collection_version "$collection_sub")" = "$((collection_sub_v+1))"
test "$(document_sql -c "SELECT jsonb_array_length(i.grants) FROM public.document_sharing_intents i
    JOIN public.document_tags t USING (share_id) WHERE t.id='$collection_sub'")" = 0

collection_root_v=$(collection_version "$collection_root")
collection_down=$(sharing_payload "$collection_root_v" private false '[]')
collection_race() {
    printf '%s\n' "$(collection_status "$collection_root" "$collection_down" "${document_owner[@]}")"
}
collection_results=$( { collection_race & collection_race & wait; } | sort)
test "$collection_results" = $'200\n409'
test "$(collection_version "$collection_root")" = "$((collection_root_v+1))"
[[ "$(owner_write "$document_collection/tags/$collection_sub/sharing")" == *'"grants":[]'* ]]
test "$(document_status "${document_reader[@]}" "$document_collection/$collection_deep")" = 403
test -z "$(sharing_reader_grant "$collection_deep")"
test "$(sharing_reader_grant "$collection_plain")" = f
[[ "$(document_http --fail "${document_reader[@]}" "$document_collection/$collection_plain")" == *'"can_write":false'* ]]
test "$(collection_content)" = "$collection_content_before"
test "$(collection_isolation)" = "$collection_isolation_before"

# Personal folder sharing accepts DOCUMENT_ACCESS alone for the owner.
document_sql -q <<'SQL' >/dev/null
DELETE FROM public.role_privileges a USING public.roles r,public.privileges p
WHERE a.role_id=r.id AND a.privilege_id=p.id
  AND r.code='synthetic-document-reader' AND p.code='DOCUMENT_EDIT';
SQL
collection_read_only_owner=$(reader_write -d '{"name":"Synthetic access-only folder"}' "$document_collection/tags" | new_id)
[[ "$collection_read_only_owner" =~ ^[0-9a-f-]{36}$ ]]
collection_state=$(reader_write -X PUT -d "$(sharing_payload "$(collection_version "$collection_read_only_owner")" public false '[]')" \
    "$document_collection/tags/$collection_read_only_owner/sharing")
[[ "$collection_state" == *'"level":"public","can_write":false'* ]]
document_sql -q <<'SQL' >/dev/null
INSERT INTO public.role_privileges(role_id,privilege_id)
SELECT r.id,p.id FROM public.roles r CROSS JOIN public.privileges p
WHERE r.code='synthetic-document-reader' AND p.code='DOCUMENT_EDIT'
ON CONFLICT DO NOTHING;
SQL
echo 'Document folder sharing passed for recursive inheritance, received parent isolation, direct grants, transactional rollback, conflicts and personal ownership.'
