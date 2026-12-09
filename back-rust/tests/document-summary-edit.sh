# Runs through the assembled Rust API in the disposable Document stack.
summary_id=$(new_document "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"Synthetic source and synopsis\"}" | new_id)
[[ "$summary_id" =~ ^[0-9a-f-]{36}$ ]]
summary_uri="$document_collection/$summary_id/summary"
editorial=(-H 'X-Editorial-Profile-Version: 1')
put_summary() { document_http --fail "${document_owner[@]}" "${document_json[@]}" "${editorial[@]}" -X PUT -d "$1" "$summary_uri"; }
summary_status() { document_status "${document_owner[@]}" "${document_json[@]}" "${editorial[@]}" -X PUT -d "$1" "$summary_uri"; }
document_sql -q -c "INSERT INTO public.document_sources(id,document_id,source_kind,source_ref)
  VALUES (gen_random_uuid(),'$summary_id','fixture','synthetic:summary-source');
  INSERT INTO public.share_grants(id,share_id,user_id,can_write)
  SELECT gen_random_uuid(),share_id,$reader_id,false FROM documents WHERE id='$summary_id'" >/dev/null
summary_before=$(document_sql -c "SELECT revision,content_hash,lock_version FROM documents WHERE id='$summary_id'")
IFS='|' read -r source_revision source_hash summary_version <<<"$summary_before"
synopsis="{\"expected_revision\":$source_revision,\"expected_lock_version\":$summary_version,\"payload\":{\"text\":\"<p>Résumé synthétique indépendant.</p>\"},\"keywords\":[\"  Manuel  \",\"manuel\"],\"temporal\":{\"month\":2,\"day\":29},\"valid_from\":\"2026-01-01T10:00:00Z\"}"
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -X PUT -d "$synopsis" "$summary_uri")" = 409
test "$(summary_status '{"media_type":"application/json"}')" = 409
test "$(summary_status '{"title":"Synthetic replacement title"}')" = 403
test "$(summary_status '{"temporal":{"year":2025,"month":2,"day":29}}')" = 422
manual=$(put_summary "$synopsis")
[[ "$manual" == *'Résumé synthétique indépendant.'* && "$manual" == *'"content_profile":"rich-text"'* &&
   "$manual" == *'"keywords":["Manuel"]'* && "$manual" == *'synthetic:summary-source'* ]]
test "$(summary_status "$synopsis")" = 409
test "$(document_status "${document_reader[@]}" "${document_json[@]}" "${editorial[@]}" -X PUT -d '{"payload":{"text":"<p>Denied edit.</p>"}}' "$summary_uri")" = 403
[[ "$(document_http --fail "${document_reader[@]}" "$summary_uri")" == *'Résumé synthétique indépendant.'* ]]
test "$(document_sql -c "SELECT revision,content_hash FROM documents WHERE id='$summary_id'")" = "$source_revision|$source_hash"
test "$(document_sql -c "SELECT summary_generated,summary_pending,temporal->>'day',search_text LIKE '%Résumé synthétique indépendant.%' FROM documents WHERE id='$summary_id'")" = 'f|f|29|t'
base64_summary=$(printf '<p>Second synopsis.</p>' | base64 -w0)
base64_body="{\"payload\":{\"base64\":\"$base64_summary\"},\"valid_from\":null,\"temporal\":null}"
[[ "$(put_summary "$base64_body")" == *'Second synopsis.'* ]]
version_after=$(document_sql -c "SELECT lock_version FROM documents WHERE id='$summary_id'")
put_summary "$base64_body" >/dev/null
test "$(document_sql -c "SELECT lock_version FROM documents WHERE id='$summary_id'")" = "$version_after"
test "$(document_sql -c "SELECT (valid_from IS NULL),(temporal IS NULL),(SELECT count(*) FROM document_revisions r WHERE r.document_id=d.id) FROM documents d WHERE id='$summary_id'")" = 't|t|1'
echo 'Manual Document summary passed for editorial negotiation, UTF-8/base64, live rights, conflicts, search, optional metadata and unchanged source.'
