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
    reader|switch-role|goal-dictation|room-create|agent-edit|agent-codex-roundtrip|agent-team-consultation|agent-team-connections|document-navigation-race|document-text-save|document-library-ui|document-personal-folders|plugin-lifecycle|plugin-document-editor) writable=false ;;
    writer|composer|pwa|document-attachment|document-files|emoji|process-choice|deep-history|deep-live|task-approval) writable=true ;;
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
if [[ "$profile" == composer || "$profile" == pwa || "$profile" == document-attachment || "$profile" == deep-live || "$profile" == task-approval ]]; then
    compose+=(--file e2e/native-chat/composer.compose.yaml)
    services+=(provider)
    if [[ "$profile" == deep-live || "$profile" == task-approval ]]; then
        compose+=(--file e2e/native-chat/deep-live.compose.yaml)
    elif [[ "$profile" == pwa ]]; then
        compose+=(--file e2e/native-chat/pwa.compose.yaml)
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
elif [[ "$profile" == document-navigation-race || "$profile" == document-text-save || "$profile" == document-library-ui || "$profile" == document-personal-folders ]]; then
    compose+=(--file e2e/native-chat/document-navigation-race.compose.yaml)
elif [[ "$profile" == plugin-lifecycle || "$profile" == plugin-document-editor ]]; then
    compose+=(--file e2e/native-chat/plugin-lifecycle.compose.yaml)
    if [[ "$profile" == plugin-document-editor ]]; then
        compose+=(--file e2e/native-chat/document-navigation-race.compose.yaml)
    fi
    services+=(browser-executor)
    plugin_synthetic_host_version=${NATIVE_PLUGIN_SYNTHETIC_HOST_VERSION:-0}
    if [[ "$plugin_synthetic_host_version" != 0 && "$plugin_synthetic_host_version" != 1 ]]; then
        printf 'NATIVE_PLUGIN_SYNTHETIC_HOST_VERSION must be 0 or 1.\n' >&2
        exit 2
    fi
    NATIVE_CHAT_BACKEND_IMAGE=$(docker image inspect --format '{{.Id}}' "$NATIVE_CHAT_BACKEND_IMAGE")
    export NATIVE_PLUGIN_BROWSER_IMAGE
    NATIVE_PLUGIN_BROWSER_IMAGE=$(docker image inspect --format '{{.Id}}' "${NATIVE_PLUGIN_BROWSER_IMAGE:?cached browser executor required}")
    plugin_fixture_image=$(docker image inspect --format '{{.Id}}' "${NATIVE_PLUGIN_FIXTURE_IMAGE:?cached Python archive runner required}")
    export NATIVE_PLUGIN_FIXTURES="$NATIVE_CHAT_ARTIFACTS/plugin-fixtures"
    export NATIVE_PLUGIN_PUBLISHERS='{}' NATIVE_PLUGIN_EXECUTABLE='[]'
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
if [[ "$profile" == pwa ]]; then
    sha256sum e2e/specs/pwa.spec.mjs e2e/native-chat/{pwa.spec.mjs,pwa-fixture.mjs,pwa.compose.yaml,pwa.verify.sql,run.sh,playwright.config.mjs,compose.yaml,composer.compose.yaml,composer-provider.mjs,seed.sql,composer-seed.sql} \
        > "$NATIVE_CHAT_ARTIFACTS/test-inputs.sha256"
elif [[ "$profile" == agent-team-consultation || "$profile" == agent-team-connections ]]; then
    sha256sum e2e/specs/agent-admin.spec.mjs e2e/agent-team-consultation.mjs \
        e2e/{page-errors.mjs,notification-prompt.mjs,playwright.config.mjs} \
        e2e/native-chat/{agent-team-consultation.spec.mjs,agent-team-consultation.seed.sql,agent-team-consultation.verify.sql,fixture.mjs,run.sh,playwright.config.mjs,compose.yaml} \
        > "$NATIVE_CHAT_ARTIFACTS/test-inputs.sha256"
elif [[ "$profile" == agent-codex-roundtrip ]]; then
    sha256sum e2e/{notification-prompt.mjs,page-errors.mjs,playwright.config.mjs} \
        e2e/native-chat/{agent-edit.seed.sql,agent-codex-roundtrip.seed.sql,agent-codex-roundtrip.spec.mjs,agent-codex-roundtrip.verify.sql,fixture.mjs,run.sh,playwright.config.mjs,compose.yaml} \
        > "$NATIVE_CHAT_ARTIFACTS/test-inputs.sha256"
