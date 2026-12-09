# Exercise personal batch placement over the assembled Document API.
batch_url="$document_collection/order/batch"
batch_folder=$(owner_write -d '{"name":"Synthetic batch folder"}' "$document_collection/tags" | new_id)
batch_other=$(owner_write -d '{"name":"Synthetic stale anchor folder"}' "$document_collection/tags" | new_id)
batch_child=$(owner_write -d "{\"name\":\"Synthetic batch child\",\"parent_id\":\"$batch_folder\"}" "$document_collection/tags" | new_id)
batch_a=$(new_document "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Synthetic batch A\"}" | new_id)
batch_b=$(new_document "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Synthetic batch B\",\"document_format\":\"data\"}" | new_id)
batch_c=$(new_document "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Synthetic batch C\",\"document_format\":\"mindmap\"}" | new_id)
batch_d=$(new_document "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Synthetic batch D\"}" | new_id)
for batch_id in "$batch_folder" "$batch_other" "$batch_child" "$batch_a" "$batch_b" "$batch_c" "$batch_d"; do
    [[ "$batch_id" =~ ^[0-9a-f-]{36}$ ]]
done

batch_request() {
    local head="$1" selection="$2" target="$3"
    shift 3
    document_status "$@" "${document_json[@]}" \
        -d "{\"node\":{\"kind\":\"document\",\"id\":\"$head\"},\"document_ids\":$selection$target}" "$batch_url"
}

batch_folder_contents() {
    document_sql -c "SELECT COALESCE(string_agg(document_id::text,',' ORDER BY position),'')
        FROM document_tag_assignments WHERE tag_id='$1'"
}

batch_children() {
    document_sql -c "SELECT COALESCE(string_agg(document_id::text,',' ORDER BY position),'')
        FROM document_nesting WHERE user_id=$owner_id AND parent_document_id='$1'"
}

batch_content() {
    document_sql -c "SELECT id,revision,content_hash,resource_id,keywords,metadata,
        (SELECT count(*) FROM document_revisions r WHERE r.document_id=d.id)
        FROM documents d WHERE id IN ('$batch_a','$batch_b','$batch_c','$batch_d') ORDER BY id"
}

all_batch_docs="[\"$batch_a\",\"$batch_b\",\"$batch_c\",\"$batch_d\"]"
batch_original=$(batch_content)
test "$(batch_request "$batch_a" "$all_batch_docs" ",\"parent_id\":\"$batch_folder\"")" = 401
test "$(batch_request "$batch_b" "$all_batch_docs" ",\"parent_id\":\"$batch_folder\"" "${document_owner[@]}")" = 422
test "$(batch_request "$batch_a" "[\"$batch_a\",\"$batch_a\"]" ",\"parent_id\":\"$batch_folder\"" "${document_owner[@]}")" = 422
test -z "$(batch_folder_contents "$batch_folder")"
test "$(batch_request "$batch_a" "$all_batch_docs" ",\"parent_id\":\"$batch_folder\"" "${document_owner[@]}")" = 204
test "$(batch_folder_contents "$batch_folder")" = "$batch_a,$batch_b,$batch_c,$batch_d"

# A Document anchor orders a whole block, not a series of independent moves.
batch_ca="[\"$batch_c\",\"$batch_a\"]"
batch_anchor=",\"anchor\":{\"kind\":\"document\",\"id\":\"$batch_d\"},\"after\":true"
test "$(batch_request "$batch_c" "$batch_ca" ",\"parent_id\":\"$batch_other\"$batch_anchor" "${document_owner[@]}")" = 422
test "$(batch_folder_contents "$batch_folder")" = "$batch_a,$batch_b,$batch_c,$batch_d"
test -z "$(batch_folder_contents "$batch_other")"
test "$(batch_request "$batch_c" "$batch_ca" ",\"parent_id\":\"$batch_folder\"$batch_anchor" "${document_owner[@]}")" = 204
test "$(batch_folder_contents "$batch_folder")" = "$batch_b,$batch_d,$batch_c,$batch_a"
batch_tag_anchor=",\"anchor\":{\"kind\":\"tag\",\"id\":\"$batch_child\"}"
test "$(batch_request "$batch_c" "$batch_ca" ",\"parent_id\":\"$batch_folder\"$batch_tag_anchor" "${document_owner[@]}")" = 204
test "$(batch_folder_contents "$batch_folder")" = "$batch_c,$batch_a,$batch_b,$batch_d"
test "$(document_sql -c "SELECT min(a.position)>t.position FROM document_tag_assignments a
    CROSS JOIN document_tags t WHERE a.tag_id='$batch_folder' AND t.id='$batch_child' GROUP BY t.position")" = t

# Moving under a document clears only the caller's prior placements.
test "$(batch_request "$batch_c" "$batch_ca" ",\"parent_document_id\":\"$batch_b\"" "${document_owner[@]}")" = 204
test "$(batch_children "$batch_b")" = "$batch_c,$batch_a"
test "$(batch_folder_contents "$batch_folder")" = "$batch_b,$batch_d"
test "$(batch_request "$batch_b" "[\"$batch_b\",\"$batch_d\"]" ",\"parent_document_id\":\"$batch_c\"" "${document_owner[@]}")" = 422
test "$(batch_children "$batch_b")" = "$batch_c,$batch_a"
test "$(batch_folder_contents "$batch_folder")" = "$batch_b,$batch_d"

