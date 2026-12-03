#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 3 ]]; then
    printf 'Usage: bash e2e/native-chat/run.sh NATIVE_HTTP_IMAGE PROD_FRONTEND_IMAGE PLAYWRIGHT_RUNNER_IMAGE [PLAYWRIGHT_ARGS...]\n' >&2
    exit 2
fi

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$root"

export NATIVE_CHAT_BACKEND_IMAGE=$1 NATIVE_CHAT_FRONTEND_IMAGE=$2 NATIVE_CHAT_RUNNER_IMAGE=$3
export NATIVE_CHAT_DATABASE_IMAGE=${NATIVE_CHAT_DATABASE_IMAGE:-pgvector/pgvector:pg17}
shift 3

profile=${NATIVE_CHAT_PROFILE:-reader}
case "$profile" in
    reader|switch-role|goal-dictation|room-create|agent-edit) writable=false ;;
    writer|composer|document-attachment|document-files|emoji|process-choice|deep-history|deep-live) writable=true ;;
    *) printf 'Unknown NATIVE_CHAT_PROFILE: %s\n' "$profile" >&2; exit 2 ;;
esac
export NATIVE_CHAT_PROFILE="$profile"

project="galaris-native-chat-e2e-$$"
umask 077
export NATIVE_CHAT_ARTIFACTS="$root/artifacts/e2e-native-chat/$(date -u +%Y%m%dT%H%M%SZ)-$$"
mkdir -p "$NATIVE_CHAT_ARTIFACTS"
export NATIVE_CHAT_TEST_PASSWORD="Disposable Chat fixture ${project}!"

compose=(docker compose --env-file /dev/null --project-name "$project" --file e2e/native-chat/compose.yaml)
services=(db frontend backend)
if [[ "$profile" == composer || "$profile" == document-attachment || "$profile" == deep-live ]]; then
    compose+=(--file e2e/native-chat/composer.compose.yaml)
    services+=(provider)
    if [[ "$profile" == deep-live ]]; then
        compose+=(--file e2e/native-chat/deep-live.compose.yaml)
    fi
elif [[ "$profile" == deep-history ]]; then
    # Use the normal native scheduler and its draft routes. Neither reading a
    # historical Deep receipt nor keeping an unsent draft calls a provider.
    compose+=(--file e2e/native-chat/composer.compose.yaml)
elif [[ "$profile" == goal-dictation ]]; then
    compose+=(--file e2e/native-chat/goal-dictation.compose.yaml)
    services+=(provider)
elif [[ "$profile" == process-choice ]]; then
    compose+=(--file e2e/native-chat/process-choice.compose.yaml)
