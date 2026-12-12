# The existing team fixture has an active human member and no manager.
(
    set -euo pipefail
    budget="$auth_origin/llm-budget"
    policy="$budget/policies/$other_id"
    credits="$budget/grants/$other_id"
    manager="$auth_origin/teams/$team/manager"
    membership="$auth_origin/teams/$team/humans/$admin_id"
    limits='{"session_limit":"0","weekly_limit":null,"monthly_limit":"11.25"}'
    request='{"period":"session","amount":"2.50"}'
    grant='{"period":"session","amount":"1","operation_id":"adf882cb-bb30-489b-a5e4-13721bb86470"}'
    approve='{"decision":"approved"}'
    test "$(auth_status "$budget/me")" = 401
    test "$(auth_status -X PUT "${other_bearer[@]}" "${json[@]}" -d "$limits" "$policy")" = 403
    test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d "$limits" "$policy")" = 204
    test "$(auth_status "${other_bearer[@]}" "${json[@]}" -d "$request" "$budget/requests")" = 409
    test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"present":true}' "$membership")" = 204
    test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d "{\"user_id\":$admin_id}" "$manager")" = 204
    member_budget=$(auth_http --fail "${other_bearer[@]}" "$budget/me")
    [[ "$member_budget" == *'"can_request_credit":true'* && "$member_budget" == *'"limit":"11.250000"'* ]]
    test "$(auth_status "${other_bearer[@]}" "$budget/managed?configure=true")" = 403
    test "$(auth_status "${admin[@]}" "$budget/managed?page_size=500")" = 200
    submit_request() {
        auth_http --fail "${other_bearer[@]}" "${json[@]}" -d "$request" "$budget/requests" | auth_value id
    }
    id=$(submit_request)
    [[ "$id" =~ ^[a-f0-9-]{36}$ && "$(submit_request)" = "$id" ]]
    review="$budget/requests/$id/review"
    test "$(auth_status "${other_bearer[@]}" "${json[@]}" -d "$approve" "$review")" = 404
    test "$(auth_status "${admin[@]}" "${json[@]}" -d "$approve" "$review")" = 409
    auth_db -c "UPDATE llm_user_budgets SET session_started_at=now() WHERE user_id=$other_id" >/dev/null
    # Race two independent HTTP requests. Both callers see the committed result.
    approve_request() {
        test "$(auth_status "${admin[@]}" "${json[@]}" -d "$approve" "$review")" = 204
    }
    approve_request & first=$!
    approve_request
    wait "$first"
    test "$(auth_status "${admin[@]}" "${json[@]}" -d '{"decision":"rejected"}' "$review")" = 409
    for _ in 1 2; do
        test "$(auth_status "${admin[@]}" "${json[@]}" -d "$grant" "$credits")" = 204
    done
    test "$(auth_db -c "SELECT count(*)=2 AND sum(amount)=3.5 FROM llm_credit_grants WHERE user_id=$other_id")" = t
    test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d "{\"user_id\":$other_id}" "$manager")" = 204
    test "$(auth_status "${admin[@]}" "${json[@]}" -d "$grant" "$credits")" = 404
    test "$(auth_status "${admin[@]}" "${json[@]}" -d "$approve" "$review")" = 404
    test "$(auth_status -X PUT "${admin[@]}" "${json[@]}" -d '{"present":false}' "$membership")" = 204
)
