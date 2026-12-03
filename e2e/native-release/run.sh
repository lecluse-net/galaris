#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 4 ]]; then
  printf 'Usage: bash bin/test-e2e.sh --native-release-first-chat BACKEND_IMAGE_ID FRONTEND_IMAGE_ID PLAYWRIGHT_IMAGE_ID POSTGRES_IMAGE_ID [--with-response|--with-standard-chat] [--project=chromium|firefox|webkit]\n' >&2
  exit 2
fi

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.."
export NATIVE_RELEASE_BACKEND_IMAGE=$1 NATIVE_RELEASE_FRONTEND_IMAGE=$2
export NATIVE_RELEASE_RUNNER_IMAGE=$3 NATIVE_RELEASE_DATABASE_IMAGE=$4
shift 4
browser=--project=chromium
with_response=0
with_standard_chat=0
for argument in "$@"; do
  case "$argument" in
    --project=chromium|--project=firefox|--project=webkit) browser=$argument ;;
    --with-response) with_response=1 ;;
    --with-standard-chat) with_standard_chat=1 ;;
    *) printf 'Unknown native release E2E option: %s\n' "$argument" >&2; exit 2 ;;
  esac
done
if [[ $with_response == 1 && $with_standard_chat == 1 ]]; then
  printf 'Choose either the configured text-only route or the unchanged installation profile.\n' >&2
  exit 2
fi
export NATIVE_RELEASE_WITH_STANDARD_CHAT=$with_standard_chat

umask 077
project="galaris-native-release-e2e-$$"
export NATIVE_RELEASE_ARTIFACTS="$PWD/artifacts/e2e-native-release/$(date -u +%Y%m%dT%H%M%SZ)-$$"
mkdir -p "$NATIVE_RELEASE_ARTIFACTS"
summary="$NATIVE_RELEASE_ARTIFACTS/summary.txt"
compose=(docker compose --env-file /dev/null --project-name "$project" --file e2e/native-release/compose.yaml)
services=(db frontend backend)
if [[ $with_response == 1 || $with_standard_chat == 1 ]]; then
  compose+=(--file e2e/native-release/response.compose.yaml)
  services+=(provider)
fi
stage=images
started=false
finish() {
  local result=$?
  trap - EXIT
  if "$started"; then
    if ! "${compose[@]}" logs --no-color "${services[@]}" > "$NATIVE_RELEASE_ARTIFACTS/services.log" 2>&1; then
      printf 'Service log collection failed. See %s/services.log\n' "$NATIVE_RELEASE_ARTIFACTS" >&2
      if [[ $result == 0 ]]; then result=1; fi
    fi
    if ! "${compose[@]}" down --volumes > "$NATIVE_RELEASE_ARTIFACTS/teardown.log" 2>&1; then
      printf 'Isolated teardown failed. See %s/teardown.log\n' "$NATIVE_RELEASE_ARTIFACTS" >&2
      if [[ $result == 0 ]]; then result=1; fi
    fi
  fi
  printf 'Stage: %s\nExit status: %s\n' "$stage" "$result" | tee -a "$summary"
  printf 'Artifacts: %s\n' "$NATIVE_RELEASE_ARTIFACTS"
  exit "$result"
}
trap finish EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

printf 'Scope: fresh native installation, first signup, first private Chat room and reload (not the full release gate)\nBrowser: %s\n' "${browser#--project=}" | tee "$summary"
if [[ $with_response == 1 ]]; then
  printf 'Extension: real Agent, LLM Profile, Params, Skill, provider credential and tool policy APIs; fixture-only provider loopback URL; first response and refresh without replay.\n' | tee -a "$summary"
fi
if [[ $with_standard_chat == 1 ]]; then
  printf 'Extension: standard Chat with the original bootstrap assistant, Decision model, Skills, Params and authorizations; only the OpenRouter URL is local to the fixture.\n' | tee -a "$summary"