# The flat list reorders without clearing the folder or nested placements.
batch_list_anchor=",\"list_only\":true,\"anchor\":{\"kind\":\"document\",\"id\":\"$batch_b\"},\"after\":true"
test "$(batch_request "$batch_c" "$batch_ca" "$batch_list_anchor" "${document_owner[@]}")" = 204
test "$(batch_children "$batch_b")" = "$batch_c,$batch_a"
test "$(document_sql -c "SELECT string_agg(document_id::text,',' ORDER BY position)
    FROM document_list_positions WHERE user_id=$owner_id AND document_id IN ('$batch_a','$batch_b','$batch_c')")" = "$batch_b,$batch_c,$batch_a"
batch_ad="[\"$batch_a\",\"$batch_d\"]"
batch_at_root=',"at_root":true'
test "$(batch_request "$batch_a" "$batch_ad" "$batch_at_root" "${document_owner[@]}")" = 204
test "$(batch_children "$batch_b")" = "$batch_c"
test "$(batch_folder_contents "$batch_folder")" = "$batch_b"
batch_root_filter="{\"document_ids\":$all_batch_docs,\"classification\":\"root\"}"
batch_root=$(owner_write -d "$batch_root_filter" "$document_collection/library")
[[ "$batch_root" == *"$batch_a"* && "$batch_root" == *"$batch_d"* &&
   "$batch_root" != *"$batch_b"* && "$batch_root" != *"$batch_c"* ]]

# Inherited read permits a personal move, never a partial move of a private
# document. Removing the owner's placement revokes the grant immediately.
batch_shared=$(owner_write -d '{"name":"Synthetic batch sharing source"}' "$document_collection/tags" | new_id)
[[ "$batch_shared" =~ ^[0-9a-f-]{36}$ ]]
# Seed the direct grant before any placement. Earlier read-only scenarios
# intentionally seed projected grants without intents in a different folder.
document_sql -q -v folder="$batch_shared" -v reader="$reader_id" <<'SQL' >/dev/null
INSERT INTO public.share_grants(id,share_id,user_id,can_write)
SELECT gen_random_uuid(),share_id,:'reader',false FROM public.document_tags WHERE id=:'folder';
SQL
test "$(batch_request "$batch_a" "$batch_ad" ",\"parent_id\":\"$batch_shared\"" "${document_owner[@]}")" = 204
for batch_id in "$batch_a" "$batch_d"; do
    test "$(document_status "${document_reader[@]}" "$document_collection/$batch_id")" = 200
done
read_only_pair="[\"$batch_a\",\"$batch_c\"]"
test "$(batch_request "$batch_a" "$read_only_pair" ",\"parent_id\":\"$reader_folder\"" "${document_reader[@]}")" = 404
test "$(document_sql -c "SELECT count(*) FROM document_tag_assignments
    WHERE tag_id='$reader_folder' AND document_id IN ('$batch_a','$batch_c')")" = 0
test "$(batch_request "$batch_a" "[\"$batch_a\"]" ",\"parent_id\":\"$reader_folder\"" "${document_reader[@]}")" = 204
test "$(batch_request "$batch_a" "$batch_ad" "$batch_at_root" "${document_owner[@]}")" = 204
for batch_id in "$batch_a" "$batch_d"; do
    test "$(document_status "${document_reader[@]}" "$document_collection/$batch_id")" = 403
done
test "$(document_sql -c "SELECT count(*) FROM document_tag_assignments
     WHERE tag_id='$reader_folder' AND document_id='$batch_a'")" = 1
test "$(batch_content)" = "$batch_original"

# Exercise the reference's greater-than-one-page selection in deliberately
# non-title order. Only metadata and private positions are needed.
mass_body=$(document_sql -q -v user="$owner_id" <<'SQL'
WITH input AS MATERIALIZED (
    SELECT i,md5('synthetic order batch doc '||i)::uuid id,
           md5('synthetic order batch share '||i)::uuid share_id
    FROM generate_series(1,210) i
), shares AS (
    INSERT INTO public.share_configs(id,resource_kind)
    SELECT share_id,'document' FROM input RETURNING id
), documents AS (
    INSERT INTO public.documents(id,title,provider_code,resource_id,content_hash,content,owner_user_id,share_id,share_kind)
    SELECT p.id,'Synthetic ordered '||lpad(p.i::text,3,'0'),'native',p.id::text,
           encode(sha256(''::bytea),'hex'),'',:'user'::integer,p.share_id,'document'
    FROM input p JOIN shares s ON s.id=p.share_id RETURNING id
)
SELECT json_agg(p.id ORDER BY p.i DESC)::text FROM input p JOIN documents d ON d.id=p.id;
SQL
)
mass_head=$(sed -n 's/^\["\([0-9a-f-]*\)".*/\1/p' <<<"$mass_body")
[[ "$mass_head" =~ ^[0-9a-f-]{36}$ ]]
test "$(batch_request "$mass_head" "$mass_body" ",\"parent_id\":\"$batch_other\"" "${document_owner[@]}")" = 204
test "$(document_sql -c "SELECT json_agg(document_id ORDER BY position)::text
    FROM document_tag_assignments WHERE tag_id='$batch_other'")" = "$mass_body"
test "$(document_sql -c "SELECT count(*) FROM documents d JOIN document_tag_assignments a ON a.document_id=d.id
    WHERE a.tag_id='$batch_other' AND d.revision=1 AND d.lock_version=1 AND d.content=''")" = 210
echo 'Document batch order passed for folder and nested anchors, stale anchors and cycles, flat ordering, private placement, inherited ACL rollback and 210 selected documents.'
