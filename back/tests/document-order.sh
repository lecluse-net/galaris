# Exercise the unfiltered persisted order behind the library's drag and drop.
single_url="$document_collection/order"
order_work=$(owner_write -d '{"name":"Synthetic manual destination"}' "$document_collection/tags" | new_id)
order_keep=$(owner_write -d "{\"name\":\"Synthetic manual child\",\"parent_id\":\"$order_work\"}" "$document_collection/tags" | new_id)
order_move=$(owner_write -d '{"name":"Synthetic manual moving folder"}' "$document_collection/tags" | new_id)
order_a=$(new_document "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Synthetic manual Alpha\"}" | new_id)
order_b=$(new_document "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"document_format\":\"data\",\"title\":\"Synthetic manual Beta\"}" | new_id)
order_c=$(new_document "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Synthetic manual Gamma\"}" | new_id)
for order_id in "$order_work" "$order_keep" "$order_move" "$order_a" "$order_b" "$order_c"; do
    [[ "$order_id" =~ ^[0-9a-f-]{36}$ ]]
done

order_request() {
    local kind="$1" id="$2" target="$3"
    shift 3
    document_status "$@" "${document_json[@]}" -X PUT \
        -d "{\"node\":{\"kind\":\"$kind\",\"id\":\"$id\"}$target}" "$single_url"
}

owner_order() { order_request "$@" "${document_owner[@]}"; }

order_child_positions() {
    document_sql -c "SELECT string_agg(id::text||':'||position,',' ORDER BY position)
        FROM (
            SELECT id,position FROM document_tags WHERE parent_id='$order_work'
            UNION ALL
            SELECT document_id,position FROM document_tag_assignments WHERE tag_id='$order_work'
        ) siblings"
}

order_nested() {
    document_sql -c "SELECT string_agg(document_id::text||':'||position,',' ORDER BY position)
        FROM document_nesting WHERE user_id=$owner_id AND parent_document_id='$order_b'"
}

order_content() {
    document_sql -c "SELECT id,revision,lock_version,updated_at,content_hash,resource_id,metadata,
        (SELECT count(*) FROM document_revisions r WHERE r.document_id=d.id)
        FROM documents d WHERE id IN ('$order_a','$order_b','$order_c') ORDER BY id"
}

order_before=$(order_content)
order_work_target=",\"parent_id\":\"$order_work\""
order_keep_anchor=",\"anchor\":{\"kind\":\"tag\",\"id\":\"$order_keep\"}"
order_b_anchor=",\"anchor\":{\"kind\":\"document\",\"id\":\"$order_b\"}"
order_c_anchor=",\"anchor\":{\"kind\":\"document\",\"id\":\"$order_c\"}"
order_root=',"at_root":true'
test "$(order_request document "$order_a" "$order_work_target")" = 401
test "$(owner_order document "$order_a" "$order_work_target,\"list_only\":true")" = 422
test "$(owner_order document "$order_b" "$order_work_target")" = 204
test "$(owner_order document "$order_c" "$order_work_target$order_b_anchor,\"after\":true")" = 204
test "$(owner_order document "$order_a" "$order_work_target$order_keep_anchor")" = 204
test "$(order_child_positions)" = "$order_keep:1,$order_a:2,$order_b:3,$order_c:4"

# Beta does not appear on the filtered page but keeps its place in the
# persisted sibling order when dropping Alpha after Gamma from that page.
order_filter="{\"tag_id\":\"$order_work\",\"include_descendants\":false,\"document_format\":\"text\",\"sort_by\":\"position\"}"
order_page=$(owner_write -d "$order_filter" "$document_collection/library")
[[ "$order_page" == *"$order_a"*"$order_c"* && "$order_page" != *"$order_b"* ]]
test "$(owner_order document "$order_a" "$order_work_target$order_c_anchor,\"after\":true")" = 204
test "$(order_child_positions)" = "$order_keep:1,$order_b:2,$order_c:3,$order_a:4"
order_page=$(owner_write -d "$order_filter" "$document_collection/library")
[[ "$order_page" == *"$order_c"*"$order_a"* && "$order_page" != *"$order_b"* ]]

