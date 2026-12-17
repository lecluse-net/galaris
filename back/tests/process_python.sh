# Sourced in a fresh, private project by bin/test-back-rust.sh --process-python.
source bin/process-sandbox-fixture.sh
docker build --target sandbox --tag "$project-sandbox" process-runner
docker build --target calculation --tag "$project-calculation" process-runner
peer() { "${compose[@]}" exec -T python-peer "$@"; }
post() {
    "${compose[@]}" exec -T backend curl -sS --max-time 10 --fail-with-body \
        -H 'Content-Type: application/json' "${auth[@]}" -d "$2" "http://127.0.0.1:8000/api/$1"
}
auth=()
account='{"email":"process@example.com","password":"Synthetic!Process42","display_name":"Sandbox tester"}'
post auth/register "$account" >/dev/null
token=$(post auth/login-json "$account" | jq -er .access_token)
auth=(-H "Authorization: Bearer $token")
agent=$(database -c "SELECT value FROM params WHERE name='galaris.agent_id'")
[[ "$agent" =~ ^[0-9]+$ ]]
path=processes/internal
for scenario in success decision invalid cancel; do
    echo "Process Python scenario $scenario"
    program='import math
return {"total": math.factorial(amount) + dataset["delta"]}'
    if [[ $scenario == invalid ]]; then program='return {"total": "invalid"}'; fi
    definition=$(jq -nc --argjson agent "$agent" --arg program "$program" '{
      title:"Synthetic sandbox calculation",agent_id:$agent,owner:"agent",
      graph:{schema_version:"galaris.bpmn/v2",actors:[],variables:[
        {name:"amount",type:"int",nullable:false},{name:"delta",type:"int",nullable:false},
        {name:"total",type:"int",nullable:false}],
        nodes:[{id:"start",kind:"start",inputs:["amount","delta"]},
          {id:"calculate",kind:"python",inputs:["amount","delta"],outputs:["total"],
            config:{prompt:"",code:$program,dataset_code:true}},
          {id:"finish",kind:"end",outputs:["total"]}],
        flows:[{id:"enter",source:"start",target:"calculate"},{id:"leave",source:"calculate",target:"finish"}]}}')
    image="$project-sandbox"
    if [[ $scenario == decision ]]; then
        image="$project-calculation"
        definition=$(jq -c '.graph.nodes[1] |= (.kind="if" | .outputs=[] |
            .config={mode:"code",prompt:"",code:"return amount > dataset[\"delta\"]"}) |
            .graph.nodes[2].outputs=["amount"] | .graph.nodes += [{id:"other",kind:"end"}] |
            .graph.flows[1].condition="decision" |
            .graph.flows += [{id:"fallback",source:"calculate",target:"other"}]' <<<"$definition")
    fi
    response=$(post "$path/definitions" "$definition") || { echo "$response" >&2; exit 1; }
    code=$(jq -er .code <<<"$response")
    input=$(jq -nc --argjson agent "$agent" --arg key "sandbox-$scenario" \
        '{agent_id:$agent,idempotency_key:$key,input:{amount:{type:"int",value:4},delta:{type:"int",value:3}}}')
    launch=$(post "$path/definitions/$code/runs" "$input") || { echo "$launch" >&2; exit 1; }
    run=$(jq -er .run_id <<<"$launch")
    [[ "$run" =~ ^[0-9a-f-]{36}$ ]]
    for _ in {1..35}; do
        invocation=$(database -c "SELECT id FROM process_node_runs WHERE run_id='$run' AND node_key='calculate'")
        if [[ "$invocation" =~ ^[0-9a-f-]{36}$ ]] && peer sh -ec 'test -f "$TMPDIR/$1.retried"' sh "$invocation"; then
            break
        fi
        sleep 1
    done
    peer sh -ec 'test -f "$TMPDIR/$1.retried"' sh "$invocation"
    if [[ $scenario == cancel ]]; then
        post "$path/runs/$run/cancel" '{}' | jq -e '.status == "cancelling"'
        expected=cancelled
    else
        # The test peer has no Docker access. Relay the synthetic frame over
        # stdin, then publish the result atomically for the next TLS GET.
        peer sh -ec 'cat "$TMPDIR/$1.request"' sh "$invocation" |
            run_process_sandbox "$image" |
            peer sh -ec 'cat > "$TMPDIR/$1.frame"; mv "$TMPDIR/$1.frame" "$TMPDIR/$1.result"' sh "$invocation"
        expected=success
        if [[ $scenario == invalid ]]; then expected=error; fi
    fi
    for _ in {1..25}; do
        status=$(database -c "SELECT status FROM process_runs WHERE id='$run'")
        [[ $status == running ]] || break
        sleep 1
    done
    if [[ "$status" != "$expected" ]]; then
        database -c "SELECT status,error_code FROM process_runs WHERE id='$run'" >&2
        exit 1
    fi
    case "$scenario" in
        success)
            test "$(database -c "SELECT output->'total' = '{\"type\":\"int\",\"value\":27}'::jsonb
                FROM process_runs WHERE id='$run'")" = t
            test "$(database -c "SELECT count(*) FROM process_variable_changes WHERE run_id='$run' AND name='total'")" = 1
            post "$path/definitions/$code/runs" "$input" | jq -e --arg run "$run" '.deduplicated and .run_id == $run'
            ;;
        decision)
            test "$(database -c "SELECT output = '{\"amount\":{\"type\":\"int\",\"value\":4}}'::jsonb
                FROM process_runs WHERE id='$run'")" = t
            test "$(database -c "SELECT count(*) FROM process_node_runs WHERE run_id='$run' AND node_key='other'")" = 0
            ;;
        invalid)
            test "$(database -c "SELECT error_code FROM process_runs WHERE id='$run'")" = isolated_code_failed
            ;;
        cancel)
            peer sh -ec 'test -f "$TMPDIR/$1.cancelled"' sh "$invocation"
            post "$path/runs/$run/cancel" '{}' | jq -e '.status == "cancelled"'
            ;;
    esac
    if [[ $expected != success ]]; then
        test "$(database -c "SELECT count(*) FROM process_node_runs WHERE run_id='$run' AND node_key='finish'")" = 0
    fi
done
echo 'PASS: Rust HTTP authoring, TLS replay, CPython result, Monty decision, invalid output and confirmed cancellation'
