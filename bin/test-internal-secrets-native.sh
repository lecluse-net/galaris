#!/usr/bin/env bash
# Qualify the exact packaged verifier against a disposable PostgreSQL instance.
set -euo pipefail

[[ $# == 1 && "$1" =~ ^sha256:[0-9a-f]{64}$ ]] || {
    echo "Usage: bash bin/test-internal-secrets-native.sh sha256:<qualified-native-image>" >&2
    exit 2
}
image=$1
password=synthetic-internal-secrets-test-db-password
master=synthetic-internal-secrets-test-master
credential=synthetic-browser-credential-from-shared-file
runtime=/usr/local/bin/galaris-runtime
db=''
cleanup() {
    if [[ -n "$db" ]]; then docker rm -f "$db" >/dev/null; fi
}
trap cleanup EXIT

probe=$(docker run --rm --network none --entrypoint "$runtime" "$image" verify-internal-secrets --probe)
[[ "$probe" == galaris-internal-secrets/v1 ]]

database_options=(
    --pull never --network none --tmpfs /var/lib/postgresql/data
    -e POSTGRES_USER=synthetic_parameters -e POSTGRES_PASSWORD="$password"
    -e POSTGRES_DB=test_internal_secrets
)
db=$(docker run -d "${database_options[@]}" pgvector/pgvector:pg17 -c jit=off)
ready=false
for ((attempt=0; attempt<30; attempt++)); do
    if docker exec "$db" pg_isready -h 127.0.0.1 -U synthetic_parameters -d test_internal_secrets >/dev/null; then
        ready=true
        break
    fi
    sleep 1
done
if [[ "$ready" != true ]]; then
    docker logs --tail 50 "$db" >&2
    exit 1
fi

native() {
    local options=(
        --network "container:$db" --tmpfs /run/galaris-browser:rw,nosuid,nodev,noexec,mode=1777
        --tmpfs /run/galaris-tests:rw,nosuid,nodev,mode=1777 -e TMPDIR=/run/galaris-tests
        -e POSTGRES_HOST=127.0.0.1 -e POSTGRES_PORT=5432 -e POSTGRES_USER=synthetic_parameters
        -e POSTGRES_PASSWORD="$password" -e POSTGRES_DB=test_internal_secrets
        -e ENCRYPTION_MASTER_KEY="${MASTER_OVERRIDE:-$master}" -e LOGFIRE_TOKEN=synthetic-valid-telemetry-key
        -e AUTH_SECRET_KEY=synthetic-obsolete-environment-signing-key
        -e BROWSER_EXECUTOR_TOKEN=synthetic-obsolete-environment-browser-token
        -e WEB_PUSH_VAPID_PRIVATE_KEY=synthetic-obsolete-environment-vapid-key --entrypoint /bin/sh
    )
    docker run --rm "${options[@]}" "$image" -ec '
            for interpreter in python python3 python3.14; do
                if command -v "$interpreter" >/dev/null; then exit 2; fi
            done
            case "$1" in
                seed)
                    printf "%s\n" "$2" >/run/galaris-browser/token
                    APP_ENV=dev /usr/local/bin/galaris-runtime serve-native-http --bootstrap-compiled 127.0.0.1:8000 &
                    daemon=$!
                    trap "kill -TERM $daemon 2>/dev/null || true; wait $daemon 2>/dev/null || true" 0
                    attempt=0
                    while [ "$attempt" -lt 45 ]; do
                        if /usr/local/bin/galaris-runtime healthcheck >/dev/null 2>&1; then exit 0; fi
                        if ! kill -0 "$daemon" 2>/dev/null; then wait "$daemon"; exit 1; fi
                        attempt=$((attempt + 1))
                        sleep 1
                    done
                    echo "Synthetic compiled bootstrap failed readiness" >&2
                    exit 1
                    ;;
                valid) printf "%s\n" "$2" >/run/galaris-browser/token ;;
                short) printf "%s\n" "too-short" >/run/galaris-browser/token ;;
                missing) ;;
                *) exit 2 ;;
            esac
            exec /usr/local/bin/galaris-runtime verify-internal-secrets
        ' fixture "$1" "$credential"
}