elif [[ "$profile" == document-navigation-race ]]; then
    sha256sum e2e/specs/session-races.spec.mjs e2e/{document-subscription-race.mjs,documents.mjs,notification-prompt.mjs,page-errors.mjs,playwright.config.mjs} \
        e2e/native-chat/{document-navigation-race.spec.mjs,document-navigation-race.compose.yaml,document-navigation-race.seed.sql,document-navigation-race.verify.sql,fixture.mjs,run.sh,playwright.config.mjs,compose.yaml} \
        > "$NATIVE_CHAT_ARTIFACTS/test-inputs.sha256"
elif [[ "$profile" == document-text-save ]]; then
    sha256sum e2e/{documents.mjs,notification-prompt.mjs,page-errors.mjs,playwright.config.mjs} \
        e2e/native-chat/{document-navigation-race.compose.yaml,document-navigation-race.seed.sql,document-text-save.spec.mjs,document-text-save.verify.sql,fixture.mjs,run.sh,playwright.config.mjs,compose.yaml} \
        > "$NATIVE_CHAT_ARTIFACTS/test-inputs.sha256"
elif [[ "$profile" == document-library-ui ]]; then
    sha256sum e2e/{documents.mjs,notification-prompt.mjs,page-errors.mjs,playwright.config.mjs} \
        e2e/native-chat/{document-navigation-race.compose.yaml,document-navigation-race.seed.sql,document-library-ui.spec.mjs,document-library-ui.verify.sql,fixture.mjs,run.sh,playwright.config.mjs,compose.yaml} \
        > "$NATIVE_CHAT_ARTIFACTS/test-inputs.sha256"
elif [[ "$profile" == document-personal-folders ]]; then
    sha256sum e2e/{notification-prompt.mjs,page-errors.mjs,playwright.config.mjs} \
        e2e/native-chat/{document-navigation-race.compose.yaml,document-navigation-race.seed.sql,document-personal-folders.seed.sql,document-personal-folders.spec.mjs,document-personal-folders.verify.sql,fixture.mjs,run.sh,playwright.config.mjs,compose.yaml} \
        > "$NATIVE_CHAT_ARTIFACTS/test-inputs.sha256"
fi
for image in "$NATIVE_CHAT_BACKEND_IMAGE" "$NATIVE_CHAT_FRONTEND_IMAGE" "$NATIVE_CHAT_RUNNER_IMAGE" "$NATIVE_CHAT_DATABASE_IMAGE"; do
    image_id=$(docker image inspect --format '{{.Id}}' "$image")
    printf '%s %s\n' "$image" "$image_id" | tee -a "$NATIVE_CHAT_ARTIFACTS/summary.txt"
done
entrypoint=$(docker image inspect --format '{{json .Config.Entrypoint}}' "$NATIVE_CHAT_BACKEND_IMAGE")
if [[ "$entrypoint" != '["/usr/local/bin/galaris-runtime","serve-native-http"]' ]]; then
    printf 'Backend must be the packaged native HTTP candidate.\n' >&2
    exit 2
fi

if [[ "$profile" == plugin-lifecycle || "$profile" == plugin-document-editor ]]; then
    stage=plugin-host-version
    plugin_packaged_version=$(docker run --rm --pull never --network none --read-only --entrypoint /bin/cat \
        "$NATIVE_CHAT_BACKEND_IMAGE" /opt/galaris-version)
    printf 'Packaged backend host version: %s\n' "$plugin_packaged_version" | tee -a "$NATIVE_CHAT_ARTIFACTS/summary.txt"
    plugin_compatibility_version=$plugin_packaged_version
    plugin_version_overlays=()
    if [[ "$plugin_synthetic_host_version" == 1 ]]; then
        plugin_compatibility_version=0.4.0
        version_override="$NATIVE_CHAT_ARTIFACTS/plugin-synthetic-host-version.compose.yaml"
        cat > "$version_override" <<'EOF'
services:
  backend:
    volumes:
      - ${NATIVE_PLUGIN_FIXTURES:?}/version:/opt/galaris-version:ro
