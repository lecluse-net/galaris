#!/usr/bin/env bash
# Compare prepared repository docs with the live container, then synchronize retrieval.
set -euo pipefail
cd "$(dirname "$0")/.."
expected=$(bash bin/documentation.sh revision)
if [[ ! "$expected" =~ ^[0-9a-f]{64}$ ]]; then
  echo 'Could not determine the prepared documentation revision.' >&2
  exit 1
fi
case "${BACK_MODE:-python}" in
  rust) backend_command=(galaris-backend documentation) ;;
  python) backend_command=(python -m app.documentation) ;;
  *) echo 'BACK_MODE must be python or rust.' >&2; exit 2 ;;
esac
docker compose "$@" exec -T backend "${backend_command[@]}" refresh --expected-revision "$expected"
