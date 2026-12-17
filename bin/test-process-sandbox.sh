#!/usr/bin/env bash
# Run only these synthetic programs. No operator credentials, DB or Docker socket.
set -euo pipefail
cd "$(dirname "$0")/.."
image="galaris-process-sandbox-test-$$"
trap 'docker image rm --no-prune "$image" "$image-calculation" "$image-tests" >/dev/null' EXIT
docker build --target sandbox --tag "$image" process-runner
source bin/process-sandbox-fixture.sh
source_code='import os, socket, math
assert os.geteuid() == 65532 and not os.access("/", os.W_OK)
assert not os.path.exists("/var/run/docker.sock")
assert not os.getenv("PROCESS_PYTHON_RUNNER_TOKEN")
assert all(name == "lo" for _, name in socket.if_nameindex())
def activity(dataset, amount):
    return {"total": math.factorial(amount) + dataset["delta"]}
output = activity(dataset, dataset["amount"])'
jq -nc --arg source "$source_code" '{phase:"activity", source:$source, values:{dataset:{amount:4, delta:3},output_files:[]}, handles:{}}' |
    run_process_sandbox "$image" | jq -se 'length == 1 and .[0] == {result:{output:{total:27},output_files:[]}}'
# The sandbox sees only the opaque handle. Exercise the request/reply framing.
printf '%s\n' '{"phase":"activity","source":"output = call_service(\"lookup\", {\"key\": 5})","values":{},"handles":{"lookup":"opaque-test-handle"}}' \
    '{"status":"completed","output":{"value":42}}' |
    run_process_sandbox "$image" | jq -se 'length == 2 and (.[0].call.id | length == 36) and
        .[0].call.handle == "opaque-test-handle" and .[0].call.arguments == {key:5} and
        .[1] == {result:{output:{value:42}}}'
echo 'PASS: isolated CPython image, scalar output and capability framing'
docker build --target calculation --tag "$image-calculation" process-runner
jq -nc '{phase:"calculation",source:"output = dataset[\"x\"] > 2",values:{dataset:{x:4}},handles:{}}' |
    run_process_sandbox "$image-calculation" | jq -se '. == [{result:{output:true}}]'
echo 'PASS: restricted Monty decision'
docker build --target supervisor-tests --tag "$image-tests" process-runner
scratch=${TMPDIR:-/run/fixture}
docker run --rm --network none --read-only --cap-drop=ALL --security-opt=no-new-privileges \
    --tmpfs "$scratch:rw,noexec,nosuid,nodev,mode=0700" -e TMPDIR="$scratch" "$image-tests"
