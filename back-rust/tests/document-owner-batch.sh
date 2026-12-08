# The transfer of a selected ancestor and descendant must use the same head snapshot.
owner_batch_url="$document_collection/library/owners"
owner_batch_parent=$(sharing_new 'owner batch parent' text)
owner_batch_child=$(sharing_new 'owner batch child' data)
owner_batch_keywords=$(sharing_new 'owner batch metadata only' mindmap)
owner_batch_old=$(owner_write -d '{"name":"Synthetic batch previous owner"}' "$document_collection/tags" | new_id)
owner_batch_new=$(reader_write -d '{"name":"Synthetic batch next owner"}' "$document_collection/tags" | new_id)
for owner_batch_id in "$owner_batch_parent" "$owner_batch_child" "$owner_batch_keywords" "$owner_batch_old" "$owner_batch_new"; do
    [[ "$owner_batch_id" =~ ^[0-9a-f-]{36}$ ]]
done
collection_put "$owner_batch_old" "$(sharing_payload "$(collection_version "$owner_batch_old")" private false "$ownership_recipient_write")" >/dev/null
test "$(collection_status "$owner_batch_new" "$(sharing_payload "$(collection_version "$owner_batch_new")" private false "$ownership_recipient_read")" \
    "${document_reader[@]}")" = 200
test "$(owner_order document "$owner_batch_parent" ",\"parent_id\":\"$owner_batch_old\"")" = 204
test "$(owner_order document "$owner_batch_child" ",\"parent_document_id\":\"$owner_batch_parent\"")" = 204
grant_set "$owner_batch_parent" user "$reader_id" false >/dev/null
grant_set "$owner_batch_child" user "$reader_id" false >/dev/null
grant_set "$owner_batch_child" agent "$document_agent" false >/dev/null
test "$(order_request document "$owner_batch_parent" ",\"parent_id\":\"$owner_batch_new\"" "${document_reader[@]}")" = 204
test "$(order_request document "$owner_batch_child" ",\"parent_document_id\":\"$owner_batch_parent\"" "${document_reader[@]}")" = 204
test "$(ownership_beneficiary "$owner_batch_parent")" = t
test "$(ownership_beneficiary "$owner_batch_child")" = t

owner_batch_entry() {
    local id="$1" kind="$2" recipient="$3" version="$4" extra="${5:-}"
    printf '{"document_id":"%s","kind":"%s","id":%s,"expected_revision":1,"expected_lock_version":%s%s}' \
        "$id" "$kind" "$recipient" "$version" "$extra"
}
owner_batch_status() {
    local body="$1"
    shift
    printf '%s' "$body" | document_status "$@" "${document_json[@]}" -d @- "$owner_batch_url"
}
owner_batch_rows() {
    for owner_batch_row in "$owner_batch_parent" "$owner_batch_child" "$owner_batch_keywords"; do
        ownership_row "$owner_batch_row"
    done
}
owner_batch_content() {
    document_sql -c "SELECT d.id,d.revision,d.content_hash,d.resource_id,d.metadata,
        (SELECT count(*) FROM public.document_revisions r WHERE r.document_id=d.id)
        FROM public.documents d WHERE id IN ('$owner_batch_parent','$owner_batch_child','$owner_batch_keywords') ORDER BY id"
    document_sql -c "SELECT tag_id,position FROM public.document_tag_assignments
        WHERE document_id='$owner_batch_parent' ORDER BY tag_id"
    document_sql -c "SELECT user_id,document_id,parent_document_id,position FROM public.document_nesting
        WHERE parent_document_id='$owner_batch_parent' ORDER BY user_id,document_id"
}
owner_batch_before=$(owner_batch_rows)
owner_batch_sources=$(owner_batch_content)
owner_batch_child_v=$(sharing_version "$owner_batch_child")
owner_batch_a=$(owner_batch_entry "$owner_batch_parent" user "$reader_id" "$(sharing_version "$owner_batch_parent")")
owner_batch_b=$(owner_batch_entry "$owner_batch_child" agent "$document_agent" "$owner_batch_child_v")
owner_batch_c=$(owner_batch_entry "$owner_batch_keywords" user "$owner_id" "$(sharing_version "$owner_batch_keywords")" \
    ',"keywords":[" ownerbatchsearch ","OwnerBatchSearch"]')
owner_batch_request="{\"documents\":[$owner_batch_b,$owner_batch_c,$owner_batch_a]}"
test "$(owner_batch_status "$owner_batch_request")" = 401
test "$(owner_batch_status "$owner_batch_request" "${document_reader[@]}")" = 404
test "$(owner_batch_status "{\"documents\":[$owner_batch_a]}" "${collection_auth[@]}")" = 403
test "$(owner_batch_status "{\"documents\":[$owner_batch_a,$owner_batch_a]}" "${document_owner[@]}")" = 422
test "$(owner_batch_status '{"documents":[]}' "${document_owner[@]}")" = 422
owner_batch_stale=$(owner_batch_entry "$owner_batch_child" agent "$document_agent" "$((owner_batch_child_v+1))")
test "$(owner_batch_status "{\"documents\":[$owner_batch_a,$owner_batch_stale]}" "${document_owner[@]}")" = 409
owner_batch_unknown=$(owner_batch_entry "$owner_batch_child" agent 2147483647 "$owner_batch_child_v")
test "$(owner_batch_status "{\"documents\":[$owner_batch_a,$owner_batch_unknown]}" "${document_owner[@]}")" = 404
owner_batch_goal=$(owner_batch_entry "$ownership_goal" user "$reader_id" "$(sharing_version "$ownership_goal")")
test "$(owner_batch_status "{\"documents\":[$owner_batch_a,$owner_batch_goal]}" "${document_owner[@]}")" = 403
test "$(owner_batch_rows)" = "$owner_batch_before"