EOF
        compose+=(--file "$version_override")
        plugin_version_overlays+=("$version_override")
    elif [[ ! "$plugin_packaged_version" =~ ^(0|[1-9][0-9]{0,8})(\.(0|[1-9][0-9]{0,8})){2}$ ]]; then
        printf 'Plugin lifecycle requires a numeric version in the packaged backend. The synthetic version is only for historical witnesses (NATIVE_PLUGIN_SYNTHETIC_HOST_VERSION=1).\n' >&2
        exit 2
    fi
    stage=plugin-archives
    mkdir -p "$NATIVE_PLUGIN_FIXTURES"
    editor_mounts=()
    editor_files=()
    if [[ "$profile" == plugin-document-editor ]]; then
        editor_mounts=(-v "$root/e2e/native-chat/plugin-document-editor-fixture.py:/editor-fixture.py:ro")
        editor_files=(e2e/native-chat/{plugin-document-editor-fixture.py,plugin-document-editor.spec.mjs,plugin-document-editor.verify.sql,document-navigation-race.compose.yaml})
    fi
    printf 'Browser qualification executor: %s\nOffline archive generator: %s\n' \
        "$NATIVE_PLUGIN_BROWSER_IMAGE" "$plugin_fixture_image" | tee -a "$NATIVE_CHAT_ARTIFACTS/summary.txt"
    docker run --rm --pull never --network none --read-only --entrypoint python \
        -v "$root/back/tests/e2e_plugin_archives.py:/fixture-source.py:ro" \
        -v "$root/e2e/native-chat/plugin-archives.py:/generate.py:ro" \
        "${editor_mounts[@]}" \
        -e APP_ENV=test -e ENCRYPTION_MASTER_KEY=synthetic-fixture-generator-master-key \
        "$plugin_fixture_image" -B /generate.py | tar -xf - -C "$NATIVE_PLUGIN_FIXTURES"
    NATIVE_PLUGIN_PUBLISHERS=$(jq -ce .publishers "$NATIVE_PLUGIN_FIXTURES/metadata.json")
    NATIVE_PLUGIN_EXECUTABLE=$(jq -ce .executable "$NATIVE_PLUGIN_FIXTURES/metadata.json")
    if [[ "$plugin_synthetic_host_version" == 1 ]]; then
        printf '%s\n' "$plugin_compatibility_version" > "$NATIVE_PLUGIN_FIXTURES/version"
        chmod 0444 "$NATIVE_PLUGIN_FIXTURES/version"
    fi
    sha256sum "$NATIVE_PLUGIN_FIXTURES/"* e2e/plugin-release-fixture.mjs back/tests/e2e_plugin_archives.py \
        e2e/native-chat/{plugin-archives.py,plugin-lifecycle.compose.yaml,plugin-lifecycle.seed.sql,plugin-lifecycle.spec.mjs,plugin-lifecycle.verify.sql,run.sh} \
        "${plugin_version_overlays[@]}" "${editor_files[@]}" \
        > "$NATIVE_CHAT_ARTIFACTS/plugin-fixtures.sha256"
fi

stage=boot
"${compose[@]}" up --wait --wait-timeout 240 --pull never --no-build "${services[@]}"

if [[ "$profile" == plugin-lifecycle || "$profile" == plugin-document-editor ]]; then
    stage=plugin-host-version-live
    backend_container=$("${compose[@]}" ps -q backend)
    if [[ "$(docker inspect --format '{{.Image}}' "$backend_container")" != "$NATIVE_CHAT_BACKEND_IMAGE" ]]; then
        printf 'The running backend differs from the inspected package.\n' >&2
        exit 2
    fi
    # Look inside the real container too, including a possible mount on /opt.
    version_mounts="$NATIVE_CHAT_ARTIFACTS/plugin-host-version-mounts.txt"
    "${compose[@]}" exec -T backend /bin/cat /proc/self/mountinfo \
        | awk -v path=/opt/galaris-version '
            $5 != "/" && ($5 == path || index(path, $5 "/") == 1) {
                print $5, ($6 ~ /(^|,)ro(,|$)/ ? "read-only" : "read-write")
            }
        ' > "$version_mounts"
    plugin_live_version=$("${compose[@]}" exec -T backend /bin/cat /opt/galaris-version)
    if [[ "$plugin_live_version" != "$plugin_compatibility_version" ]]; then
        printf 'The running backend version does not match the selected provenance.\n' >&2
        exit 2
    fi
    if [[ "$plugin_synthetic_host_version" == 1 ]]; then
        if [[ $(< "$version_mounts") != '/opt/galaris-version read-only' ]]; then
            printf 'The historical version must be mounted read-only on the exact file.\n' >&2
            exit 2
        fi
        printf 'Effective backend host version: %s (synthetic read-only mount).\n' "$plugin_live_version"
    else
        if [[ -s "$version_mounts" ]]; then
            printf 'A mount covers the running backend version file.\n' >&2
            exit 2
        fi
        printf 'Effective backend host version: %s (packaged, no covering mount).\n' "$plugin_live_version"
    fi | tee -a "$NATIVE_CHAT_ARTIFACTS/summary.txt"