fi
stage=images
cleanup() {
    local result=$?
    trap - EXIT
    "${compose[@]}" logs --no-color "${services[@]}" > "$NATIVE_CHAT_ARTIFACTS/services.log" 2>&1 || true
    if ! "${compose[@]}" down --volumes > "$NATIVE_CHAT_ARTIFACTS/teardown.log" 2>&1; then
        printf 'Isolated teardown failed. See %s/teardown.log\n' "$NATIVE_CHAT_ARTIFACTS" >&2
        if [[ $result == 0 ]]; then result=1; fi
    fi
    printf 'Stage: %s\nExit status: %s\n' "$stage" "$result" | tee -a "$NATIVE_CHAT_ARTIFACTS/summary.txt"
    printf 'Artifacts: %s\n' "$NATIVE_CHAT_ARTIFACTS"
    exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

printf 'Profile: %s\n' "$profile" | tee "$NATIVE_CHAT_ARTIFACTS/summary.txt"
for image in "$NATIVE_CHAT_BACKEND_IMAGE" "$NATIVE_CHAT_FRONTEND_IMAGE" "$NATIVE_CHAT_RUNNER_IMAGE" "$NATIVE_CHAT_DATABASE_IMAGE"; do
    image_id=$(docker image inspect --format '{{.Id}}' "$image")
    printf '%s %s\n' "$image" "$image_id" | tee -a "$NATIVE_CHAT_ARTIFACTS/summary.txt"
done
entrypoint=$(docker image inspect --format '{{json .Config.Entrypoint}}' "$NATIVE_CHAT_BACKEND_IMAGE")
if [[ "$entrypoint" != '["/usr/local/bin/galaris-runtime","serve-native-http"]' ]]; then
    printf 'Backend must be the packaged native HTTP candidate.\n' >&2
    exit 2
fi

stage=boot
"${compose[@]}" up --wait --wait-timeout 240 --pull never --no-build "${services[@]}"

pg() {
    "${compose[@]}" exec -T db psql -X -U synthetic -d native_chat_e2e -v ON_ERROR_STOP=1 "$@"
}

signup() {
    "${compose[@]}" run --rm --no-deps --pull never -T runner node --input-type=module -e '
        const response = await fetch("http://localhost:8484/api/auth/register", {
          method: "POST",
          headers: { "content-type": "application/json" },
          signal: AbortSignal.timeout(20000),
          body: JSON.stringify({
            email: process.argv[1],
            password: process.env.NATIVE_CHAT_TEST_PASSWORD,
            display_name: "Synthetic Chat browser",
            language: "en",
          }),
        })
        if (response.status !== 201) throw new Error(`Synthetic native signup returned HTTP ${response.status}`)
    ' "$1"
}

stage=signup
signup native-chat-owner@example.com 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/signup.log"
pg -c "INSERT INTO params(name, value) VALUES ('ALLOW_USER_REGISTRATION', 'true') ON CONFLICT(name) DO UPDATE SET value = EXCLUDED.value;" \
    2>&1 | tee -a "$NATIVE_CHAT_ARTIFACTS/signup.log"
signup native-chat-browser@example.com 2>&1 | tee -a "$NATIVE_CHAT_ARTIFACTS/signup.log"

if [[ "$profile" == switch-role ]]; then
    stage=roles
    pg < e2e/native-chat/switch-role.seed.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/seed.log"
elif [[ "$profile" == room-create ]]; then
    stage=room-create-seed
    pg < e2e/native-chat/room-create.seed.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/seed.log"
elif [[ "$profile" == agent-edit ]]; then
    stage=agent-edit-seed
    pg < e2e/native-chat/agent-edit.seed.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/seed.log"
else
    stage=journal
    pg -v "writable=$writable" \
        -v room_id=4c5c4065-adc0-4b9e-88eb-f05b4f7d0314 -v round_id=4c5c4065-adc0-4b9e-88eb-f05b4f7d0315 \
        < e2e/native-chat/seed.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/seed.log"
fi

if [[ "$profile" == composer || "$profile" == document-attachment || "$profile" == deep-live ]]; then
    stage=composer-seed
    pg -v room_id=4c5c4065-adc0-4b9e-88eb-f05b4f7d0320 \
        -v "builtin_tools=$(< back/app/services/conversation_tool_catalog.json)" \
        < e2e/native-chat/composer-seed.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/composer-seed.log"
fi

if [[ "$profile" == deep-live ]]; then
    stage=deep-live-seed
    pg < e2e/native-chat/deep-live.seed.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/deep-live-seed.log"
fi

if [[ "$profile" == document-attachment || "$profile" == document-files ]]; then
    stage=document-attachment-seed
    pg -v granted_doc=4c5c4065-adc0-4b9e-88eb-f05b4f7d0321 -v human_doc=4c5c4065-adc0-4b9e-88eb-f05b4f7d0322 \
        < e2e/native-chat/document-attachment.seed.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/document-attachment-seed.log"
fi

runner_options=()
if [[ "$profile" == document-files ]]; then
    stage=document-files-publication
    attachment=$("${compose[@]}" run --rm --no-deps --pull never -T runner node native-chat/document-files-upload.mjs)
    [[ "$attachment" =~ ^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$ ]]
    pg -v document_id=4c5c4065-adc0-4b9e-88eb-f05b4f7d0321 -v "attachment_id=$attachment" \
        < e2e/native-chat/document-files-retain.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/document-files-retain.log"
    runner_options+=(-e "NATIVE_DOCUMENT_FILES_ATTACHMENT=$attachment")
fi

if [[ "$profile" == goal-dictation ]]; then
    stage=goal-dictation-seed
    pg < e2e/native-chat/goal-dictation.seed.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/goal-dictation-seed.log"
fi

if [[ "$profile" == process-choice ]]; then
    stage=process-choice-seed
    pg < e2e/native-chat/process-choice.seed.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/process-choice-seed.log"
fi

if [[ "$profile" == deep-history ]]; then
    stage=deep-history-seed
    pg -v room_id=4c5c4065-adc0-4b9e-88eb-f05b4f7d0314 \
        < e2e/native-chat/deep-history.seed.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/deep-history-seed.log"
fi

durable_counts() {
    pg -qAt -c "SELECT jsonb_build_object(
        'goals', (SELECT count(*) FROM goals), 'files', (SELECT count(*) FROM files),
        'aliases', (SELECT count(*) FROM file_aliases), 'messages', (SELECT count(*) FROM messenger_messages),
        'rounds', (SELECT count(*) FROM conversation_rounds), 'permits', (SELECT count(*) FROM llm_provider_permits));"
    "${compose[@]}" exec -T backend sh -ec 'find /data/files -type f -print0 | sort -z | xargs -0r sha256sum | sha256sum'
}

