# Reuse the disposable store marker prepared by document-source.sh.
attachment_id=79000000-0000-4000-8000-000000000001
retained_id=79000000-0000-4000-8000-000000000002
data_attachment=79000000-0000-4000-8000-000000000003
text_parent=$(new_document "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Synthetic Text manifest\"}" | new_id)
data_parent=$(new_document "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Synthetic Data manifest\",\"document_format\":\"data\"}" | new_id)
[[ "$text_parent" =~ ^[0-9a-f-]{36}$ && "$data_parent" =~ ^[0-9a-f-]{36}$ ]]
document_sql -q -v file="$attachment_id" -v retained="$retained_id" -v native="$data_attachment" +    -v text="$text_parent" -v data="$data_parent" <<'SQL' >/dev/null
INSERT INTO public.files(id,name,media_type,size_bytes,sha256,backend,storage_key)
SELECT v,'Current file name.txt','text/plain',3,encode(sha256(convert_to('abc','UTF8')),'hex'),'disk','79/00/' || v
FROM unnest(ARRAY[:'file'::uuid,:'retained'::uuid]) v;
INSERT INTO public.document_attachments(id,document_id,active) VALUES
  (:'file',:'text',true),(:'retained',:'text',false);
UPDATE public.documents SET metadata=jsonb_build_object(
  'document_attachments',jsonb_build_array(jsonb_build_object(
      'id',:'file'::text,'name','Old name.txt','media_type','text/plain','size_bytes',3,'created_at','2026-01-01T10:00:00Z')),
  'retained_document_attachments',jsonb_build_array(jsonb_build_object(
      'id',:'retained'::text,'name','Older name.txt','media_type','text/plain','size_bytes',3,'created_at','2025-01-01T10:00:00Z'))
) WHERE id=:'text';
INSERT INTO public.dataset_attachments(id,dataset_id,uri,name,media_type,size_bytes,file_id)
VALUES (:'native',:'data','file://' || :'file','Data import name.txt','text/plain',3,:'file');
SQL
"${compose[@]}" exec -T backend sh -ec '
  mkdir -p "$GALARIS_FILE_ROOT/79/00"
  printf abc > "$GALARIS_FILE_ROOT/79/00/$1"
  printf abc > "$GALARIS_FILE_ROOT/79/00/$2"
' _ "$attachment_id" "$retained_id"
text_list=$(document_http --fail "${document_owner[@]}" "$document_collection/$text_parent/attachments")
[[ "$text_list" == *"$attachment_id"* && "$text_list" == *'Current file name.txt'* && "$text_list" != *"$retained_id"* ]]
data_list=$(document_http --fail "${document_owner[@]}" "$document_collection/$data_parent/attachments")
[[ "$data_list" == *"$data_attachment"* && "$data_list" == *'Current file name.txt'* ]]
test "$(document_status "${document_owner[@]}" "$document_collection/$data_parent/attachments/$attachment_id/info")" = 404
[[ "$(document_http --fail "${document_owner[@]}" "$document_collection/$data_parent/attachments/$data_attachment/info")" == *"$data_attachment"* ]]
[[ "$(document_http --fail "${document_owner[@]}" "$document_collection/$text_parent/attachments/$retained_id/info")" == *"$retained_id"* ]]
test "$(document_status "${document_reader[@]}" "$document_collection/$text_parent/attachments")" = 403
# Data attachment lookups conceal inaccessible parents just like missing attachments.
test "$(document_status "${document_reader[@]}" "$document_collection/$data_parent/attachments/$data_attachment/info")" = 404
echo 'Document and folder sharing reads, active and retained Text attachments, and native Data attachment metadata passed.'
