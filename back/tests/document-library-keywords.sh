# Runs in the disposable Document stack after the library and ACL fixtures.
keywords_url="$document_collection/library/keywords"
keyword_text=$(new_document "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Synthetic batch text\"}" | new_id)
keyword_data=$(new_document "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Synthetic batch data\",\"document_format\":\"data\"}" | new_id)
[[ "$keyword_text" =~ ^[0-9a-f-]{36}$ && "$keyword_data" =~ ^[0-9a-f-]{36}$ ]]
keyword_versions() {
    document_sql -c "SELECT id,lock_version,keywords,updated_at,updated_by
        FROM documents WHERE id IN ('$keyword_text','$keyword_data') ORDER BY id"
}
keyword_content() {
    document_sql -c "SELECT id,revision,content_hash,resource_id,topic_id,metadata,share_id,
        (SELECT count(*) FROM document_revisions r WHERE r.document_id=d.id),
        (SELECT count(*) FROM document_tag_assignments a WHERE a.document_id=d.id)
        FROM documents d WHERE id IN ('$keyword_text','$keyword_data') ORDER BY id"
}
keyword_body() {
    printf '{"documents":[{"id":"%s","expected_lock_version":%s},{"id":"%s","expected_lock_version":%s}],"source_keywords":%s,"keyword":%s}' \
        "$keyword_text" "$1" "$keyword_data" "$2" "$3" "$4"
}
keyword_status() {
    local request="$1"
    shift
    document_status "$@" "${document_json[@]}" -d "$request" "$keywords_url"
}

document_sql -q -v first="$keyword_text" -v second="$keyword_data" -v folder="$owner_folder" <<'SQL' >/dev/null
UPDATE public.documents SET keywords='["Straße","Retained"]' WHERE id=:'first';
UPDATE public.documents SET keywords='["STRASSE","RETAINED"]' WHERE id=:'second';
INSERT INTO public.document_tag_assignments(id,tag_id,document_id)
VALUES (gen_random_uuid(),:'folder',:'first');
SQL
keyword_original=$(keyword_versions)
keyword_content_before=$(keyword_content)
keyword_text_version=$(document_sql -c "SELECT lock_version FROM documents WHERE id='$keyword_text'")
keyword_data_version=$(document_sql -c "SELECT lock_version FROM documents WHERE id='$keyword_data'")
keyword_request=$(keyword_body "$keyword_text_version" "$keyword_data_version" '["  strasse  "]' '"  Nouveau  "')
test "$(keyword_status "$keyword_request")" = 401
test "$(keyword_status '{}' "${document_owner[@]}")" = 422
test "$(keyword_status "$(keyword_body "$keyword_text_version" "$keyword_data_version" '[" "]' 'null')" "${document_owner[@]}")" = 422
test "$(keyword_status "$(keyword_body "$keyword_text_version" "$((keyword_data_version + 1))" '["strasse"]' '"Nouveau"')" "${document_owner[@]}")" = 409
test "$(keyword_versions)" = "$keyword_original"

# Rollback must cover the entire batch if one resource is read-only.
document_sql -q -c "UPDATE documents SET read_only=true WHERE id='$keyword_data'" >/dev/null
test "$(keyword_status "$keyword_request" "${document_owner[@]}")" = 404
test "$(keyword_versions)" = "$keyword_original"
document_sql -q -c "UPDATE documents SET read_only=false WHERE id='$keyword_data'" >/dev/null

# A revoked writable grant cannot be resurrected by the projection.
document_sql -q -v reader="$reader_id" -v first="$keyword_text" -v second="$keyword_data" <<'SQL' >/dev/null
INSERT INTO public.share_grants(id,share_id,user_id,can_write)
SELECT gen_random_uuid(),share_id,:'reader',true FROM documents WHERE id IN (:'first',:'second')
ON CONFLICT (user_id,share_id) DO UPDATE SET can_write=true;
DELETE FROM public.share_grants WHERE user_id=:'reader' AND share_id=(SELECT share_id FROM documents WHERE id=:'second');
SQL
test "$(keyword_status "$keyword_request" "${document_reader[@]}")" = 404
test "$(keyword_versions)" = "$keyword_original"
document_sql -q <<'SQL' >/dev/null
DELETE FROM public.role_privileges a USING public.roles r,public.privileges p
WHERE a.role_id=r.id AND a.privilege_id=p.id
  AND r.code='synthetic-document-reader' AND p.code='DOCUMENT_EDIT';
SQL
test "$(keyword_status "$keyword_request" "${document_reader[@]}")" = 403
document_sql -q <<'SQL' >/dev/null
INSERT INTO public.role_privileges(role_id,privilege_id)
SELECT r.id,p.id FROM public.roles r CROSS JOIN public.privileges p
WHERE r.code='synthetic-document-reader' AND p.code='DOCUMENT_EDIT'
ON CONFLICT DO NOTHING;
SQL

test "$(keyword_status "$keyword_request" "${document_owner[@]}")" = 204
keyword_readback=$(owner_write -d "{\"document_ids\":[\"$keyword_text\",\"$keyword_data\"],\"keyword\":\"Nouveau\"}" "$document_collection/library")
[[ "$keyword_readback" == *"$keyword_text"* && "$keyword_readback" == *"$keyword_data"* && "$keyword_readback" == *'"Nouveau"'* ]]
test "$(document_sql -c "SELECT count(*) FROM documents WHERE id IN ('$keyword_text','$keyword_data')
    AND search_vector @@ plainto_tsquery('simple','Nouveau') AND updated_by=$owner_id")" = 2