fi
sha256sum bin/test-e2e.sh e2e/playwright.config.mjs back/app/services/conversation_tool_catalog.json \
  e2e/native-release/{run.sh,compose.yaml,response.compose.yaml,playwright.config.mjs,first-chat.spec.mjs,first-chat-reply.spec.mjs,journey.mjs,openrouter.mjs,response-provider-loopback.sql,response-policy-proof.sql,response-model-proof.sql,response-receipt.sql} \
  e2e/native-release/{standard-chat.spec.mjs,standard-openrouter.mjs,standard-bootstrap-proof.sql,standard-journal-proof.sql} \
  > "$NATIVE_RELEASE_ARTIFACTS/test-inputs.sha256"
for component in BACKEND FRONTEND RUNNER DATABASE; do
  variable="NATIVE_RELEASE_${component}_IMAGE"
  image=${!variable}
  if [[ ! "$image" =~ ^sha256:[0-9a-f]{64}$ ]]; then
    printf '%s must be an immutable local sha256 image ID.\n' "$component" >&2
    exit 2
  fi
  test "$(docker image inspect --format '{{.Id}}' "$image")" = "$image"
  printf '%s: %s\n' "$component" "$image" | tee -a "$summary"
done
if [[ "$(docker image inspect --format '{{json .Config.Entrypoint}}' "$NATIVE_RELEASE_BACKEND_IMAGE")" != '["/usr/local/bin/galaris-runtime","serve-native-http"]' ]]; then
  printf 'Backend must be the packaged native HTTP candidate.\n' >&2
  exit 2
fi

stage=bootstrap
started=true
"${compose[@]}" up -d --no-build --pull never --wait --wait-timeout 180 "${services[@]}" 2>&1 | tee "$NATIVE_RELEASE_ARTIFACTS/bootstrap.log"
for service in "${services[@]}"; do
  case "$service" in
    db) image=$NATIVE_RELEASE_DATABASE_IMAGE ;;
    frontend) image=$NATIVE_RELEASE_FRONTEND_IMAGE ;;
    backend) image=$NATIVE_RELEASE_BACKEND_IMAGE ;;
    provider) image=$NATIVE_RELEASE_RUNNER_IMAGE ;;
  esac
  container=$("${compose[@]}" ps -q "$service")
  test "$(docker inspect --format '{{.Image}}' "$container")" = "$image"
done
# The running package, not just its image manifest, must answer as the Rust runtime.
"${compose[@]}" exec -T backend /bin/sh -eu -c '
  test "$(readlink /proc/1/exe)" = /usr/local/bin/galaris-runtime
  if command -v python || command -v python3; then exit 1; fi
  printf "PID 1 is galaris-runtime and no Python interpreter is on PATH.\n"
' > "$NATIVE_RELEASE_ARTIFACTS/runtime.log" 2>&1

browser_test() {
  local spec=$1 phase=$2
  "${compose[@]}" run --rm --no-deps --pull never -T \
    -e "NATIVE_RELEASE_WITH_RESPONSE=$with_response" -e "NATIVE_RELEASE_WITH_STANDARD_CHAT=$with_standard_chat" \
    -e "NATIVE_RELEASE_PHASE=$phase" runner \
    xvfb-run -a ./node_modules/.bin/playwright test --config=native-release/playwright.config.mjs "$browser" "$spec" \
    2>&1 | tee "$NATIVE_RELEASE_ARTIFACTS/$phase.log"
}
pg() {
  "${compose[@]}" exec -T db psql -X -v ON_ERROR_STOP=1 -qAt -U synthetic -d native_release_e2e "$@"
}

stage=browser
browser_test first-chat.spec.mjs browser

