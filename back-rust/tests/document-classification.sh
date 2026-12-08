# Runs after document-create.sh against the disposable Document stack.
classification_id=$(new_document "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Synthetic personal placement\"}" | new_id)
[[ "$classification_id" =~ ^[0-9a-f-]{36}$ ]]
classification_uri="$document_collection/$classification_id/tags"
owner_folder=78000000-0000-4000-8000-000000000001
reader_folder=78000000-0000-4000-8000-000000000002
document_sql -q -v owner="$owner_id" -v reader="$reader_id" -v owned="$owner_folder" -v received="$reader_folder" <<'SQL' >/dev/null
INSERT INTO public.share_configs(id,resource_kind,global_access) VALUES
   ('78000000-0000-4000-8000-000000000003','document',0),
   ('78000000-0000-4000-8000-000000000004','document',2);
INSERT INTO public.document_tags(id,user_id,name,share_id,share_kind) VALUES
   (:'owned',:'owner','Synthetic owner folder','78000000-0000-4000-8000-000000000003','document'),
   (:'received',:'reader','Synthetic reader folder','78000000-0000-4000-8000-000000000004','document');
INSERT INTO public.share_grants(id,share_id,user_id,can_write)
VALUES (gen_random_uuid(),'78000000-0000-4000-8000-000000000003',:'reader',false);
SQL

root='{"tag_id":null,"at_root":true}'
empty='{"tag_id":null}'
own_tag="{\"tag_id\":\"$owner_folder\"}"
foreign_tag="{\"tag_id\":\"$reader_folder\"}"
personal_root="{\"classification\":\"root\",\"document_ids\":[\"$classification_id\"]}"
classification_before=$(document_sql -c "SELECT revision,content_hash,updated_at,lock_version FROM documents WHERE id='$classification_id'")

test "$(document_status "$document_collection/tags")" = 401
owner_tags=$(document_http --fail "${document_owner[@]}" "$document_collection/tags")
reader_tags=$(document_http --fail "${document_reader[@]}" "$document_collection/tags")
[[ "$owner_tags" == *"$owner_folder"* && "$owner_tags" != *"$reader_folder"* ]]
[[ "$reader_tags" == *"$reader_folder"* && "$reader_tags" != *"$owner_folder"* ]]
test "$(document_status "${document_reader[@]}" "${document_json[@]}" -X PUT -d "$root" "$classification_uri")" = 403
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -X PUT -d '{"at_root":true}' "$classification_uri")" = 422
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -X PUT -d "$root" "$classification_uri")" = 204
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -X PUT -d "$root" "$classification_uri")" = 204
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -X PUT -d "$foreign_tag" "$classification_uri")" = 404
[[ "$(document_http --fail "${document_owner[@]}" "${document_json[@]}" -d "$personal_root" "$document_collection/library")" == *"$classification_id"* ]]
test "$(document_sql -c "SELECT revision,content_hash,updated_at,lock_version FROM documents WHERE id='$classification_id'")" = "$classification_before"