test "$(document_sql -c "SELECT keywords FROM documents WHERE id='$keyword_text'")" = '["Retained", "Nouveau"]'
test "$(document_sql -c "SELECT keywords FROM documents WHERE id='$keyword_data'")" = '["RETAINED", "Nouveau"]'
test "$(keyword_content)" = "$keyword_content_before"
test "$(document_sql -c "SELECT lock_version FROM documents WHERE id='$keyword_text'")" = "$((keyword_text_version + 1))"
test "$(document_sql -c "SELECT lock_version FROM documents WHERE id='$keyword_data'")" = "$((keyword_data_version + 1))"

keyword_saved=$(keyword_versions)
keyword_noop=$(keyword_body "$((keyword_text_version + 1))" "$((keyword_data_version + 1))" '["absent"]' '"nouveau"')
test "$(keyword_status "$keyword_noop" "${document_owner[@]}")" = 204
test "$(keyword_versions)" = "$keyword_saved"
keyword_duplicate=$(printf '{"documents":[{"id":"%s","expected_lock_version":%s},{"id":"%s","expected_lock_version":%s}],"source_keywords":["absent"],"keyword":"nouveau"}' \
    "$keyword_text" "$keyword_text_version" "$keyword_text" "$((keyword_text_version + 1))")
test "$(keyword_status "$keyword_duplicate" "${document_owner[@]}")" = 204
test "$(keyword_versions)" = "$keyword_saved"
test "$(keyword_status "$keyword_request" "${document_owner[@]}")" = 409

# Simultaneous writes use the same versions. Exactly one wins, even with
# the same documents addressed in reverse order.
keyword_race_first=$(keyword_body "$((keyword_text_version + 1))" "$((keyword_data_version + 1))" '["NOUVEAU"]' 'null')
keyword_race_second=$(printf '{"documents":[{"id":"%s","expected_lock_version":%s},{"id":"%s","expected_lock_version":%s}],"source_keywords":["NOUVEAU"],"keyword":null}' \
    "$keyword_data" "$((keyword_data_version + 1))" "$keyword_text" "$((keyword_text_version + 1))")
keyword_race=$( {
    printf '%s\n' "$(keyword_status "$keyword_race_first" "${document_owner[@]}")" &
    printf '%s\n' "$(keyword_status "$keyword_race_second" "${document_owner[@]}")" &
    wait
} | sort)
test "$keyword_race" = $'204\n409'
test "$(document_sql -c "SELECT count(*) FROM documents WHERE id IN ('$keyword_text','$keyword_data')
    AND NOT (keywords ? 'Nouveau') AND jsonb_array_length(keywords)=1")" = 2
test "$(keyword_content)" = "$keyword_content_before"

# A single batch can combine a direct human grant with a Document owned by
# the caller's managed Agent. A projected-only grant never grants this access.
keyword_managed_version=$(document_sql -c "SELECT lock_version FROM documents WHERE id='$facet_id'")
keyword_managed_request=$(printf '{"documents":[{"id":"%s","expected_lock_version":%s},{"id":"%s","expected_lock_version":%s}],"source_keywords":["alpha facet","Retained"],"keyword":"Managed batch"}' \
    "$keyword_text" "$((keyword_text_version + 2))" "$facet_id" "$keyword_managed_version")
test "$(keyword_status "$keyword_managed_request" "${document_reader[@]}")" = 204
test "$(document_sql -c "SELECT count(*) FROM documents WHERE id IN ('$keyword_text','$facet_id')
    AND keywords ? 'Managed batch' AND updated_by=$reader_id")" = 2

# The 51st keyword must survive intact, even when it exceeds 100 characters.
# A stale version still rolls back the entire batch before any mutation.
document_sql -q -c "UPDATE documents SET keywords =
    (SELECT jsonb_agg('prior-' || n ORDER BY n) FROM generate_series(1,50) n)
    WHERE id='$keyword_data'" >/dev/null
keyword_prior=$(keyword_versions)
keyword_long=$(printf 'k%.0s' {1..101})
keyword_text_current=$(document_sql -c "SELECT lock_version FROM documents WHERE id='$keyword_text'")
keyword_data_current=$(document_sql -c "SELECT lock_version FROM documents WHERE id='$keyword_data'")
keyword_stale=$(keyword_body "$keyword_text_current" "$((keyword_data_current - 1))" '["Managed batch"]' "\"$keyword_long\"")
test "$(keyword_status "$keyword_stale" "${document_owner[@]}")" = 409
test "$(keyword_versions)" = "$keyword_prior"
keyword_extended=$(keyword_body "$keyword_text_current" "$keyword_data_current" '["Managed batch"]' "\"$keyword_long\"")
test "$(keyword_status "$keyword_extended" "${document_owner[@]}")" = 204
test "$(document_sql -c "SELECT keywords =
    (SELECT jsonb_agg('prior-' || n ORDER BY n) FROM generate_series(1,50) n) || jsonb_build_array('$keyword_long')
    AND lock_version=$keyword_data_current+1 AND updated_by=$owner_id FROM documents WHERE id='$keyword_data'")" = t
test "$(document_sql -c "SELECT keywords=jsonb_build_array('$keyword_long')
    AND lock_version=$keyword_text_current+1 AND updated_by=$owner_id FROM documents WHERE id='$keyword_text'")" = t
test "$(keyword_content)" = "$keyword_content_before"
echo 'Document library keyword replacement passed for Text and Data, live grants, rollback, search, no-op and concurrent removal.'
