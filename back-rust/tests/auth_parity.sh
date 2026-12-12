# Run inside auth.sh after both the administrator and an unprivileged browser
# are authenticated. All inputs are synthetic.

owner=$(auth_http --fail "${admin[@]}" "${json[@]}" -d '{"email":"resource-owner@example.com","password":"Synthetic!Owner76"}' "$auth_origin/auth/users" | auth_id)
owned_agent=$(auth_db -v owner="$owner" <<'SQL'
WITH title AS (
    INSERT INTO public.titles (label,gender) VALUES ('Synthetic owner','N') RETURNING id
)
INSERT INTO public.agents (code,user_id,title_id,first_name,last_name,deleted_at)
SELECT 'synthetic_account_owner', :owner,id,'Synthetic','Owned',clock_timestamp() FROM title
RETURNING id;
SQL
)
owned_agent=${owned_agent%%$'\n'*}
test "$(auth_status -X DELETE "${other_bearer[@]}" "$auth_origin/auth/users/$owner")" = 403
test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"language":"fr"}' "$auth_origin/auth/me")" = 200
blocked=$(auth_http -i -X DELETE "${admin[@]}" -H 'Accept-Language: en' "$auth_origin/auth/users/$owner")
[[ "$blocked" == *'409 Conflict'*'Réaffectez'* ]]
test "$(auth_db -c "SELECT user_id FROM public.agents WHERE id=$owned_agent AND deleted_at IS NOT NULL")" = "$owner"
auth_db -c "UPDATE public.agents SET user_id=$admin_id WHERE id=$owned_agent" >/dev/null
test "$(auth_status -X DELETE "${admin[@]}" "$auth_origin/auth/users/$owner")" = 204
test "$(auth_status "${admin[@]}" "$auth_origin/auth/users/$owner")" = 404
test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"language":"en"}' "$auth_origin/auth/me")" = 200

