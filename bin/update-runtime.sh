#!/usr/bin/env bash
# The source-build update path; preserve the order and fail at the first error.
set -euo pipefail
cd "$(dirname "$0")/.."
source bin/update-journal.sh
update_journal_start

update_stage secrets
bash bin/update-secrets.sh
update_stage search-configuration
bash bin/init-search-config.sh
update_stage pull
echo '📥 Pulling infrastructure images, including SearXNG...'
update_journal_command compose-pull docker compose "$@" pull --ignore-buildable
update_stage build
echo '🔨 Rebuilding images with cache...'
if [[ "${APP_ENV:-prod}" == dev ]]; then
    update_journal_command compose-build docker compose "$@" build
else
    update_journal_command compose-build docker compose "$@" build --pull
fi
update_stage database-target
check_database_target() {
    # Config may contain credentials. Send it directly to the pure validator,
    # whose diagnostic contains only the name of the mismatching setting.
    docker compose "$@" config --format json |
        docker compose "$@" run --rm --no-deps -T --pull never --entrypoint python backend \
          -c 'import json, sys; from scripts.release_qualification import validate_backend_environment; validate_backend_environment(json.load(sys.stdin))'
}
update_journal_command compose-database-target check_database_target "$@"
update_stage storage-mounts
update_journal_command storage-compose update_storage_overlay "$@"
set -- "$@" -f "$update_storage_file"
update_stage data-volume
update_journal_command initialize-data-volume bash bin/init-data-volume.sh "$@"
update_stage unused-services
for service in ${GALARIS_UNUSED_SERVICES:-}; do
    containers=$(docker ps -aq --filter "label=com.docker.compose.project=${APP_NAME:-galaris}" --filter "label=com.docker.compose.service=$service")
    if [[ -n "$containers" ]]; then
        # Docker emits one identifier per line; split only that controlled output.
        docker stop $containers
        docker rm $containers
    fi
done
update_converge_coexistence "$@"
update_wait_coexistence "$@"
update_stage image-identities
update_journal_command deployed-images update_coexistence_images "$@"
update_stage finalize-secrets
bash bin/finalize-internal-secrets.sh "$@"
update_stage documentation
echo '📚 Updating the shared documentation search index...'
update_journal_command documentation-refresh bash bin/refresh-documentation.sh "$@"
update_stage editors
echo 'Checking configured external code editors...'
update_journal_command editor-update docker compose "$@" exec -T backend python -m code_editor_update
