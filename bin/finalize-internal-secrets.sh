#!/usr/bin/env bash
# Remove obsolete keys after verifying the generated internal secrets.
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ "${1:-}" == --allow-historical-release ]]; then
    shift
    receipt=$(docker compose "$@" run --rm --no-deps -T --entrypoint /bin/sh backend -ec '
        runtime=/usr/local/bin/galaris-runtime
        if probe=$("$runtime" verify-internal-secrets --probe </dev/null 2>&1); then
            if [ "$probe" != galaris-internal-secrets/v1 ]; then
                echo "Unexpected native internal secret verification capability" >&2
                exit 1
            fi
            exec "$runtime" verify-internal-secrets
        else
            status=$?
            if [ "$status" -ne 1 ] || [ "$probe" != "unknown runtime command" ] ||
                [ ! -r /app/core/params/internal_secrets.py ] || ! command -v python >/dev/null; then
                printf "Cannot identify a supported internal secret verifier (probe exit %s)\n" "$status" >&2
                exit 1
            fi
        fi
        # Older qualified releases ship the Python verifier in the image.
        # Do not publish exception reprs that may contain invalid secret text.
        exec python -c "
import asyncio
import sys

try:
    from core.params.internal_secrets import verify_internal_secrets
    asyncio.run(verify_internal_secrets())
except Exception as failure:
    sys.exit(f\"Historical internal secret verification failed ({type(failure).__name__})\")
print(\"galaris-internal-secrets/verified/v1\")
"
    ')
else
    receipt=$(docker compose "$@" run --rm --no-deps -T --entrypoint /usr/local/bin/galaris-runtime backend verify-internal-secrets)
fi

if [[ "$receipt" != galaris-internal-secrets/verified/v1 ]]; then
    echo 'Internal secret verification did not return a completion receipt; .env left unchanged.' >&2
    exit 1
fi
sed -E -i \
    -e '/^[[:space:]]*(export[[:space:]]+)?(AUTH_SECRET_KEY|BROWSER_EXECUTOR_TOKEN|BROWSER_SESSION_TTL_SECONDS|BROWSER_MAX_SESSIONS|AUTH_WEBHOOK_TOKEN|WEB_PUSH_VAPID_PUBLIC_KEY|WEB_PUSH_VAPID_PRIVATE_KEY|WEB_PUSH_VAPID_SUBJECT|WEB_PUSH_DELAY_SECONDS|LOGFIRE_TOKEN)[[:space:]]*=/d' \
    -e '/^[[:space:]]*#?[[:space:]]*(export[[:space:]]+)?(MESSENGER_MAX_INLINE_MB|PYDANTIC_AI_BINARY_INPUT_MAX_BYTES|WEB_CONCURRENCY|HEALTHCHECK_URL)[[:space:]]*=/d' .env
echo 'Persistent secrets and preferences verified; obsolete deployment variables removed from .env.'