test "$(owner_order tag "$order_move" "$order_work_target$order_keep_anchor")" = 204
test "$(order_child_positions)" = "$order_move:1,$order_keep:2,$order_b:3,$order_c:4,$order_a:5"
test "$(owner_order tag "$order_move" "$order_work_target$order_b_anchor,\"after\":true")" = 204
test "$(order_child_positions)" = "$order_keep:1,$order_move:2,$order_b:3,$order_c:4,$order_a:5"
test "$(owner_order tag "$order_work" ",\"parent_id\":\"$order_move\"")" = 422
test "$(owner_order tag "$order_move" "$order_keep_anchor")" = 422
test "$(owner_order document "$order_a" ",\"parent_id\":\"$reader_folder\"")" = 404
test "$(order_child_positions)" = "$order_keep:1,$order_move:2,$order_b:3,$order_c:4,$order_a:5"

order_nest_target=",\"parent_document_id\":\"$order_b\""
test "$(owner_order document "$order_c" "$order_nest_target")" = 204
test "$(owner_order document "$order_a" "$order_nest_target$order_c_anchor")" = 204
test "$(order_nested)" = "$order_a:1,$order_c:2"
test "$(owner_order document "$order_b" ",\"parent_document_id\":\"$order_a\"")" = 422
test "$(order_nested)" = "$order_a:1,$order_c:2"
test "$(owner_order document "$order_a" "$order_root")" = 204
test "$(order_nested)" = "$order_c:2"
test "$(owner_order document "$order_a" ",\"list_only\":true$order_b_anchor")" = 204
test "$(order_nested)" = "$order_c:2"
test "$(document_sql -c "SELECT at_root FROM document_list_positions WHERE user_id=$owner_id AND document_id='$order_a'")" = t
order_root_page=$(owner_write -d "{\"classification\":\"root\",\"document_ids\":[\"$order_a\",\"$order_b\",\"$order_c\"]}" "$document_collection/library")
[[ "$order_root_page" == *"$order_a"* && "$order_root_page" != *"$order_b"* && "$order_root_page" != *"$order_c"* ]]
test "$(order_content)" = "$order_before"

# Moving a whole folder across a sharing boundary must update its existing
# descendants' access. A personal position set by the reader is independent.
order_shared=$(owner_write -d '{"name":"Synthetic manual shared root"}' "$document_collection/tags" | new_id)
[[ "$order_shared" =~ ^[0-9a-f-]{36}$ ]]
document_sql -q -v folder="$order_shared" -v reader="$reader_id" <<'SQL' >/dev/null
INSERT INTO public.share_grants(id,share_id,user_id,can_write)
SELECT gen_random_uuid(),share_id,:'reader',false FROM public.document_tags WHERE id=:'folder';
SQL
test "$(owner_order document "$order_a" ",\"parent_id\":\"$order_move\"")" = 204
test "$(owner_order tag "$order_move" ",\"parent_id\":\"$order_shared\"")" = 204
test "$(document_status "${document_reader[@]}" "$document_collection/$order_a")" = 200
test "$(order_request document "$order_a" ",\"parent_id\":\"$reader_folder\"$order_b_anchor" "${document_reader[@]}")" = 404
test "$(order_request document "$order_a" ",\"parent_id\":\"$reader_folder\"" "${document_reader[@]}")" = 204
test "$(owner_order tag "$order_move" '')" = 204
test "$(document_status "${document_reader[@]}" "$document_collection/$order_a")" = 403
test "$(document_sql -c "SELECT count(*) FROM document_tag_assignments WHERE tag_id='$reader_folder' AND document_id='$order_a'")" = 1
echo 'Document manual order passed for mixed and filtered siblings, folder and document cycles, private root and list positions, and descendant sharing after a folder move.'
