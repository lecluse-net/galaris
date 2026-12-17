# Run in the disposable Rust stack. Only synthetic accounts and documents are used.
document_origin=http://127.0.0.1:8000/api
document_http() {
    "${compose[@]}" exec -T backend curl --silent --show-error --max-time 10 "$@"
}
document_sql() {
    "${compose[@]}" exec -T postgres psql -XAt -v ON_ERROR_STOP=1 -U rust_test -d "${RESTORE_TEST_DATABASE:-rust_test}" "$@"
}
document_status() { document_http -o /dev/null -w '%{http_code}' "$@"; }
document_token() { sed -n 's/.*"access_token":"\([^"]*\)".*/\1/p'; }

document_json=(-H 'Content-Type: application/json')
document_owner_json='{"email":"document-owner@example.com","password":"Synthetic!Document42"}'
document_reader_json='{"email":"document-reader@example.com","password":"Synthetic!Document53"}'
test "$(document_status "${document_json[@]}" -d "$document_owner_json" "$document_origin/auth/register")" = 201
document_owner_token=$(document_http --fail "${document_json[@]}" -d "$document_owner_json" "$document_origin/auth/login-json" | document_token)
test -n "$document_owner_token"
document_owner=(-H "Authorization: Bearer $document_owner_token")
test "$(document_status "${document_owner[@]}" "${document_json[@]}" -d "$document_reader_json" "$document_origin/auth/users")" = 201
document_reader_token=$(document_http --fail "${document_json[@]}" -d "$document_reader_json" "$document_origin/auth/login-json" | document_token)
test -n "$document_reader_token"
document_reader=(-H "Authorization: Bearer $document_reader_token")