if [[ $with_standard_chat == 1 ]]; then
  stage=standard-fixture-provider-loopback
  pg < e2e/native-release/response-provider-loopback.sql 2>&1 | tee "$NATIVE_RELEASE_ARTIFACTS/fixture.log"
  stage=standard-bootstrap-profile-proof
  pg < e2e/native-release/standard-bootstrap-proof.sql | tee "$NATIVE_RELEASE_ARTIFACTS/standard-before.json"
  jq -e '.assistant == "galaris" and .decision_model == "typesafe/jev-1.13" and .topic_creation_mode == "propose"
    and .topic_effort == "none" and .conversation_effort == "low" and (.skills | length > 0) and (.connections | length > 0)' \
    "$NATIVE_RELEASE_ARTIFACTS/standard-before.json" >/dev/null
  stage=standard-response
  result=0
  browser_test standard-chat.spec.mjs standard || result=$?
  if ! pg < e2e/native-release/standard-journal-proof.sql > "$NATIVE_RELEASE_ARTIFACTS/standard-journal.json"; then
    printf 'Standard Chat journal readback failed.\n' >&2
    if [[ $result == 0 ]]; then result=1; fi
  fi
  if ! pg < e2e/native-release/standard-bootstrap-proof.sql > "$NATIVE_RELEASE_ARTIFACTS/standard-after.json"; then
    printf 'Standard Chat profile readback failed.\n' >&2
    if [[ $result == 0 ]]; then result=1; fi
  fi
  if [[ $result != 0 ]]; then exit "$result"; fi
  stage=standard-readback
  diff -u "$NATIVE_RELEASE_ARTIFACTS/standard-before.json" "$NATIVE_RELEASE_ARTIFACTS/standard-after.json"
  jq -e '.transcript_messages == 4 and .successful_rounds == 2 and .expended_rounds == 2
    and .text_turns == 3 and .decision_calls == 0 and .voice_calls == 0 and .journaled_calls == 4
    and .topic_calls == 1 and .topic_receipts == 1 and .topic_choices == 1 and .topic_rejections == 1
    and .topics_created == 0 and .topic_assignments == 0 and .permits == 0' \
    "$NATIVE_RELEASE_ARTIFACTS/standard-journal.json" >/dev/null
  stage=complete
  exit 0
fi

if [[ $with_response == 1 ]]; then
  stage=fixture-provider-loopback
  pg < e2e/native-release/response-provider-loopback.sql 2>&1 | tee "$NATIVE_RELEASE_ARTIFACTS/fixture.log"
  stage=dialogue-refuses-open-tools
  browser_test first-chat-reply.spec.mjs closed-tools
  stage=public-tool-policy-proof
  policies=$(pg -v "catalogue=$(< back/app/services/conversation_tool_catalog.json)" < e2e/native-release/response-policy-proof.sql)
  printf 'Declared tools|still available|unclosed scopes\n%s\n' "$policies" | tee "$NATIVE_RELEASE_ARTIFACTS/tool-policy-proof.txt"
  [[ "$policies" =~ ^[1-9][0-9]*\|0\|$ ]]
  stage=installed-model-proof
  pg < e2e/native-release/response-model-proof.sql | tee "$NATIVE_RELEASE_ARTIFACTS/installed-model-proof.json"
  stage=first-response
  browser_test first-chat-reply.spec.mjs reply
  stage=response-readback
  receipt=$(pg < e2e/native-release/response-receipt.sql)
  printf 'Inbound|outbound linked to first input|successful round|exact completed LLM receipt|physical LLM calls\n%s\n' "$receipt" | tee "$NATIVE_RELEASE_ARTIFACTS/response-receipt.txt"
  test "$receipt" = '1|1|1|1|1'
fi

stage=readback
receipt=$(pg <<'SQL'
BEGIN READ ONLY;
SELECT (SELECT count(*) FROM public.users),
       (SELECT count(*) FROM public.assignments AS a JOIN public.roles AS r ON r.id = a.role_id
         JOIN public.users AS u ON u.id = a.user_id
         WHERE a.is_default AND r.code = 'admin' AND u.email = 'first-install@example.com'),
       (SELECT count(*) FROM public.messenger_rooms WHERE label = 'First native release conversation' AND kind = 'direct'),
       (SELECT count(*) FROM public.llm_calls);
COMMIT;
SQL
)
printf 'Users|default admin|private fixture rooms|LLM calls\n%s\n' "$receipt" | tee "$NATIVE_RELEASE_ARTIFACTS/database-receipt.txt"
test "$receipt" = "1|1|1|$with_response"

stage=complete