# Fail the final projection after all owner rows have been written.
document_sql -q -v doc="$owner_batch_parent" -v recipient="$reader_id" <<'SQL' >/dev/null
CREATE FUNCTION public.reject_synthetic_batch_owner_projection() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'synthetic batch ownership projection failure';
END;
$$;
SELECT share_id AS tested_share FROM public.documents WHERE id=:'doc' \gset
CREATE TRIGGER reject_synthetic_batch_owner_projection BEFORE UPDATE OF can_write ON public.share_effective_access
FOR EACH ROW WHEN (NEW.share_id=:'tested_share' AND NEW.user_id=:'recipient' AND NEW.can_write)
EXECUTE FUNCTION public.reject_synthetic_batch_owner_projection();
SQL
test "$(owner_batch_status "$owner_batch_request" "${document_owner[@]}")" = 500
test "$(owner_batch_rows)" = "$owner_batch_before"
test "$(grant_direct "$owner_batch_parent" user "$reader_id")" = f
test "$(grant_direct "$owner_batch_child" agent "$document_agent")" = f
test "$(ownership_beneficiary "$owner_batch_child")" = t
document_sql -q <<'SQL' >/dev/null
DROP TRIGGER reject_synthetic_batch_owner_projection ON public.share_effective_access;
DROP FUNCTION public.reject_synthetic_batch_owner_projection();
SQL

test "$(owner_batch_status "$owner_batch_request" "${document_owner[@]}")" = 204
test "$(owner_batch_status "$owner_batch_request" "${document_owner[@]}")" = 409
[[ "$(ownership_row "$owner_batch_parent")" == "$reader_id||1|"* ]]
[[ "$(ownership_row "$owner_batch_child")" == "|$document_agent|1|"* ]]
[[ "$(ownership_row "$owner_batch_keywords")" == "$owner_id||1|"*'|["ownerbatchsearch"]' ]]
for owner_batch_id in "$owner_batch_parent" "$owner_batch_child"; do
    test "$(grant_direct "$owner_batch_id" user "$owner_id")" = t
    test "$(ownership_beneficiary "$owner_batch_id")" = f
done
test -z "$(grant_direct "$owner_batch_parent" user "$reader_id")"
test -z "$(grant_direct "$owner_batch_child" agent "$document_agent")"
test "$(owner_batch_content)" = "$owner_batch_sources"

# The HTTP route accepts the full 5000-document contract, with active grants
# and unchanged sources. Feed it via stdin to avoid shell argument limits.
owner_batch_capacity=$(document_sql -q -v editor="$owner_id" -v recipient="$reader_id" <<'SQL'
WITH seed AS MATERIALIZED (
    SELECT i,md5('synthetic owner capacity doc '||i)::uuid AS id,
           md5('synthetic owner capacity share '||i)::uuid AS share_id
    FROM generate_series(1,5000) i
), shares AS (
    INSERT INTO public.share_configs(id,resource_kind)
    SELECT share_id,'document' FROM seed RETURNING id
), sources AS (
    INSERT INTO public.documents(id,title,provider_code,resource_id,content_hash,content,owner_user_id,share_id,share_kind)
    SELECT d.id,'Synthetic ownership capacity '||i,'native',d.id::text,encode(sha256(''::bytea),'hex'),
           '',:'editor'::integer,d.share_id,'document'
    FROM seed d JOIN shares s ON s.id=d.share_id RETURNING id
)
SELECT jsonb_build_object('documents',jsonb_agg(jsonb_build_object(
  'document_id',id,'kind','user','id',:'recipient'::integer,'expected_revision',1,'expected_lock_version',1
) ORDER BY id DESC)) FROM sources;
SQL
)
test "$(owner_batch_status "$owner_batch_capacity" "${document_owner[@]}" --max-time 60)" = 204
test "$(document_sql -c "SELECT count(*) FROM public.documents d
    JOIN public.share_effective_access editor ON editor.share_id=d.share_id AND editor.user_id=$owner_id AND editor.can_write
    JOIN public.share_effective_access recipient ON recipient.share_id=d.share_id AND recipient.user_id=$reader_id AND recipient.can_write
    WHERE d.title LIKE 'Synthetic ownership capacity %' AND d.owner_user_id=$reader_id
      AND d.revision=1 AND d.lock_version=2 AND d.content=''")" = 5000
echo 'Document owner batch passed for preflight, versions, rollback, final inherited rights, metadata-only changes and 5000 documents.'