if [[ "$profile" == goal-dictation || "$profile" == emoji ]]; then
    stage=durable-preflight
    durable_counts > "$NATIVE_CHAT_ARTIFACTS/durable-before.txt"
fi

stage=browser
"${compose[@]}" run --rm --no-deps --pull never -T "${runner_options[@]}" runner \
    ./node_modules/.bin/playwright test --config=native-chat/playwright.config.mjs "$@" \
    2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/browser.log"

if [[ "$profile" == goal-dictation || "$profile" == emoji ]]; then
    stage=durable-readback
    durable_counts > "$NATIVE_CHAT_ARTIFACTS/durable-after.txt"
    diff -u "$NATIVE_CHAT_ARTIFACTS/durable-before.txt" "$NATIVE_CHAT_ARTIFACTS/durable-after.txt"
fi
if [[ "$profile" == goal-dictation ]]; then
    receipts=$(pg -qAt <<'SQL'
SELECT count(*), coalesce(bool_and(
    provider_code = 'openrouter' AND effective_model = 'openai/whisper-large-v3'
    AND status = 'completed' AND agent_id IS NULL AND conversation_round_id IS NULL
    AND (usage->>'audio_bytes')::integer > 0 AND NOT (usage ? 'input_audio')
    AND position('GkXfo' IN concat(raw_response, usage::text, request_messages::text, prompt)) = 0
    AND position('"echo"' IN raw_response) = 0
), false),
string_agg(upstream_request_id, ',' ORDER BY started_at)
FROM llm_calls WHERE purpose = 'audio.transcription'
AND requester_user_id = (SELECT id FROM users WHERE email = 'native-chat-browser@example.com');
SQL
    )
    printf '%s\n' "$receipts" | tee "$NATIVE_CHAT_ARTIFACTS/voice-receipts.txt"
    [[ "$receipts" == '2|t|synthetic-goal-microphone-1,synthetic-goal-microphone-2' ]]
elif [[ "$profile" == emoji ]]; then
    usages=$(pg -qAt -c "SELECT emoji, usage_count FROM chat_emoji_usages WHERE user_id = (SELECT id FROM users WHERE email = 'native-chat-browser@example.com');")
    printf '%s\n' "$usages" | tee "$NATIVE_CHAT_ARTIFACTS/emoji-usages.txt"
    [[ "$usages" == '😀|1' ]]
elif [[ "$profile" == process-choice ]]; then
    stage=process-choice-readback
    receipts=$(pg -qAt < e2e/native-chat/process-choice.verify.sql)
    printf '%s\n' "$receipts" | tee "$NATIVE_CHAT_ARTIFACTS/process-choice-receipts.txt"
    [[ "$receipts" == '1|1|1|1|1|1|1|1|0' ]]
fi
stage=complete