# An owner's folder propagates its read grant. A recipient's placement in
# their own globally writable folder must never publish the received document.
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -X PUT -d "$own_tag" "$classification_uri")" = 204
[[ "$(document_http --fail "${document_reader[@]}" "$document_collection/$classification_id")" == *'"can_write":false'* ]]
owner_sharing=$(document_http --fail "${document_owner[@]}" "$document_collection/$classification_id/sharing")
reader_sharing=$(document_http --fail "${document_reader[@]}" "$document_collection/$classification_id/sharing")
[[ "$owner_sharing" == *'"can_manage":true'* && "$reader_sharing" == *'"can_manage":false'* && "$reader_sharing" == *'"options":[]'* ]]
[[ "$(document_http --fail "${document_owner[@]}" "$document_collection/tags/$owner_folder/sharing")" == *'"can_manage":true'* ]]
test "$(document_status "${document_reader[@]}" "$document_collection/tags/$owner_folder/sharing")" = 404
test "$(document_status "${document_reader[@]}" "${document_json[@]}" -X PUT -d "$foreign_tag" "$classification_uri")" = 204
test "$(document_sql -c "SELECT s.global_access FROM documents d JOIN share_configs s ON s.id=d.share_id WHERE d.id='$classification_id'")" = 0
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -X PUT -d "$empty" "$classification_uri")" = 204
test "$(document_status "${document_reader[@]}" "$document_collection/$classification_id")" = 403
test "$(document_status "${document_reader[@]}" "$document_collection/$classification_id/sharing")" = 404
test "$(document_status "${document_reader[@]}" "${document_json[@]}" -X PUT -d "$root" "$classification_uri")" = 403
test "$(document_sql -c "SELECT tag_id FROM document_tag_assignments WHERE document_id='$classification_id'")" = "$reader_folder"
[[ "$(document_http --fail "${document_owner[@]}" "${document_json[@]}" -d "$personal_root" "$document_collection/library")" == *'"entries":[]'* ]]
test "$(document_sql -c "SELECT revision,content_hash FROM documents WHERE id='$classification_id'")" = "$(cut -d'|' -f1,2 <<<"$classification_before")"
echo 'Document placement passed for personal catalogue, explicit root, folder inheritance, live revocation and isolation.'