sql() {
    docker exec "$db" psql -U synthetic_parameters -d test_internal_secrets -XqAt -v ON_ERROR_STOP=1 -c "$1"
}
fingerprint() {
    # Compare durable bytes without displaying the persisted credentials.
    sql "SELECT md5(string_agg(to_jsonb(p)::text,E'\n' ORDER BY name)) FROM public.params p"
}
expect_failure() {
    local case=$1 expected=$2 output
    if output=$(native "$case" 2>&1); then
        printf 'The verifier unexpectedly passed the %s fixture\n' "$expected" >&2
        exit 1
    fi
    if [[ "$output" != *"$expected"* || "$output" == *galaris-internal-secrets/verified/v1* ||
          "$output" == *"$master"* || "$output" == *"$password"* || "$output" == *"$credential"* ||
          "$output" == *synthetic-secret-canary* || "$output" == *synthetic-obsolete* ||
          "$output" == *synthetic-valid-telemetry-key* ]]; then
        printf 'Unsafe or unexpected verifier diagnostic for the %s fixture\n' "$expected" >&2
        exit 1
    fi
}

native seed >/dev/null
[[ "$(sql "SELECT value IS NOT NULL AND value LIKE 'gAAAA%' FROM public.params WHERE name='LOGFIRE_TOKEN'")" == t ]]
sql "CREATE SCHEMA fixture; CREATE TABLE fixture.params AS TABLE public.params"
baseline=$(fingerprint)
[[ "$(native valid)" == galaris-internal-secrets/verified/v1 ]]
[[ "$(fingerprint)" == "$baseline" ]]
expect_failure missing 'shared browser credential is unavailable'
expect_failure short 'shared browser credential is invalid'
MASTER_OVERRIDE=synthetic-secret-canary-invalid-master expect_failure valid 'authentication signing key'

sql "UPDATE public.params SET value=NULL WHERE name='AUTH_SECRET_KEY'"
expect_failure valid 'authentication signing key'
sql "UPDATE public.params p SET value=f.value FROM fixture.params f WHERE p.name=f.name AND p.name='AUTH_SECRET_KEY'"
sql "UPDATE public.params SET value=(SELECT value FROM fixture.params WHERE name='AUTH_SECRET_KEY') WHERE name='WEB_PUSH_VAPID_KEYS'"
expect_failure valid 'Web Push identity'
sql "UPDATE public.params p SET value=f.value FROM fixture.params f WHERE p.name=f.name AND p.name='WEB_PUSH_VAPID_KEYS'"
sql "DELETE FROM public.params WHERE name='BROWSER_MAX_SESSIONS'"
expect_failure valid 'BROWSER_MAX_SESSIONS preference has not been initialized'
sql "INSERT INTO public.params SELECT * FROM fixture.params WHERE name='BROWSER_MAX_SESSIONS'"
sql "UPDATE public.params SET value='1e9' WHERE name='MESSENGER_MAX_INLINE_MB'"
expect_failure valid 'MESSENGER_MAX_INLINE_MB preference is invalid'
sql "UPDATE public.params p SET value=f.value FROM fixture.params f WHERE p.name=f.name AND p.name='MESSENGER_MAX_INLINE_MB'"
sql "UPDATE public.params SET value='synthetic-secret-canary plaintext' WHERE name='LOGFIRE_TOKEN'"
expect_failure valid 'LOGFIRE_TOKEN is not an authenticated encrypted parameter'
sql "UPDATE public.params SET value=NULL WHERE name IN ('LOGFIRE_TOKEN','BROWSER_SESSION_TTL_SECONDS')"
[[ "$(native valid)" == galaris-internal-secrets/verified/v1 ]]
sql "UPDATE public.params p SET value=f.value FROM fixture.params f WHERE p.name=f.name"
[[ "$(fingerprint)" == "$baseline" ]]
sql "ALTER TABLE public.params RENAME TO synthetic_unavailable_params"
expect_failure valid 'PostgreSQL SQLSTATE 42P01'
sql "ALTER TABLE public.synthetic_unavailable_params RENAME TO params"
[[ "$(fingerprint)" == "$baseline" ]]
printf '%s\n' 'PASS: read-only native internal secret verification, current encryption and file proof, absent inputs and redacted failures'