fi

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

if [[ "$profile" == plugin-lifecycle || "$profile" == plugin-document-editor ]]; then
    stage=plugin-roles
    signup native-plugin-reader@example.com 2>&1 | tee -a "$NATIVE_CHAT_ARTIFACTS/signup.log"
    pg < e2e/native-chat/plugin-lifecycle.seed.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/seed.log"
    if [[ "$profile" == plugin-document-editor ]]; then
        pg -c "INSERT INTO role_privileges (role_id,privilege_id) SELECT r.id,p.id FROM roles r CROSS JOIN privileges p WHERE r.code='native-plugin-editor' AND p.code='DOCUMENT_EDIT';" \
            2>&1 | tee -a "$NATIVE_CHAT_ARTIFACTS/seed.log"
    fi
elif [[ "$profile" == switch-role ]]; then
    stage=roles
    pg < e2e/native-chat/switch-role.seed.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/seed.log"
elif [[ "$profile" == room-create ]]; then
    stage=room-create-seed
    pg < e2e/native-chat/room-create.seed.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/seed.log"
elif [[ "$profile" == agent-edit || "$profile" == agent-codex-roundtrip ]]; then
    stage=agent-edit-seed
    pg < e2e/native-chat/agent-edit.seed.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/seed.log"
    if [[ "$profile" == agent-codex-roundtrip ]]; then
        pg < e2e/native-chat/agent-codex-roundtrip.seed.sql 2>&1 | tee -a "$NATIVE_CHAT_ARTIFACTS/seed.log"
    fi
elif [[ "$profile" == agent-team-consultation || "$profile" == agent-team-connections ]]; then
    stage=agent-team-seed
    pg < e2e/native-chat/agent-team-consultation.seed.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/seed.log"
elif [[ "$profile" == document-navigation-race || "$profile" == document-text-save || "$profile" == document-library-ui || "$profile" == document-personal-folders ]]; then
    stage=document-browser-seed
    pg < e2e/native-chat/document-navigation-race.seed.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/seed.log"
    if [[ "$profile" == document-library-ui || "$profile" == document-personal-folders ]]; then
        pg -c "UPDATE users SET language='fr' WHERE email IN ('native-chat-browser@example.com','native-chat-owner@example.com');" \
            2>&1 | tee -a "$NATIVE_CHAT_ARTIFACTS/seed.log"
    fi
    if [[ "$profile" == document-personal-folders ]]; then
        pg < e2e/native-chat/document-personal-folders.seed.sql 2>&1 | tee -a "$NATIVE_CHAT_ARTIFACTS/seed.log"
    fi
else
    stage=journal
    pg -v "writable=$writable" \
        -v room_id=4c5c4065-adc0-4b9e-88eb-f05b4f7d0314 -v round_id=4c5c4065-adc0-4b9e-88eb-f05b4f7d0315 \
        < e2e/native-chat/seed.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/seed.log"
fi

if [[ "$profile" == composer || "$profile" == pwa || "$profile" == document-attachment || "$profile" == deep-live || "$profile" == task-approval ]]; then
    stage=composer-seed
    pg -v room_id=4c5c4065-adc0-4b9e-88eb-f05b4f7d0320 \
        -v "builtin_tools=$(< back/app/services/conversation_tool_catalog.json)" \
        < e2e/native-chat/composer-seed.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/composer-seed.log"