printf 'not a supported image' | {
    test "$(auth_status "${other_bearer[@]}" -F 'file=@-;filename=invalid.svg;type=image/svg+xml' "$auth_origin/auth/me/avatar")" = 400
}
printf 'not actually a PNG' | {
    test "$(auth_status "${other_bearer[@]}" -F 'file=@-;filename=invalid.png;type=image/png' "$auth_origin/auth/me/avatar")" = 400
}
png_data='iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Y9Z05sAAAAASUVORK5CYII='
avatar=$(printf '%s' "$png_data" | base64 -d | auth_http --fail "${other_bearer[@]}" -F 'file=@-;filename=avatar.png;type=image/png' "$auth_origin/auth/me/avatar")
avatar_path=$(auth_value avatar_url <<<"$avatar")
[[ "$avatar_path" == /api/auth/avatars/* ]]
test "$(auth_http --fail "${auth_origin%/api}$avatar_path" | base64 -w 0)" = "$png_data"
# Repeated form keys select the final file, including its declared type.
avatar_next=$(printf '%s' "$png_data" | base64 -d | auth_http --fail "${other_bearer[@]}" \
    -F 'file=discarded;filename=first.txt;type=text/plain' \
    -F 'file=@-;filename=next.png;type=image/png' "$auth_origin/auth/me/avatar")
avatar_next_path=$(auth_value avatar_url <<<"$avatar_next")
[[ "$avatar_next_path" == /api/auth/avatars/* && "$avatar_next_path" != "$avatar_path" ]]
test "$(auth_http --fail "${auth_origin%/api}$avatar_next_path" | base64 -w 0)" = "$png_data"
test "$(auth_status "${auth_origin%/api}$avatar_path")" = 404
[[ "$(auth_http --fail -X DELETE "${other_bearer[@]}" "$auth_origin/auth/me/avatar")" == *'"avatar_url":null'* ]]
test "$(auth_status "${auth_origin%/api}$avatar_next_path")" = 404

test "$(auth_status -X DELETE "${admin[@]}" "$auth_origin/authorize/assignments/$admin_assignment")" = 409
test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"code":"other-admin"}' "$auth_origin/authorize/roles/$admin_role")" = 409
test "$(auth_status -X DELETE "${admin[@]}" "$auth_origin/authorize/roles/$admin_role")" = 409
read_user_id=$(auth_db -c "SELECT id FROM privileges WHERE code='READ_USER'")
test "$(auth_status -X DELETE "${admin[@]}" "$auth_origin/authorize/privileges/$read_user_id")" = 409
test "$(auth_status -X DELETE "${admin[@]}" "${json[@]}" -d "{\"privilege_ids\":[$read_user_id]}" "$auth_origin/authorize/roles/$admin_role/privileges")" = 409

new_role=$(auth_http --fail "${admin[@]}" "${json[@]}" -d '{"code":"qualification-reader","display_name":"Synthetic reader"}' "$auth_origin/authorize/roles")
new_role_id=$(auth_id <<<"$new_role")
test "$(auth_status "${admin[@]}" "${json[@]}" -d '{"code":"qualification-reader"}' "$auth_origin/authorize/roles")" = 400
[[ "$(auth_http --fail -X PUT "${admin[@]}" "${json[@]}" -d '{"display_name":null}' "$auth_origin/authorize/roles/$new_role_id")" == *'"display_name":null'* ]]
[[ "$(auth_http --fail "${admin[@]}" "${json[@]}" -d "{\"privilege_ids\":[$read_user_id]}" "$auth_origin/authorize/roles/$new_role_id/privileges")" == *'"code":"READ_USER"'* ]]
[[ "$(auth_http --fail "${admin[@]}" "$auth_origin/authorize/assignment-user-options?q=other%40example.com")" == *'"email":"other@example.com"'* ]]
test "$(auth_http --fail "${admin[@]}" "$auth_origin/authorize/assignment-user-options?q=%25")" = '[]'
assignment="{\"user_id\":$other_id,\"role_id\":$new_role_id,\"is_default\":true}"
new_assignment=$(auth_http --fail "${admin[@]}" "${json[@]}" -d "$assignment" "$auth_origin/authorize/assignments")
new_assignment_id=$(auth_id <<<"$new_assignment")
test "$(auth_status "${admin[@]}" "${json[@]}" -d "$assignment" "$auth_origin/authorize/assignments")" = 400
[[ "$(auth_http --fail "${admin[@]}" "$auth_origin/authorize/assignments?skip=1&limit=1")" == *'"total":2'*'"role":{"id":'*'"code":"qualification-reader"'*'"user":{"id":'*'"email":"other@example.com"'* ]]
as_reader=$(auth_http --fail "${other_bearer[@]}" "${json[@]}" -d "{\"role_id\":$new_role_id}" "$auth_origin/authorize/switch-role" | auth_value access_token)
reader=(-H "Authorization: Bearer $as_reader")
test "$(auth_status "${reader[@]}" "$auth_origin/auth/users")" = 200
test "$(auth_status -X DELETE "${reader[@]}" "$auth_origin/authorize/assignments/$new_assignment_id")" = 403
test "$(auth_status -X DELETE "${admin[@]}" "${json[@]}" -d "{\"privilege_ids\":[$read_user_id]}" "$auth_origin/authorize/roles/$new_role_id/privileges")" = 200
test "$(auth_status "${reader[@]}" "$auth_origin/auth/users")" = 403
test "$(auth_status -X DELETE "${admin[@]}" "$auth_origin/authorize/assignments/$new_assignment_id")" = 204
test "$(auth_status -X DELETE "${admin[@]}" "$auth_origin/authorize/roles/$new_role_id")" = 204

list_a=$(auth_http --fail "${admin[@]}" "${json[@]}" -d '{"display_name":"Synthetic A"}' "$auth_origin/authorize/privilege-lists" | auth_id)
list_b=$(auth_http --fail "${admin[@]}" "${json[@]}" -d '{"display_name":"Synthetic B"}' "$auth_origin/authorize/privilege-lists" | auth_id)
privilege=$(auth_http --fail "${admin[@]}" "${json[@]}" -d "{\"code\":\"QUALIFICATION_PERMISSION\",\"privilege_list_id\":$list_a}" "$auth_origin/authorize/privileges" | auth_id)
test "$(auth_status "${admin[@]}" "${json[@]}" -d '{"code":"QUALIFICATION_PERMISSION"}' "$auth_origin/authorize/privileges")" = 400
privilege_ids="{\"privilege_ids\":[$privilege]}"
[[ "$(auth_http --fail "${admin[@]}" "${json[@]}" -d "$privilege_ids" "$auth_origin/authorize/privilege-lists/$list_b/privileges")" == *'"code":"QUALIFICATION_PERMISSION"'* ]]
[[ "$(auth_http --fail -X DELETE "${admin[@]}" "${json[@]}" -d "$privilege_ids" "$auth_origin/authorize/privilege-lists/$list_a/privileges")" == *'"privileges":[]'* ]]
[[ "$(auth_http --fail -X PUT "${admin[@]}" "${json[@]}" -d '{"display_name":"Synthetic renamed"}' "$auth_origin/authorize/privilege-lists/$list_b")" == *'"display_name":"Synthetic renamed"'*'"code":"QUALIFICATION_PERMISSION"'* ]]
test "$(auth_status -X DELETE "${admin[@]}" "$auth_origin/authorize/privilege-lists/$list_b")" = 204
test "$(auth_db -c "SELECT privilege_list_id IS NULL FROM privileges WHERE id=$privilege")" = t
test "$(auth_status -X DELETE "${admin[@]}" "$auth_origin/authorize/privileges/$privilege")" = 204

model_profile=$(auth_db -c 'SELECT id FROM llm_profiles ORDER BY id LIMIT 1')
[[ "$model_profile" =~ ^[0-9]+$ ]]
[[ "$(auth_http --fail "${other_bearer[@]}" "$auth_origin/llm/me/options?include_native_voices=false")" == *'"profiles":['*'"native_voices":[]'* ]]
test "$(auth_status "${other_bearer[@]}" "$auth_origin/llm/users/$admin_id/preferences")" = 403
test "$(auth_status -X PUT "${other_bearer[@]}" "${json[@]}" -d '{"voice_mode":"realtime","voice_code":"synthetic"}' "$auth_origin/llm/me/preferences")" = 422
[[ "$(auth_http --fail -X PUT "${other_bearer[@]}" "${json[@]}" -d "{\"profile_id\":$model_profile}" "$auth_origin/llm/me/preferences")" == *"\"profile_id\":$model_profile"* ]]
test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"display_name":"Did not commit","settings":{"models":{"profile_id":2147483647}}}' "$auth_origin/auth/users/$other_id")" = 400
[[ "$(auth_http --fail "${admin[@]}" "$auth_origin/auth/users/$other_id")" == *'"display_name":"Synthetic Update"'* ]]
[[ "$(auth_http --fail "${admin[@]}" "$auth_origin/llm/users/$other_id/preferences")" == *"\"profile_id\":$model_profile"* ]]
test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"settings":{"models":{}}}' "$auth_origin/auth/users/$other_id")" = 200
[[ "$(auth_http --fail "${other_bearer[@]}" "$auth_origin/llm/me/preferences")" == *'"profile_id":null'* ]]
test "$(auth_status "${admin[@]}" "${json[@]}" -d '{"email":"rollback@example.com","password":"Synthetic!Rollback19","settings":{"models":{"profile_id":2147483647}}}' "$auth_origin/auth/users")" = 400
test "$(auth_db -c "SELECT count(*) FROM users WHERE email='rollback@example.com'")" = 0

team=$(auth_db -c "INSERT INTO agent_groups(name) VALUES ('Synthetic team') RETURNING id" | sed -n '1p')
member_path="$auth_origin/teams/$team/humans/$other_id"
test "$(auth_status "${other_bearer[@]}" "$auth_origin/teams")" = 403
test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d "{\"user_id\":$other_id}" "$auth_origin/teams/$team/manager")" = 422
test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"present":true}' "$member_path")" = 204
[[ "$(auth_http --fail "${admin[@]}" "$auth_origin/teams/$team/humans")" == *'"label":"Synthetic Update"'* ]]
[[ "$(auth_http --fail "${other_bearer[@]}" "$auth_origin/teams/human-selection")" == "[{\"id\":$other_id,\"teams\":[{\"id\":$team,"*'"name":"Synthetic team"'* ]]
source back-rust/tests/auth_budget.sh
source back-rust/tests/auth_chatgpt.sh
test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d "{\"user_id\":$other_id}" "$auth_origin/teams/$team/manager")" = 204
[[ "$(auth_http --fail "${admin[@]}" "$auth_origin/teams?user_id=$other_id")" == *'"human_count":1'*'"manager":{'*'"label":"Synthetic Update"'* ]]
test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"present":false}' "$member_path")" = 409

echo 'Avatar, authorization catalogue, assignments, team memberships and model preferences passed.'
