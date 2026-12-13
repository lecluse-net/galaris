# Sort a personal branch of read-only Documents through the assembled API.
sort_url="$document_collection/order/sort"
reader_write() { document_http --fail "${document_reader[@]}" "${document_json[@]}" "$@"; }
sort_branch=$(reader_write -d '{"name":"Synthetic sort Alpha root"}' "$document_collection/tags" | new_id)
sort_peer=$(reader_write -d '{"name":"Synthetic sort Zeta root"}' "$document_collection/tags" | new_id)
sort_other=$(owner_write -d '{"name":"Synthetic sort other account"}' "$document_collection/tags" | new_id)
sort_folder() {
    reader_write -d "{\"name\":\"$1\",\"parent_id\":\"$sort_branch\"}" "$document_collection/tags" | new_id
}
sort_document() {
    new_document "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"$1\"}" | new_id
}
sort_zebra=$(sort_folder 'Zèbre')
sort_strasz=$(sort_folder 'Strasz')
sort_ecole_z=$(sort_folder $'E\u0301COLE')
sort_bee=$(sort_folder 'Abeille')
sort_strasse=$(sort_folder 'Straße')
sort_ecole_a=$(sort_folder 'École')
sort_zulu=$(sort_document 'Zulu')
sort_width=$(sort_document 'Ｆiche')
sort_elephant=$(sort_document 'Éléphant')
sort_alpha=$(sort_document 'Alpha')
for sort_id in "$sort_branch" "$sort_peer" "$sort_other" "$sort_zebra" "$sort_strasz" "$sort_ecole_z" "$sort_bee" \
    "$sort_strasse" "$sort_ecole_a" "$sort_zulu" "$sort_width" "$sort_elephant" "$sort_alpha"; do
    [[ "$sort_id" =~ ^[0-9a-f-]{36}$ ]]
done

document_sql -q -v reader="$reader_id" -v zulu="$sort_zulu" -v width="$sort_width" \
    -v elephant="$sort_elephant" -v alpha="$sort_alpha" <<'SQL' >/dev/null
INSERT INTO public.share_grants(id,share_id,user_id,can_write)
SELECT gen_random_uuid(),share_id,:'reader',false FROM public.documents
WHERE id IN (:'zulu',:'width',:'elephant',:'alpha');
SQL
test "$(owner_order document "$sort_alpha" ",\"parent_id\":\"$sort_other\"")" = 204
for sort_id in "$sort_zulu" "$sort_width" "$sort_elephant" "$sort_alpha"; do
    test "$(order_request document "$sort_id" ",\"parent_id\":\"$sort_branch\"" "${document_reader[@]}")" = 204
done
test "$(order_request document "$sort_zulu" ',"list_only":true' "${document_reader[@]}")" = 204

sort_status() {
    local request="$1"
    shift
    document_status "$@" "${document_json[@]}" -X PUT -d "$request" "$sort_url"
}
sort_positions() {
    document_sql -c "SELECT string_agg(id::text||':'||position,',' ORDER BY position)
        FROM (
            SELECT id,position FROM document_tags WHERE parent_id='$sort_branch'
            UNION ALL
            SELECT document_id,position FROM document_tag_assignments WHERE tag_id='$sort_branch'
        ) siblings"
}
sort_documents_snapshot() {
    document_sql -c "SELECT id,revision,lock_version,updated_at,content_hash,resource_id,share_id,visibility,metadata
        FROM documents WHERE id IN ('$sort_alpha','$sort_zulu','$sort_width','$sort_elephant') ORDER BY id"
    document_sql -c "SELECT id,document_id,position FROM document_tag_assignments WHERE tag_id='$sort_other' ORDER BY id"
    document_sql -c "SELECT id,position FROM document_tags WHERE user_id=$owner_id AND parent_id IS NULL ORDER BY id"
    document_sql -c "SELECT document_id,position,at_root FROM document_list_positions WHERE user_id=$reader_id ORDER BY document_id"
}
sort_before=$(sort_positions)
sort_snapshot=$(sort_documents_snapshot)
sort_up="{\"parent_id\":\"$sort_branch\"}"
sort_down="{\"parent_id\":\"$sort_branch\",\"descending\":true}"
test "$(sort_status "$sort_up")" = 401
test "$(sort_status "$sort_up" "${document_owner[@]}")" = 404
test "$(sort_status "{\"parent_id\":\"$sort_other\"}" "${document_reader[@]}")" = 404
test "$(sort_status '{"extra":true}' "${document_reader[@]}")" = 422
test "$(sort_positions)" = "$sort_before"

# Equivalent NFC and decomposed names use the UUID tie-break in both directions.
if [[ "$sort_ecole_z" < "$sort_ecole_a" ]]; then
    sort_swap=$sort_ecole_a sort_ecole_a=$sort_ecole_z
    sort_ecole_z=$sort_swap
fi
sort_expected_up="$sort_bee:1,$sort_ecole_a:2,$sort_ecole_z:3,$sort_strasse:4,$sort_strasz:5,$sort_zebra:6,$sort_alpha:7,$sort_elephant:8,$sort_width:9,$sort_zulu:10"
sort_expected_down="$sort_zebra:1,$sort_strasz:2,$sort_strasse:3,$sort_ecole_z:4,$sort_ecole_a:5,$sort_bee:6,$sort_zulu:7,$sort_width:8,$sort_elephant:9,$sort_alpha:10"
sort_filter="{\"tag_id\":\"$sort_branch\",\"include_descendants\":false,\"sort_by\":\"position\"}"
for sort_repeat in first second; do
    test "$(sort_status "$sort_up" "${document_reader[@]}")" = 204
    test "$(sort_positions)" = "$sort_expected_up"
done
sort_page=$(reader_write -d "$sort_filter" "$document_collection/library")
[[ "$sort_page" == *"$sort_alpha"*"$sort_elephant"*"$sort_width"*"$sort_zulu"* ]]
[[ "$sort_page" == *'"can_write":false'* && "$sort_page" != *'"can_write":true'* ]]
for sort_repeat in first second; do
    test "$(sort_status "$sort_down" "${document_reader[@]}")" = 204
    test "$(sort_positions)" = "$sort_expected_down"
done
sort_page=$(reader_write -d "$sort_filter" "$document_collection/library")
[[ "$sort_page" == *"$sort_zulu"*"$sort_width"*"$sort_elephant"*"$sort_alpha"* ]]

# Sorting the root changes only direct folders, never the existing personal
# list, subtree, source metadata or another account's placements.
sort_root_positions() {
    document_sql -c "SELECT string_agg(id::text,',' ORDER BY position) FROM document_tags
        WHERE user_id=$reader_id AND parent_id IS NULL AND id IN ('$sort_branch','$sort_peer')"
}
test "$(sort_status '{"descending":true}' "${document_reader[@]}")" = 204
test "$(sort_root_positions)" = "$sort_peer,$sort_branch"
sort_catalogue=$(reader_write "$document_collection/tags")
[[ "$sort_catalogue" == *"$sort_peer"*"$sort_branch"* ]]
test "$(sort_status '{"parent_id":null}' "${document_reader[@]}")" = 204
test "$(sort_root_positions)" = "$sort_branch,$sort_peer"
sort_catalogue=$(reader_write "$document_collection/tags")
[[ "$sort_catalogue" == *"$sort_branch"*"$sort_peer"* ]]
test "$(sort_positions)" = "$sort_expected_down"
test "$(sort_documents_snapshot)" = "$sort_snapshot"
echo 'Document alphabetical order passed for accents, equivalent spellings and compatibility characters, both directions, read-only documents, personal root and isolated positions.'