fi

if [[ "$profile" == task-approval ]]; then
    stage=task-approval-seed
    pg < e2e/native-chat/task-approval.seed.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/task-approval-seed.log"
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
if [[ "$profile" == agent-team-consultation || "$profile" == agent-team-connections ]]; then
    runner_options+=(-v "$root/e2e/agent-team-consultation.mjs:/tests/agent-team-consultation.mjs:ro")
elif [[ "$profile" == document-navigation-race ]]; then
    runner_options+=(-v "$root/e2e/document-subscription-race.mjs:/tests/document-subscription-race.mjs:ro" \
        -v "$root/e2e/documents.mjs:/tests/documents.mjs:ro")
elif [[ "$profile" == document-text-save || "$profile" == document-library-ui ]]; then
    runner_options+=(-v "$root/e2e/documents.mjs:/tests/documents.mjs:ro")
fi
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
elif [[ "$profile" == task-approval ]]; then
    stage=task-approval-readback
    receipts=$(pg -qAt < e2e/native-chat/task-approval.verify.sql)
    printf '%s\n' "$receipts" | tee "$NATIVE_CHAT_ARTIFACTS/task-approval-receipts.txt"
    [[ "$receipts" == '1|1|1|1|1|1|0' ]]
elif [[ "$profile" == pwa ]]; then
    stage=pwa-readback
    receipts=$(pg -qAt < e2e/native-chat/pwa.verify.sql)
    printf '%s\n' "$receipts" | tee "$NATIVE_CHAT_ARTIFACTS/pwa-receipts.txt"
    [[ "$receipts" == '1|1|2|1|1|1|1' ]]
elif [[ "$profile" == agent-team-consultation || "$profile" == agent-team-connections ]]; then
    stage=agent-team-readback
    pg < e2e/native-chat/agent-team-consultation.verify.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/agent-team-receipts.log"
elif [[ "$profile" == agent-codex-roundtrip ]]; then
    stage=agent-codex-roundtrip-readback
    pg < e2e/native-chat/agent-codex-roundtrip.verify.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/agent-codex-roundtrip-receipts.log"
elif [[ "$profile" == document-navigation-race ]]; then
    stage=document-navigation-readback
    pg < e2e/native-chat/document-navigation-race.verify.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/document-navigation-receipts.log"
elif [[ "$profile" == document-text-save ]]; then
    stage=document-text-save-readback
    pg < e2e/native-chat/document-text-save.verify.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/document-text-save-receipts.log"
elif [[ "$profile" == document-library-ui ]]; then
    stage=document-library-ui-readback
    pg < e2e/native-chat/document-library-ui.verify.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/document-library-ui-receipts.log"
elif [[ "$profile" == document-personal-folders ]]; then
    stage=document-personal-folders-readback
    pg < e2e/native-chat/document-personal-folders.verify.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/document-personal-folders-receipts.log"
elif [[ "$profile" == plugin-document-editor ]]; then
    stage=plugin-document-readback
    pg < e2e/native-chat/plugin-document-editor.verify.sql 2>&1 | tee "$NATIVE_CHAT_ARTIFACTS/plugin-document-editor-receipts.log"
elif [[ "$profile" == plugin-lifecycle ]]; then
    stage=plugin-activations-readback
    receipts=$(pg -qAt < e2e/native-chat/plugin-lifecycle.verify.sql)
    printf '%s\n' "$receipts" | tee "$NATIVE_CHAT_ARTIFACTS/plugin-receipts.txt"
    [[ "$receipts" == $'1|2|0\n1.0.0|installed,activated,deactivated,removed,installed,activated\n2.0.0|installed,activation_error\n3.0.0|installed,activation_error' ]]
    "${compose[@]}" exec -T backend sh -ec 'cat /data/update-diagnostics/plugin-activate-*.json' \
        > "$NATIVE_CHAT_ARTIFACTS/plugin-activation-diagnostics.jsonl"
    jq -s -e 'length == 2 and all(.[]; .command == "plugin.activate" and .status == 409) and
        (map(.cause.stage) | sort) == ["qualify WASM codec", "qualify signed browser modules"]' \
        "$NATIVE_CHAT_ARTIFACTS/plugin-activation-diagnostics.jsonl" >/dev/null
fi
stage=complete