# Actual folder endpoints, including private hierarchy and legacy inherited rights.
folders_uri="$document_collection/tags"
owner_write() { document_http --fail "${document_owner[@]}" "${document_json[@]}" "$@"; }
tree=$(owner_write -d '{"name":"  Synthetic hierarchy  ","icon":"folder:green"}' "$folders_uri")
tree_id=$(new_id <<<"$tree")
[[ "$tree" == *'"name":"Synthetic hierarchy"'* && "$tree_id" =~ ^[0-9a-f-]{36}$ ]]
leaf=$(owner_write -d "{\"name\":\"Synthetic nested folder\",\"parent_id\":\"$tree_id\"}" "$folders_uri")
leaf_id=$(new_id <<<"$leaf")
[[ "$leaf" == *'"icon":"folder:green"'* && "$leaf_id" =~ ^[0-9a-f-]{36}$ ]]
test "$(document_status "${document_reader[@]}" "${document_json[@]}" -d "{\"name\":\"Denied\",\"parent_id\":\"$tree_id\"}" "$folders_uri")" = 404
test "$(document_status "${document_reader[@]}" -X DELETE "$folders_uri/$tree_id?confirmed=true")" = 404
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -X PUT -d "{\"name\":\"Cycle\",\"parent_id\":\"$leaf_id\"}" "$folders_uri/$tree_id")" = 422
[[ "$(owner_write -X PUT -d "{\"name\":\"Synthetic renamed\",\"parent_id\":\"$tree_id\",\"icon\":null}" "$folders_uri/$leaf_id")" == *'"icon":null'* ]]
[[ "$(owner_write -X PUT -d "{\"name\":\"Synthetic moved\",\"parent_id\":\"$owner_folder\"}" "$folders_uri/$tree_id")" == *"$owner_folder"* ]]
test "$(document_status "${document_owner[@]}" -X PUT "$classification_uri/$leaf_id")" = 204
test "$(document_status "${document_reader[@]}" "$document_collection/$classification_id")" = 200
test "$(document_status "${document_owner[@]}" -X DELETE "$classification_uri/$leaf_id")" = 204
test "$(document_status "${document_reader[@]}" "$document_collection/$classification_id")" = 403
test "$(document_status "${document_owner[@]}" -X PUT "$classification_uri/$leaf_id")" = 204
[[ "$(owner_write -X DELETE "$folders_uri/$tree_id")" == '{"deleted":false,"tag_count":2,"document_count":1}' ]]
test "$(document_status "${document_reader[@]}" "$document_collection/$classification_id")" = 200
[[ "$(owner_write -X DELETE "$folders_uri/$tree_id?confirmed=true")" == '{"deleted":true,"tag_count":2,"document_count":1}' ]]
test "$(document_status "${document_reader[@]}" "$document_collection/$classification_id")" = 403
test "$(document_status "${document_owner[@]}" "$document_collection/$classification_id")" = 200
test "$(document_sql -c "SELECT tag_id FROM document_tag_assignments WHERE document_id='$classification_id'")" = "$reader_folder"

parent_id=$(new_document "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Synthetic document parent\"}" | new_id)
parent_body="{\"parent_document_id\":\"$parent_id\"}"
child_body="{\"parent_document_id\":\"$classification_id\"}"
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -X PUT -d "$parent_body" "$document_collection/$classification_id/parent")" = 204
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -X PUT -d "$child_body" "$document_collection/$parent_id/parent")" = 422
[[ "$(owner_write -d "$parent_body" "$document_collection/library")" == *"$classification_id"* ]]
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -X PUT -d '{"parent_document_id":null}' "$document_collection/$classification_id/parent")" = 204
[[ "$(owner_write -d "$parent_body" "$document_collection/library")" == *'"entries":[]'* ]]

icon_svg=$(printf '%s' '<svg xmlns="http://www.w3.org/2000/svg"><path d="M1 1L4 6"/></svg>' | base64 -w0)
icon_body="{\"name\":\"Synthetic SVG\",\"data\":\"data:image/svg+xml;base64,$icon_svg\"}"
owner_icon=$(owner_write -d "$icon_body" "$document_collection/tag-icons")
[[ "$owner_icon" == *"$icon_svg"* ]]
test "$(owner_write -d "$icon_body" "$document_collection/tag-icons")" = "$owner_icon"
test "$(document_http --fail "${document_reader[@]}" "$document_collection/tag-icons")" = '[]'
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -d '{"name":"Invalid icon","data":"data:image/svg+xml;base64,!"}' "$document_collection/tag-icons")" = 422
personal_document_icon='{"icon":"emoji:1F680"}'
resolve_ids="{\"document_ids\":[\"$classification_id\"]}"
test "$(owner_write -X PUT -d "$personal_document_icon" "$document_collection/$classification_id/icon")" = "$personal_document_icon"
[[ "$(owner_write -d "$resolve_ids" "$document_collection/icons/resolve")" == *'emoji:1F680'* ]]
test "$(document_http --fail "${document_reader[@]}" "${document_json[@]}" -d "$resolve_ids" "$document_collection/icons/resolve")" = '{}'
test "$(document_sql -c "SELECT revision,content_hash FROM documents WHERE id='$classification_id'")" = "$(cut -d'|' -f1,2 <<<"$classification_before")"
echo 'Document folder CRUD, safe icons, single-folder assignment and subdocuments passed.'

facet_id=$(new_document "{\"owner_kind\":\"agent\",\"owner_id\":$document_agent,\"actor_agent_id\":$document_agent,\"title\":\"Synthetic scoped facets\",\"folder\":\"Synthetic/A\"}" | new_id)
document_sql -q -c "UPDATE documents SET keywords='[\"alpha facet\",\"Zulu facet\",\"alpha facet\"]'::jsonb WHERE id='$facet_id'; UPDATE documents SET keywords='[\"private facet\"]'::jsonb WHERE id='$classification_id'" >/dev/null
test "$(document_http --fail "${document_reader[@]}" "$document_collection/keywords?agent_id=$document_agent")" = '["alpha facet","Zulu facet"]'
test "$(document_http --fail "${document_reader[@]}" "$document_collection/folders?agent_id=$document_agent")" = '["Synthetic/A"]'
[[ "$(document_http --fail "${document_reader[@]}" "$document_collection/folders?agent_id=$document_agent&details=true")" == *'"path":"Synthetic"'*'"path":"Synthetic/A"'* ]]
test "$(document_status "${document_reader[@]}" "$document_collection/keywords?agent_id=0")" = 422
echo 'Document keyword and logical-folder facets passed under the live Agent scope.'
