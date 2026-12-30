#!/usr/bin/env bash
# Parse the whole runner before building the test stack so that an edit while
# PostgreSQL scenarios are running cannot move Bash's position in this file.
{
set -Eeuo pipefail

cd "$(dirname "$0")/.."
scope="${1:-}"
export RUST_TEST_COVERAGE=0
coverage_filter=""
coverage_dir=""
if [[ "$scope" == --coverage ]]; then
    export RUST_TEST_COVERAGE=1
    scope=--quick
    coverage_filter="${2:-}"
    shift
fi
events_files_only=false
events_admin_only=false
events_commands_only=false
if [[ "$scope" == --events-commands ]]; then
    scope=--events
    events_commands_only=true
fi
if [[ "$scope" == --events-admin ]]; then
    scope=--events
    events_admin_only=true
fi
if [[ "$scope" == --events-files ]]; then
    scope=--events
    events_files_only=true
fi
filter=""
usage() {
    printf 'Usage: %s [TEST_FILTER|--live-image|--quick|--coverage [--main|TEST_FILTER]|--events|--events-files|--events-admin|--events-consumers|--events-producers|--events-commands|--agentic|--agent-browser|--process-python|--work|--project|--memory|--calendar|--dbadmin|--auth|--auth-http|--checkout|--document|--console-admin|--upgrade]\n' "$0" >&2
    exit 2
}
[[ -z "$coverage_filter" || "$coverage_filter" == --main || "$coverage_filter" =~ ^[[:alnum:]_:]+$ ]] || usage
playwright=()
if [[ "$scope" == --agent-browser && "${2:-}" == --playwright ]]; then
    playwright=("${@:3}")
else
    (($# <= 1)) || usage
fi
case "$scope" in
    ""|--live-image|--quick|--events|--events-consumers|--events-producers|--agentic|--agent-browser|--process-python|--work|--project|--memory|--calendar|--dbadmin|--auth|--auth-http|--checkout|--document|--console-admin|--upgrade) ;;
    *)
        [[ "$scope" =~ ^[[:alnum:]_:]+$ ]] || usage
        filter=$scope
        scope=--filter
        ;;
esac
# Keep cleanup local to this run even when another checkout reuses the PID.
project="galaris-tests-$$-$RANDOM"
export GALARIS_RUST_TEST_NETWORK="${project}-network"
network_created=false
browser_network_created=false
compose=(docker compose --env-file /dev/null -p "$project" -f back/tests/compose/base.yaml)
if [[ "$scope" == "--checkout" ]]; then compose+=(--profile checkout); fi
if [[ "$scope" == "--console-admin" ]]; then compose+=(-f back/tests/compose/console.yaml); fi
if [[ "$scope" == "--events" ]]; then compose+=(-f back/tests/compose/events.yaml); fi
if [[ "$scope" == "--process-python" ]]; then compose+=(-f back/tests/compose/process.yaml); fi
if [[ "$scope" == "--agent-browser" ]]; then compose+=(-f back/tests/compose/agent.yaml); fi

remove_project_images() {
    local images image users failed=0
    images=$(docker image ls --filter "reference=${project}-*:*" --format '{{.Repository}}:{{.Tag}}') || return 1
    while IFS= read -r image; do
        [[ "$image" == "$project-"*:* ]] || continue
        if ! docker image rm --no-prune "$image"; then
            users=$(docker ps -aq --filter "ancestor=$image") || return 1
            if [[ -n "$users" ]]; then
                printf 'Retained test image in use by another container: %s\n' "$image" >&2
            else
                failed=1
            fi
        fi
    done <<< "$images"
    return "$failed"
}

cleanup() {
    local status=$?
    if (( status != 0 )) && [[ -n "$coverage_dir" ]]; then
        # A failed selection has no report. Keep any actual diagnostic files.
        rmdir --ignore-fail-on-non-empty "$coverage_dir" || true
    fi
    if ((status != 0)); then
        local diagnostic_services=(backend postgres)
        if [[ "$scope" == "--process-python" ]]; then diagnostic_services+=(python-peer); fi
        if [[ "$scope" == "--console-admin" ]]; then diagnostic_services+=(ssh-executor); fi
        if [[ "$scope" == --auth* ]]; then diagnostic_services+=(smtp rust-cutover); fi
        "${compose[@]}" logs --no-color --tail 120 "${diagnostic_services[@]}" >&2 || true
    fi
    if ! "${compose[@]}" down --volumes --remove-orphans; then
        echo 'Failed to remove the isolated Rust test stack.' >&2
        if ((status == 0)); then status=1; fi
    fi
    # Compose's local image cleanup may include unrelated tags on the same
    # cached image ID. Remove just this isolated project's generated tags.
    if ! remove_project_images; then
        echo 'Failed to remove the isolated Rust test images.' >&2
        if ((status == 0)); then status=1; fi
    fi
    if [[ "$browser_network_created" == true ]] && ! docker network rm "$GALARIS_BROWSER_TEST_NETWORK" >/dev/null; then
        echo 'Failed to remove the isolated browser network.' >&2
        if ((status == 0)); then status=1; fi
    fi
    if [[ "$network_created" == true ]] && ! docker network rm "$GALARIS_RUST_TEST_NETWORK" >/dev/null; then
        echo 'Failed to remove the isolated Rust test network.' >&2
        if ((status == 0)); then status=1; fi
    fi
    exit "$status"
}
trap cleanup EXIT
trap 'printf "Rust test failed at %s:%s (status %s)\n" "${BASH_SOURCE[0]:-bin/test-back.sh}" "$LINENO" "$?" >&2' ERR
trap 'exit 130' INT
trap 'exit 143' TERM

network_options=()
if [[ "$scope" == "--process-python" || "$scope" == "--filter" || "$scope" == "--quick" || "$scope" == --events* || "$scope" == "--agent-browser" || "$scope" == --auth* || "$scope" == "--checkout" || "$scope" == "--console-admin" || "$scope" == "--upgrade" ]]; then network_options+=(--internal); fi
source bin/test-network.sh
create_test_network "$GALARIS_RUST_TEST_NETWORK" "${network_options[@]}"
network_created=true

start_browser_executor() {
    export GALARIS_BROWSER_TEST_NETWORK="${project}-browser"
    create_test_network "$GALARIS_BROWSER_TEST_NETWORK" --internal
    browser_network_created=true
    compose+=(-f back/tests/compose/browser.yaml)
    "${compose[@]}" up --build --detach --wait --wait-timeout 60 browser-executor
}

database() {
    "${compose[@]}" exec -T postgres psql -XAt -v ON_ERROR_STOP=1 -U rust_test -d rust_test "$@"
}
# In-process suites use the server already built alongside their test binary.
# They need neither the deployed editor bundles nor a running HTTP service.
start_unit_database() {
    "${compose[@]}" build unit
    "${compose[@]}" up --detach --wait --wait-timeout 60 postgres
    "${compose[@]}" run --rm --no-deps -e APP_ENV=test -e POSTGRES_HOST=postgres \
        -e POSTGRES_DB=rust_test -e POSTGRES_USER=rust_test -e 'POSTGRES_PASSWORD=synthetic@rust:test/only' \
        unit /build/galaris-backend dbadmin synchronize --mode test >/dev/null
}
prepare_dbadmin_databases() (
    source back/tests/rust-suites.sh
    create_test_database() {
        database -c "CREATE DATABASE $POSTGRES_DB" >/dev/null
    }
    if [[ "$scope" == --quick && "$coverage_filter" != --main && -z "${1:-}" ]]; then
        dbadmin_tests create_test_database "$recovery_test"
    else
        dbadmin_tests create_test_database "${1:-}"
    fi
)
dbadmin() {
    "${compose[@]}" exec -T backend galaris-backend dbadmin "$@"
}

# Keep the CLI available against an empty database. The HTTP server reads
# application tables on startup and must wait for the first real sync.
start_dbadmin_cli() {
    "${compose[@]}" up --no-build --detach --wait --wait-timeout 60 postgres
    "${compose[@]}" -f - up --no-build --detach --no-deps backend <<'YAML'
services:
    backend:
        entrypoint: ["sleep", "infinity"]
        healthcheck:
            disable: true
YAML
}

if [[ "$scope" == "--process-python" ]]; then
    "${compose[@]}" build backend python-peer
    "${compose[@]}" up --no-build --detach --wait --wait-timeout 60 postgres python-peer
    "${compose[@]}" run --rm --no-deps backend dbadmin synchronize --mode test >/dev/null
    "${compose[@]}" up --no-build --detach --wait --wait-timeout 60 backend
    source back/tests/process_python.sh
    exit 0
fi

if [[ "$scope" == "--upgrade" ]]; then
    "${compose[@]}" build backend
    start_dbadmin_cli
    source back/tests/dbadmin/populated.sh
    exit 0
fi

agent_database_tests() {
    local browser_test=app::work::native_router::tests::explicit_exec::browser::postgres_work_http_browser_session_is_private_and_released
    local claude_browser_test=app::work::native_router::tests::claude::browser::postgres_work_official_claude_recovers_before_browser_approval
    local html_test=app::chat::history_router::previews::tests::postgres_chat_html_thumbnail_renders_script_and_rechecks_visibility
    local options=()
    if [[ -z "$scope" || "$scope" == --agentic || "$scope" == --quick || "$scope" == --filter ]]; then
        compose+=(-f back/tests/compose/media.yaml)
    fi
    if [[ "$scope" == --quick && "$RUST_TEST_COVERAGE" == 1 ]]; then
        options+=(-v "$coverage_dir:/reports" -e RUST_TEST_COVERAGE=1)
    fi
    if [[ "$scope" == --events-producers ]]; then
        options+=(-v "$PWD/back/tests/events-producers.sh:/events-producers.sh:ro")
    fi
    if [[ -z "$scope" || "$scope" == --work || "$scope" == --agentic || "$coverage_filter" == --main ||
          ( "$scope" == --filter && ( "$browser_test" == *"$filter"* || "$claude_browser_test" == *"$filter"* || "$html_test" == *"$filter"* ) ) ]]; then
        start_browser_executor
        options+=(--use-aliases)
    fi
    "${compose[@]}" run --rm --no-deps "${options[@]}" \
        -e APP_ENV=test -e POSTGRES_HOST=postgres -e POSTGRES_DB=rust_test -e POSTGRES_USER=rust_test \
        -e 'POSTGRES_PASSWORD=synthetic@rust:test/only' \
        -e 'GALARIS_INFERENCE_TEST_DATABASE_URL=postgres://rust_test:synthetic%40rust%3Atest%2Fonly@postgres:5432/rust_test' \
        unit bash -eo pipefail -c '
            source /build/rust-suites.sh
            if [ "$1" = "--quick" ]; then
                if [ "${RUST_TEST_COVERAGE:-0}" = 1 ]; then
                    export LLVM_PROFILE_FILE="$TMPDIR/rust-%m.profraw"
                    # The instrumented, unoptimized DbAdmin convergence future
                    # exceeds the default libtest stack. Leave release unchanged.
                    export RUST_MIN_STACK=8388608
                fi
                if [ "$4" != --main ]; then
                    quick_tests "$4"
                    if [ "${RUST_TEST_COVERAGE:-0}" = 1 ]; then
                        bash /build/coverage.sh "${4:-quick}"
                    fi
                    exit 0
                fi
                # The main measurement uses the same media, PostgreSQL and
                # dedicated DbAdmin selection as the release harness below.
                check_ignored_inventory
                ordinary_tests
            fi
            if [ "$1" = "--agentic" ]; then check_ignored_inventory; fi
            if [ -z "$1" ] || [ "$1" = "--agentic" ] || [ "$4" = --main ]; then media_store_test; fi
            if [ "$1" = "--events-producers" ]; then
                exec bash /events-producers.sh
            fi
            if [ "$1" = "--console-admin" ]; then
                required_test "$console_test"
                exit 0
            fi
            if [ "$1" = "--events-consumers" ]; then
                postgres_cases "${event_consumer_cases[@]}"
                exit 0
            fi
            if [ "$1" = "--events" ]; then
                test_batch event_launch_
                postgres_cases \
                    core::storage::disk::staging::postgres_staged_upload_preserves_uncertain_commits_and_prior_links \
                    app::file_share::downloads::tests::postgres_managed_file_download_keeps_owner_scope_and_streams_existing_bytes \
                    app::file_share::indexing::known::tests::postgres_file_index_known_refresh_preserves_chat_identity_and_rejects_stale_rebinding \
                    app::file_share::indexing::repair::tests::postgres_file_index_repair_preserves_identity_and_fences_old_observations \
                    app::file_share::indexing::tests::postgres_file_index_http_scopes_progress_cancellation_and_retries \
                    app::dream::scheduler::tests::postgres_dream_scheduler_pauses_reclaims_and_projects_once \
                    app::dream::scheduler::publisher::tests::postgres_dream_publisher_fences_replacements_and_counts_replayable_work \
                    bridge::mail::journal::tests::postgres_mail_journal_projects_scoped_receipts_review_and_work_without_provider \
                    app::dream::receipts::tests::postgres_dream_receipts_http_filters_previews_and_live_grants \
                    core::websocket::tests::postgres_websocket_long_work_projection_uses_a_bounded_notice_and_live_room_scope \
                    app::goal::calendar::tests::postgres_goal_recurrence_projects_and_recovers_exact_durable_passage
                exit 0
            fi
            if [ "$1" = "--filter" ]; then
                if [[ "app::plugin::provider_tests::postgres_signed_provider_http_install_activate_replace_and_withdraw" == *"$4"* || "$4" == *"provider_router::tests::signed"* ]]; then
                    printf "%s\n" "0.2.0" > /opt/galaris-version
                    export PLUGIN_TRUSTED_PUBLISHERS="$2" PLUGIN_EXECUTABLE_PUBLISHERS="$3"
                fi
                filtered_tests "$4"
                exit 0
            fi
            if [ "$1" = "--project" ]; then
                test_batch app::project:: --include-ignored --test-threads=1
                exit 0
            fi
            if [ "$1" = "--work" ]; then
                test_batch app::work::
                echo "Work SSH interactions use make tests-rust-checkout."
                test_batch app::work:: --ignored --skip ::work_console_with_ssh --test-threads=1
                exit 0
            fi
            if [ "$1" = "--memory" ]; then
                export TZ=Europe/Paris
                test_batch app::memory::cleanup_journal:: --ignored --test-threads=1
                test_batch app::memory::browse:: app::memory::router:: app::memory::indexing:: --test-threads=1
                postgres_cases \
                    app::memory::browse::semantic::tests::postgres_complete_current_semantic_candidates \
                    app::memory::router::tests::hybrid::postgres_memory_browse_hybrid_rechecks_authorization_after_embedding
                test_batch app::memory::browse:: app::memory::router:: app::memory::indexing:: --ignored --test-threads=1 \
                    --skip app::memory::browse::semantic::tests::postgres_complete_current_semantic_candidates \
                    --skip app::memory::router::tests::hybrid::postgres_memory_browse_hybrid_rechecks_authorization_after_embedding
                exit 0
            fi
            if [ "$1" = "--auth" ]; then
                postgres_cases \
                    core::user::session_reads::postgres_auth_session_reads_recheck_credentials \
                    core::authorize::access_observer_tests::postgres_role_access_hook_observes_committed_changes_without_reversing_them \
                    app::document::team_tests::postgres_team_management_preserves_membership_authorization_projection_and_audits \
                    app::agent::preparation::tests::postgres_agent_preparation_http_limits_catalogues_and_manager_scope \
                    app::agent::management_read::tests::postgres_agent_management_http_separates_owner_dialogue_and_live_role_scope \
                    app::agent::team_membership::tests::postgres_agent_team_membership_http_preserves_roles_projection_and_audit \
                    app::agent::avatar::tests::postgres_agent_avatar_http_checks_live_scope_and_preserves_revisions \
                    app::agent::avatar::tests::generation_tests::postgres_public_portrait_generation_admits_journals_and_guards_publication \
                    app::agent::creation::tests::postgres_agent_creation_http_is_scoped_and_atomic \
                    app::agent::edit::tests::postgres_agent_edit_http_keeps_omissions_and_rolls_back_manager_and_memberships \
                    app::agent::archive::tests::postgres_agent_archive_http_releases_code_and_revokes_derived_access_atomically \
                    app::llm::model_admission::tests::postgres_codex_rechecks_confirmation_owner_and_credential_before_permit \
                    app::llm::model_admission::tests::postgres_capped_requester_and_provider_limits_are_enforced_before_physical_admission \
                    app::llm::call_router::tests::postgres_running_calls_http_keeps_live_scope_filters_and_private_traces \
                    core::params::routes::tests::postgres_params_http_preserves_legacy_secrets_and_enforces_domain_grants \
                    app::lab::routes::tests::postgres_lab_judge_repeatability_checks_live_rights_and_reads_only_historical_evidence \
                    app::lab::routes::tests::postgres_lab_work_follows_agent_ownership_without_copying_work \
                    app::lab::routes::tests::postgres_lab_datasets_isolate_mechanisms_and_retain_run_evidence
                exit 0
            fi
            if [ "$1" = "--calendar" ]; then
                test_batch app::calendar::
                test_batch bridge::calendar::
                test_batch app::connection::calendar_oauth::
                test_batch app::process::execution_plan::
                test_batch postgres_services_calendar_ --ignored --test-threads=1
                test_batch ::postgres_calendar_ --ignored --test-threads=1
                test_batch postgres_services_and_connections_http_ --ignored --test-threads=1
                exit 0
            fi
            if [ "$1" = "--agentic" ]; then
                test_batch
                test_batch ::official_cli_ --ignored --test-threads=1
            fi
            if [ "$1" != "--dbadmin" ]; then
                # Only this disposable test container trusts the signed provider fixture.
                printf "%s\n" "0.2.0" > /opt/galaris-version
                export PLUGIN_TRUSTED_PUBLISHERS="$2" PLUGIN_EXECUTABLE_PUBLISHERS="$3"
                test_batch ::postgres_ --ignored --test-threads=1
            else
                # The CLI exercises above alter rust_test. Keep this ordinary
                # PostgreSQL scenario on the same fresh schema as the main suite.
                postgres_cases core::dbadmin::internal_secrets::tests::postgres_dbadmin_internal_secrets_preserve_identity_and_reject_bad_preferences
            fi
            if [ "$1" != "--agentic" ]; then
                dbadmin_tests required_test
            fi
            if [ "$4" = --main ]; then bash /build/coverage.sh main; fi
        ' _ "$scope" '{"synthetic":"ee45ecb9aca01a0abd83ef56dd985c8c874e6e7f4aebcedf20bd8d88c2a0add7"}' '["synthetic"]' "$filter"
}

checkout_database_test() {
    local ssh_filter
    # The Code room test exercises an unavailable console in the main suite.
    # Run its successful open and preview path against a fresh SFTP repository.
    for ssh_filter in work_console_with_ssh claude_checkout_with_ssh \
        app::code::repositories::tests::postgres_code_http_room_history_and_direct_reads_recheck_access; do
        "${compose[@]}" run --rm --no-deps \
            -e APP_ENV=test -e POSTGRES_HOST=postgres -e POSTGRES_DB=rust_test -e POSTGRES_USER=rust_test \
            -e 'POSTGRES_PASSWORD=synthetic@rust:test/only' \
            -e 'GALARIS_INFERENCE_TEST_DATABASE_URL=postgres://rust_test:synthetic%40rust%3Atest%2Fonly@postgres:5432/rust_test' \
            -e GALARIS_TEST_SFTP_FILTER="$ssh_filter" \
            checkout bash /build/console-sftp-fixture.sh --disposable-docker-build
    done
}

if [[ "$scope" == "--agent-browser" ]]; then
    plugin_test=false
    for spec in "${playwright[@]}"; do
        if [[ "${spec##*/}" == plugin-release-lifecycle.spec.mjs ]]; then
            plugin_test=true
            export GALARIS_BUILD_VERSION=0.3.2
            break
        fi
    done
    pinned=false
    if [[ -n "${GALARIS_RELEASE_RUST_IMAGE:-}${GALARIS_RELEASE_FRONTEND_IMAGE:-}" ]]; then
        [[ "${GALARIS_RELEASE_RUST_IMAGE:-}" =~ ^sha256:[0-9a-f]{64}$ &&
           "${GALARIS_RELEASE_FRONTEND_IMAGE:-}" =~ ^sha256:[0-9a-f]{64}$ ]] || exit 2
        pinned=true
        compose+=(-f tooling/compose/agent.yaml)
        "${compose[@]}" build agent-browser
    else
        "${compose[@]}" build backend agent-ui agent-browser
    fi

    for spec in "${playwright[@]}"; do
        if [[ "${spec##*/}" == project.spec.mjs || "${spec##*/}" == memory-graph.spec.mjs || "${spec##*/}" == file-indexing.spec.mjs || "${spec##*/}" == office-thumbnails.spec.mjs ]]; then
            # PDF export and document thumbnails require the isolated renderer.
            start_browser_executor
            break
        fi
    done
    "${compose[@]}" up --no-build --detach --wait --wait-timeout 60 postgres
    for spec in "${playwright[@]}"; do
        if [[ "${spec##*/}" == provider-usage.spec.mjs* ]]; then
            compose+=(-f back/tests/compose/provider.yaml)
            "${compose[@]}" up --no-build --detach --wait agent-ui
            "${compose[@]}" run --rm -T --no-deps --entrypoint sh agent-browser provider-tls.sh
            break
        fi
    done
    if "$plugin_test"; then
        compose+=(-f back/tests/compose/plugin.yaml)
    fi
    "${compose[@]}" run --rm --no-deps --user 0:0 --entrypoint chown backend 65534:65534 /data/files
    "${compose[@]}" run --rm --no-deps backend dbadmin synchronize --mode test >/dev/null
    for spec in "${playwright[@]}"; do
        if [[ "${spec##*/}" == native-processes.spec.mjs ]]; then
            source back/tests/process_browser.sh
            break
        fi
    done
    reader=$(database -q < back/tests/agent/seed.sql)
    "${compose[@]}" up --no-build --detach --wait --wait-timeout 90 backend agent-ui
    if "$pinned"; then
        for service in backend agent-ui; do
            expected=$GALARIS_RELEASE_RUST_IMAGE
            if [[ "$service" == agent-ui ]]; then expected=$GALARIS_RELEASE_FRONTEND_IMAGE; fi
            container=$("${compose[@]}" ps -q "$service")
            test "$(docker inspect --format '{{.Image}}' "$container")" = "$expected"
        done
    fi
    observed=$(printf '%s' "$reader" | "${compose[@]}" run --rm -T --no-deps \
        -e "AGENT_BROWSER=${AGENT_BROWSER:-chromium}" agent-browser)
    report=$(database -q < back/tests/agent/verify.sql)
    mapfile -t records <<< "$report"
    # One row of task and message IDs, then four input/result pairs. The two Chat generations
    # straddle one approval checkpoint within the same inference.
    if [[ -z "$observed" || ${#records[@]} != 9 || "$observed" != "${records[0]}" ]]; then
        echo 'Task receipt, Chat deliveries or run file count did not match persisted data.' >&2
        exit 1
    fi
    printf '%s\n' "${records[@]:1}" | "${compose[@]}" exec -T backend sha256sum --strict --status -c -
    echo 'Chat approval, recovery, task creation and dispatched Work verified.'
    if ((${#playwright[@]})); then
        # The PWA journey reopens the verified conversation. Keep disposable
        # credentials on stdin, outside the command line, logs and reports.
        printf '%s' "$reader" | "${compose[@]}" run --rm -T --no-deps --entrypoint sh agent-browser -ec '
            export GALARIS_E2E_READER=$(cat)
            exec xvfb-run -a npm test -- "$@"
        ' sh "${playwright[@]}"
    fi
    exit 0
fi

if [[ "$scope" == "--events" ]]; then
    "${compose[@]}" up --detach --wait --wait-timeout 60 postgres
    if [[ "$events_files_only" == true || "$events_commands_only" == true ]]; then
        "${compose[@]}" build backend
    elif [[ "$events_admin_only" == true ]]; then
        "${compose[@]}" build backend events-ui events-browser
    else
        "${compose[@]}" build unit backend events-ui events-browser
    fi
    "${compose[@]}" run --rm --no-deps backend dbadmin synchronize --mode test >/dev/null
    # Keep the HTTP servers independent of active Work fixtures left by the
    # WebSocket tests. Dream must use its real idle guard in both scenarios.
    database -q -c 'CREATE DATABASE rust_events TEMPLATE rust_test'
    if [[ "$events_files_only" == false && "$events_admin_only" == false && "$events_commands_only" == false ]]; then agent_database_tests; fi
    source back/tests/events.sh
    exit 0
fi

if [[ "$scope" == "--checkout" ]]; then
    # Resolve the server and test sources in the same build. A second build
    # after database setup could pick up a different revision of the checkout.
    "${compose[@]}" build backend checkout
    "${compose[@]}" up --detach --wait --wait-timeout 60 postgres
    "${compose[@]}" run --rm --no-deps backend dbadmin synchronize --mode test
    checkout_database_test
    exit 0
fi

if [[ "$scope" == "--console-admin" ]]; then
    "${compose[@]}" build backend ssh-executor unit
    "${compose[@]}" up --detach --wait --wait-timeout 60 postgres ssh-executor
    "${compose[@]}" run --rm --no-deps backend dbadmin synchronize --mode test >/dev/null
    "${compose[@]}" up --detach --wait --wait-timeout 60 backend
    source back/tests/console-admin.sh
    exit 0
fi

if [[ "$scope" == "--document" ]]; then
    compose+=(-f back/tests/compose/document.yaml)
    "${compose[@]}" build backend
    "${compose[@]}" up --detach --wait --wait-timeout 60 postgres
    "${compose[@]}" run --rm --no-deps backend dbadmin synchronize --mode test >/dev/null
    "${compose[@]}" up --detach --wait --wait-timeout 60 backend
    source back/tests/document-source.sh
    source back/tests/document-create.sh
    source back/tests/document-classification.sh
    source back/tests/document-attachment-metadata.sh
    source back/tests/document-summary-edit.sh
    source back/tests/document-logical-folder.sh
    source back/tests/document-library-keywords.sh
    source back/tests/document-order-batch.sh
    source back/tests/document-order.sh
    source back/tests/document-order-sort.sh
    source back/tests/document-sharing-level.sh
    source back/tests/document-single-grant.sh
    source back/tests/document-folder-sharing.sh
    source back/tests/document-ownership.sh
    source back/tests/document-owner-batch.sh
    source back/tests/document-global-access.sh
    source back/tests/document-collaborator-put.sh
    source back/tests/document-collaborator-delete.sh
    exit 0
fi

if [[ "$scope" == --auth* ]]; then
    compose+=(-f back/tests/compose/auth.yaml)
    auth_services=(backend auth-client smtp)
    if [[ "$scope" == --auth ]]; then auth_services+=(unit); fi
    "${compose[@]}" build "${auth_services[@]}"
    "${compose[@]}" up --detach --wait --wait-timeout 60 postgres smtp
    if [[ "$scope" == --auth ]]; then
        # First signup must run without other accounts, independent of the two HTTP fixtures below.
        database -c 'CREATE DATABASE rust_account_observer' >/dev/null
        "${compose[@]}" run --rm --no-deps -e POSTGRES_HOST=postgres -e POSTGRES_DB=rust_account_observer \
            backend dbadmin synchronize --mode test >/dev/null
        "${compose[@]}" run --rm --no-deps -e APP_ENV=test \
            -e 'GALARIS_ACCOUNT_OBSERVER_TEST_DATABASE_URL=postgres://rust_test:synthetic%40rust%3Atest%2Fonly@postgres:5432/rust_account_observer' \
            unit bash -eo pipefail -c 'source /build/rust-suites.sh; required_test "$account_test"'
    fi
    database -c 'CREATE DATABASE rust_cutover' >/dev/null
    "${compose[@]}" run --rm --no-deps rust-cutover dbadmin synchronize --mode test >/dev/null
    "${compose[@]}" run --rm --no-deps backend dbadmin synchronize --mode test >/dev/null
    "${compose[@]}" up --no-build --detach --wait --wait-timeout 60 backend
    source back/tests/auth.sh
    source back/tests/auth_cutover.sh
    "${compose[@]}" run --rm --no-deps -T auth-client realtime.py
    if [[ "$scope" == --auth ]]; then
        # The HTTP probes are finished. A live worker would race the observer
        # checks and hold connections to the disposable test database.
        "${compose[@]}" stop backend
        agent_database_tests
    fi
    exit 0
fi

if [[ "$scope" == --live-image ]]; then
    # Keep credentials off the command line, Docker configuration and test logs.
    set +x
    read -rp "Provider (fireworks or openrouter): " provider
    read -rp "Vision model: " model
    read -rsp 'API key (provider charges may apply): ' credential
    printf '\n'
    [[ -n "$credential" && -n "$model" ]] || exit 2
    compose+=(-f back/tests/compose/quick.yaml)
    start_unit_database
    printf '%s\n' "$provider" "$model" "$credential" | "${compose[@]}" run -T --rm --no-deps \
        -e APP_ENV=test -e POSTGRES_HOST=postgres -e POSTGRES_DB=rust_test -e POSTGRES_USER=rust_test \
        -e 'POSTGRES_PASSWORD=synthetic@rust:test/only' -e RUST_MIN_STACK=8388608 \
        -e 'GALARIS_INFERENCE_TEST_DATABASE_URL=postgres://rust_test:synthetic%40rust%3Atest%2Fonly@postgres:5432/rust_test' \
        unit bash -eo pipefail -c 'source /build/rust-suites.sh; checked_tests 1 --ignored --nocapture --exact "$live_image_test"'
    exit 0
fi

if [[ "$scope" == --quick ]]; then
    compose+=(-f back/tests/compose/quick.yaml)
    start_unit_database
    if [[ -z "$coverage_filter" || "$coverage_filter" == --main ]]; then
        prepare_dbadmin_databases
        database < back/tests/dbadmin/file-access.sql >/dev/null
        echo "Verified effective access through overlapping teams and independent file owners."
    else
        prepare_dbadmin_databases "$coverage_filter"
    fi
    if [[ "$RUST_TEST_COVERAGE" == 1 ]]; then
        filter="$coverage_filter"
        mkdir -p "$PWD/artifacts/rust-coverage"
        coverage_dir=$(mktemp -d "$PWD/artifacts/rust-coverage/$(date -u +%Y%m%dT%H%M%SZ)-$$-XXXXXXXX")
    fi
    agent_database_tests
    if [[ "$RUST_TEST_COVERAGE" == 1 ]]; then
        test -s "$coverage_dir/domains.csv"
        test -s "$coverage_dir/lines.lcov"
        echo "Rust line coverage for ${filter:-quick}: $coverage_dir"
    fi
    exit 0
fi

if [[ "$scope" == "--filter" || "$scope" == "--events-consumers" || "$scope" == "--events-producers" || "$scope" == "--agentic" || "$scope" == "--work" || "$scope" == "--project" || "$scope" == "--memory" || "$scope" == "--calendar" ]]; then
    start_unit_database
    if [[ "$scope" == --filter ]]; then prepare_dbadmin_databases "$filter"; fi
    if [[ "$scope" == --events-consumers ]]; then
        database < back/tests/dbadmin/file-access.sql >/dev/null
        echo "Verified effective access through overlapping teams and independent file owners."
    fi
    agent_database_tests
    exit 0
fi
"${compose[@]}" build unit backend
if [[ "$scope" == "--dbadmin" ]]; then
    "${compose[@]}" run --rm --no-deps unit bash -eo pipefail -c 'source /build/rust-suites.sh; test_batch core::dbadmin::'
else
    "${compose[@]}" run --rm --no-deps unit
fi
start_dbadmin_cli

request() {
    "${compose[@]}" exec -T backend curl --silent --show-error --max-time 5 "$@"
}

assert_readiness() {
    local response
    response=$(request --write-out $'\n%{http_code}' "$base/ready")
    test "${response##*$'\n'}" = "$1"
    jq -e --arg status "$2" --arg database "$3" '
        .status == $status
        and .checks.database == {status: $database, critical: true, restarts: 0}
        and .checks.runtime_supervisor == {status: "ok", critical: true, restarts: 0}
        and (.loop_lag_seconds | type == "number" and . >= 0)
        and (.monitor_age_seconds | type == "number" and . >= 0)
    ' <<< "${response%$'\n'*}" >/dev/null
}

base=http://127.0.0.1:8000/api/health
"${compose[@]}" exec -T backend sh -ec '! command -v atlas'
test "$("${compose[@]}" exec -T postgres psql -XAt -U rust_test -d rust_test \
    -c "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'")" = 0

role_manifest=$(cat <<'JSON'
{
  "roles": {
    "Fixture readers": {"comment": "Read-only fixture's group"},
    "roles_aaa_reader": {"login": true, "inherit": false, "connection_limit": 4,
                         "valid_until": "2042-06-07T04:05:06+02:00"},
    "roles_zzz_delegate": {"create_db": true}
  },
  "memberships": [
    {"role":"Fixture readers","member":"roles_aaa_reader","grantor":"roles_zzz_delegate",
     "admin":false,"inherit":true,"set":false},
    {"role":"Fixture readers","member":"roles_aaa_reader","grantor":"rust_test",
     "admin":false,"inherit":false,"set":true},
    {"role":"Fixture readers","member":"roles_zzz_delegate","grantor":"rust_test",
     "admin":true,"inherit":false,"set":true}
  ]
}
JSON
)
role_diff=$(dbadmin roles diff - <<<"$role_manifest")
[[ "$role_diff" == *'GRANT \"Fixture readers\" TO \"roles_zzz_delegate\"'*'GRANTED BY \"roles_zzz_delegate\"'* ]]
test "$(database -c "SELECT count(*) FROM pg_roles WHERE rolname = 'roles_aaa_reader'")" = 0
test "$(dbadmin roles apply - <<<"$role_manifest")" = "$role_diff"
[[ "$(dbadmin roles apply - <<<"$role_manifest")" == *'"steps": []'* ]]
role_snapshot=$(dbadmin roles export 'Fixture readers' roles_aaa_reader roles_zzz_delegate)
[[ "$role_snapshot" == *'"valid_until": "2042-06-07 02:05:06+00"'* ]]
[[ "$role_snapshot" == *'"grantor": "roles_zzz_delegate"'* && "$role_snapshot" == *'"grantor": "rust_test"'* ]]
test "$(database -d postgres -c "SELECT rolconnlimit FROM pg_roles WHERE rolname = 'roles_aaa_reader'")" = 4
if dbadmin roles export roles_missing; then
    echo 'DbAdmin unexpectedly exported a missing role.' >&2
    exit 1
fi

database <<'SQL' >/dev/null
ALTER ROLE roles_aaa_reader PASSWORD 'synthetic-only roles reader';
CREATE ROLE roles_unmanaged;
GRANT "Fixture readers" TO roles_unmanaged GRANTED BY roles_zzz_delegate;
GRANT pg_read_all_settings TO roles_aaa_reader;
CREATE SCHEMA protocol_role_probe AUTHORIZATION "Fixture readers";
GRANT USAGE ON SCHEMA protocol_role_probe TO "Fixture readers";
SQL
role_password=$(database -c "SELECT rolpassword FROM pg_authid WHERE rolname = 'roles_aaa_reader'")
test -n "$role_password"
role_snapshot_with_password=$(dbadmin roles export 'Fixture readers' roles_aaa_reader roles_zzz_delegate)
[[ "$role_snapshot_with_password" != *"synthetic-only roles reader"* && "$role_snapshot_with_password" != *"$role_password"* ]]
[[ "$(dbadmin roles apply - <<<"$role_manifest")" == *'"steps": []'* ]]
test "$(database -c "SELECT pg_has_role('roles_aaa_reader', 'pg_read_all_settings', 'MEMBER')")" = t
dbadmin roles apply - --prune <<<"$role_manifest" >/dev/null
test "$(database -c "SELECT pg_has_role('roles_aaa_reader', 'pg_read_all_settings', 'MEMBER')")" = f
test "$(database -c "SELECT has_schema_privilege('roles_aaa_reader', 'protocol_role_probe', 'USAGE')")" = t
test "$(database -c "SELECT pg_has_role('roles_aaa_reader', 'Fixture readers', 'SET')")" = t
test "$(database -c "SELECT rolpassword FROM pg_authid WHERE rolname = 'roles_aaa_reader'")" = "$role_password"
test "$(dbadmin roles export 'Fixture readers' roles_aaa_reader roles_zzz_delegate)" = "$role_snapshot"

role_downgrade=$(cat <<'JSON'
{
  "roles": {
    "roles_aaa_reader":{"login":true,"connection_limit":2},
    "roles_zzz_delegate":{"create_db":true}
  },
  "memberships":[
    {"role":"Fixture readers","member":"roles_zzz_delegate","grantor":"rust_test",
     "admin":false,"inherit":true,"set":false}
  ]
}
JSON
)
if role_blocker=$(dbadmin roles apply - --prune <<<"$role_downgrade"); then
    echo 'DbAdmin unexpectedly cascaded a revoke into an unmanaged role.' >&2
    exit 1
fi
[[ "$role_blocker" == *'ADMIN dependencies'* ]]
test "$(database -c "SELECT rolconnlimit FROM pg_roles WHERE rolname = 'roles_aaa_reader'")" = 4
database -c 'REVOKE "Fixture readers" FROM roles_unmanaged GRANTED BY roles_zzz_delegate' >/dev/null
dbadmin roles apply - --prune <<<"$role_downgrade" >/dev/null
[[ "$(dbadmin roles diff - --prune <<<"$role_downgrade")" == *'"steps": []'* ]]
test "$(database -c "SELECT pg_has_role('roles_aaa_reader', 'Fixture readers', 'MEMBER')")" = f
test "$(database -c "SELECT admin_option::text || ':' || inherit_option || ':' || set_option FROM pg_auth_members JOIN pg_roles ON pg_roles.oid = roleid WHERE rolname = 'Fixture readers' AND member = 'roles_zzz_delegate'::regrole")" = 'false:true:false'
test "$(database -c "SELECT rolconnlimit FROM pg_roles WHERE rolname = 'roles_aaa_reader'")" = 2
test "$(database -c "SELECT rolpassword FROM pg_authid WHERE rolname = 'roles_aaa_reader'")" = "$role_password"

roles_denied=(-e POSTGRES_USER=roles_aaa_reader -e 'POSTGRES_PASSWORD=synthetic-only roles reader')
if "${compose[@]}" exec -T "${roles_denied[@]}" backend galaris-backend dbadmin roles apply - <<<'{"roles":{"roles_unauthorized":{}}}'; then
    echo 'DbAdmin unexpectedly allowed an ordinary login to create a PostgreSQL role.' >&2
    exit 1
fi
test "$(database -c "SELECT count(*) FROM pg_roles WHERE rolname = 'roles_unauthorized'")" = 0

role_removal='{"roles":{"roles_rollback_new":{}},"remove_roles":["Fixture readers","roles_zzz_delegate"]}'
if dbadmin roles apply - <<<"$role_removal"; then
    echo 'DbAdmin unexpectedly deleted roles without --prune.' >&2
    exit 1
fi
if dbadmin roles apply - --prune <<<"$role_removal"; then
    echo 'DbAdmin unexpectedly removed a role owning a schema.' >&2
    exit 1
fi
test "$(database -c "SELECT count(*) FROM pg_roles WHERE rolname = 'roles_rollback_new'")" = 0
database -c 'DROP SCHEMA protocol_role_probe' >/dev/null
dbadmin roles apply - --prune <<<'{"roles":{},"remove_roles":["Fixture readers","roles_zzz_delegate","roles_aaa_reader"]}' >/dev/null
[[ "$(dbadmin roles apply - --prune <<<'{"roles":{},"remove_roles":["Fixture readers","roles_zzz_delegate","roles_aaa_reader"]}')" == *'"steps": []'* ]]
test "$(database -c "SELECT count(*) FROM pg_roles WHERE rolname = 'roles_unmanaged'")" = 1
dbadmin roles apply - <<<"$role_snapshot" >/dev/null
test "$(dbadmin roles export 'Fixture readers' roles_aaa_reader roles_zzz_delegate)" = "$role_snapshot"
test "$(database -c "SELECT rolpassword IS NULL FROM pg_authid WHERE rolname = 'roles_aaa_reader'")" = t
dbadmin roles apply - --prune <<<'{"roles":{},"remove_roles":["Fixture readers","roles_zzz_delegate","roles_aaa_reader"]}' >/dev/null
database -c 'DROP ROLE roles_unmanaged' >/dev/null
echo 'PostgreSQL role manifests, delegated grants, scoped pruning, password preservation, permissions, and rollback passed.'

role_settings_manifest=$(cat <<'JSON'
{"roles":{"roles_settings_probe":{"login":true,"settings":{"search_path":"\"Case,value\", \"$user\", public","statement_timeout":"1000ms","galaris.fixture":"value=quoted,yes"},"database_settings":{"rust_test":{"statement_timeout":"250ms"},"postgres":{"statement_timeout":"500ms"}}}}}
JSON
)
role_settings_diff=$(dbadmin roles diff - <<<"$role_settings_manifest")
[[ "$role_settings_diff" == *'FROM CURRENT'* && "$role_settings_diff" == *'IN DATABASE \"rust_test\"'* ]]
test "$(database -c "SELECT to_regrole('roles_settings_probe') IS NULL")" = t
test "$(dbadmin roles apply - <<<"$role_settings_manifest")" = "$role_settings_diff"
role_settings_export=$(dbadmin roles export roles_settings_probe)
[[ "$role_settings_export" == *'"statement_timeout": "1000ms"'* && "$role_settings_export" == *'"galaris.fixture": "value=quoted,yes"'* ]]
[[ "$(dbadmin roles apply - <<<"$role_settings_export")" == *'"steps": []'* ]]
test "$(database -U roles_settings_probe -c "SELECT current_setting('search_path'),current_setting('statement_timeout'),current_setting('galaris.fixture')")" = '"Case,value", "$user", public|250ms|value=quoted,yes'
if setting_failure=$(dbadmin roles apply - <<<'{"roles":{"roles_settings_probe":{"login":true,"connection_limit":2,"settings":{"statement_timeout":"invalid-timeout"}}}}' 2>&1); then
    echo 'DbAdmin unexpectedly accepted an invalid role setting.' >&2
    exit 1
fi
[[ "$setting_failure" == *'SQLSTATE 22023'* ]]
test "$(dbadmin roles export roles_settings_probe)" = "$role_settings_export"
if missing_database=$(dbadmin roles apply - <<<'{"roles":{"roles_settings_missing":{"database_settings":{"no_role_settings_database":{}}}}}' 2>&1); then
    echo 'DbAdmin unexpectedly accepted a missing role-settings database.' >&2
    exit 1
fi
[[ "$missing_database" == *'Unknown PostgreSQL database'* ]]
test "$(database -c "SELECT to_regrole('roles_settings_missing') IS NULL")" = t
dbadmin roles apply - <<<'{"roles":{"roles_settings_probe":{"login":true,"database_settings":{"rust_test":{}}}}}' >/dev/null
test "$(database -U roles_settings_probe -c "SELECT current_setting('statement_timeout')")" = 1s
test "$(database -U roles_settings_probe -d postgres -c "SELECT current_setting('statement_timeout')")" = 500ms
dbadmin roles apply - <<<'{"roles":{"roles_settings_probe":{"login":true,"settings":{}}}}' >/dev/null
test "$(database -U roles_settings_probe -c "SELECT current_setting('statement_timeout')")" = 0
test "$(database -U roles_settings_probe -d postgres -c "SELECT current_setting('statement_timeout')")" = 500ms
[[ "$(dbadmin roles apply - <<<'{"roles":{"roles_settings_probe":{"login":true,"settings":{},"database_settings":{"rust_test":{}}}}}')" == *'"steps": []'* ]]
dbadmin roles apply - --prune <<<'{"roles":{},"remove_roles":["roles_settings_probe"]}' >/dev/null
echo 'PostgreSQL role settings round trips, quoted lists, per-database isolation, and rollback passed.'

database <<'SQL' >/dev/null
SET password_encryption = 'scram-sha-256';
CREATE ROLE roles_rename_source LOGIN PASSWORD 'synthetic-only roles rename';
CREATE ROLE roles_rename_member;
GRANT roles_rename_source TO roles_rename_member;
GRANT pg_read_all_settings TO roles_rename_source;
ALTER ROLE roles_rename_source SET search_path TO public, "Name,with comma";
ALTER ROLE roles_rename_source IN DATABASE rust_test SET work_mem TO '6MB';
SET password_encryption = 'md5';
CREATE ROLE roles_rename_md5 LOGIN PASSWORD 'synthetic-only rename-md5';
SQL
role_rename_manifest=$(cat <<'JSON'
{"roles":{"Renamed fixture role":{"login":true,"settings":{"search_path":"public, \"Name,with comma\""},"database_settings":{"rust_test":{"work_mem":"6MB"}}}},"rename_roles":{"roles_rename_source":"Renamed fixture role"}}
JSON
)
role_identity_before=$(database -c "SELECT oid, hashtextextended(rolpassword, 0), starts_with(rolpassword, 'SCRAM-SHA-256') FROM pg_authid WHERE rolname = 'roles_rename_source'")
role_rename_preview=$(dbadmin roles diff - <<<"$role_rename_manifest")
[[ "$role_rename_preview" == *'RENAME TO \"Renamed fixture role\"'* ]]
test "$(database -c "SELECT to_regrole('roles_rename_source') IS NOT NULL")" = t
test "$(dbadmin roles apply - <<<"$role_rename_manifest")" = "$role_rename_preview"
test "$(database -c "SELECT oid, hashtextextended(rolpassword, 0), starts_with(rolpassword, 'SCRAM-SHA-256') FROM pg_authid WHERE rolname = 'Renamed fixture role'")" = "$role_identity_before"
test "$(database -c "SELECT pg_has_role('roles_rename_member', 'Renamed fixture role', 'MEMBER'), pg_has_role('Renamed fixture role', 'pg_read_all_settings', 'MEMBER')")" = 't|t'
[[ "$(dbadmin roles apply - <<<"$role_rename_manifest")" == *'"steps": []'* ]]
if role_collision=$(dbadmin roles apply - <<<'{"roles":{"Renamed fixture role":{"login":true}},"rename_roles":{"roles_rename_member":"Renamed fixture role"}}' 2>&1); then
    echo 'DbAdmin unexpectedly accepted a role rename collision.' >&2
    exit 1
fi
[[ "$role_collision" == *'already exists'* ]]
if md5_rename=$(dbadmin roles apply - <<<'{"roles":{"roles_rename_md5_target":{"login":true}},"rename_roles":{"roles_rename_md5":"roles_rename_md5_target"}}' 2>&1); then
    echo 'DbAdmin unexpectedly accepted a role rename that clears an MD5 password.' >&2
    exit 1
fi
[[ "$md5_rename" == *'clear its MD5 password'* ]]
test "$(database -c "SELECT to_regrole('roles_rename_md5_target') IS NULL AND (SELECT starts_with(rolpassword,'md5') FROM pg_authid WHERE rolname='roles_rename_md5')")" = t
database -c 'DROP ROLE "Renamed fixture role", roles_rename_member, roles_rename_md5' >/dev/null
echo 'PostgreSQL role renames preserved role identity, settings, passwords and grants and rejected collisions.'

model_ddl=$(dbadmin ddl models)
[[ "$model_ddl" == *'"users": {'* && "$model_ddl" == *'"name": "default_digest"'* ]]
[[ "$model_ddl" == *'"table_dependencies": true'* && "$model_ddl" != *'dbadmin_rust_'* ]]
[[ "$model_ddl" == *'"name": "vector"'* && "$model_ddl" == *'"name": "pg_trgm"'* ]]
test "$(database -c "SELECT count(*) FROM pg_namespace WHERE nspname ~ '^dbadmin_rust_[0-9a-f]{32}$'")" = 0
test "$(database -c "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'")" = 0
test "$(database -c "SELECT count(*) FROM pg_extension WHERE extname IN ('vector', 'pg_trgm')")" = 0

database <<'SQL' >/dev/null
CREATE SCHEMA "DbAdmin fixture";
SET search_path TO "DbAdmin fixture";
CREATE TABLE items (
    id serial PRIMARY KEY,
    code varchar(40) NOT NULL UNIQUE CHECK (code IN ('original', 'next')),
    weight integer NOT NULL CHECK (weight BETWEEN 0 AND 100 AND weight <> 99),
    doubled integer GENERATED ALWAYS AS (weight * 2) STORED,
    related integer REFERENCES items(id),
    name text COLLATE "C"
);
COMMENT ON COLUMN items.name IS 'Value ''with quotes''';
CREATE SEQUENCE ticket START WITH 10 INCREMENT BY 2;
CREATE TABLE sensor (
    id bigint GENERATED ALWAYS AS IDENTITY (SEQUENCE NAME sensor_counter START WITH 13 INCREMENT BY 3 MAXVALUE 1000),
    reading numeric NOT NULL,
    UNIQUE (id)
);
CREATE INDEX weight_high ON items(weight DESC) WHERE weight > 5;
CREATE FUNCTION describe(text) RETURNS text LANGUAGE sql IMMUTABLE AS 'SELECT upper($1)';
CREATE FUNCTION describe(integer) RETURNS text LANGUAGE sql IMMUTABLE AS 'SELECT $1::text';
CREATE PROCEDURE add_item(text) LANGUAGE sql AS 'INSERT INTO "DbAdmin fixture".items(code, weight) VALUES ($1, 0)';
CREATE VIEW z_base AS SELECT id, code FROM items;
CREATE VIEW a_dependent AS SELECT id, describe(code) AS description FROM z_base;
CREATE MATERIALIZED VIEW ready AS SELECT count(*) AS total FROM a_dependent;
CREATE FUNCTION trim_code() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN NEW.code := trim(NEW.code); RETURN NEW; END';
CREATE TRIGGER clean BEFORE INSERT ON items FOR EACH ROW EXECUTE FUNCTION trim_code();
ALTER TABLE items ENABLE ALWAYS TRIGGER clean;
SQL
schema_ddl=$(dbadmin ddl export 'DbAdmin fixture')
full_export=$(dbadmin ddl export)
[[ "$full_export" == *'"DbAdmin fixture": {'* && "$full_export" == *'"public": {'* ]]
[[ "$full_export" != *'"pg_catalog": {'* && "$full_export" != *'"information_schema": {'* ]]
for kind in sequence primary-constraint unique-constraint check-constraint ref-constraint index function procedure view materialized-view trigger; do
    [[ "$schema_ddl" == *"\"kind\": \"$kind\""* ]]
done
database -c 'DROP SCHEMA "DbAdmin fixture" CASCADE' >/dev/null 2>&1
[[ "$(dbadmin ddl diff - <<<"$schema_ddl")" == *'CREATE SCHEMA'* ]]
test "$(database -c "SELECT to_regnamespace('\"DbAdmin fixture\"') IS NULL")" = t
dbadmin ddl apply - <<<"$schema_ddl" >/dev/null
test "$(dbadmin ddl export 'DbAdmin fixture')" = "$schema_ddl"
[[ "$(dbadmin ddl apply - <<<"$schema_ddl")" == *'"steps": []'* ]]
database <<'SQL' >/dev/null
CALL "DbAdmin fixture".add_item('  original  ');
ALTER TABLE "DbAdmin fixture".items ADD COLUMN extra text DEFAULT 'KEEP';
SQL
if dbadmin ddl apply - <<<"$schema_ddl"; then
    echo 'DbAdmin unexpectedly removed an extra column without explicit authorization.' >&2
    exit 1
fi
test "$(database -c 'SELECT code || extra FROM "DbAdmin fixture".items')" = originalKEEP
dbadmin ddl apply - --prune <<<"$schema_ddl" >/dev/null
test "$(database -c 'SELECT code FROM "DbAdmin fixture".items')" = original
test "$(dbadmin ddl export 'DbAdmin fixture')" = "$schema_ddl"
row_snapshot=$(dbadmin dataset export 'DbAdmin fixture' items id)
[[ "$row_snapshot" == *'"id": 1'* && "$row_snapshot" != *'"doubled"'* ]]
[[ "$(dbadmin dataset diff - <<<"$row_snapshot")" == '{"insert":0,"update":0,"delete":0,"archive":0,"restore":0}' ]]
database -c 'ALTER TABLE "DbAdmin fixture".items RENAME COLUMN name TO label' >/dev/null
renamed_ddl=$(dbadmin ddl export 'DbAdmin fixture')
database -c 'ALTER TABLE "DbAdmin fixture".items RENAME COLUMN label TO name' >/dev/null
rename="${renamed_ddl%\}}, \"renames\": [
    {\"kind\": \"column\", \"schema\": \"DbAdmin fixture\", \"table\": \"items\", \"from\": \"name\", \"to\": \"label\"}
]}"
watched_rename="${rename%\}}, \"listeners\": [
    {\"name\": \"observe-rename\", \"selector\": {\"sender\": \"column\", \"action\": \"rename\", \"parent\": \"items\"}, \"effect\": \"record\"}
]}"
[[ "$(dbadmin ddl diff - <<<"$watched_rename")" == *'observe-rename'* ]]
protected_rename="${watched_rename/\"effect\": \"record\"/\"effect\": \"no-exec\"}"
if dbadmin ddl apply - <<<"$protected_rename"; then
    echo 'DbAdmin unexpectedly executed a rename vetoed by a listener.' >&2
    exit 1
fi
test "$(dbadmin ddl export 'DbAdmin fixture')" = "$schema_ddl"
[[ "$(dbadmin ddl diff - <<<"$rename")" == *'RENAME COLUMN'* ]]
test "$(dbadmin ddl export 'DbAdmin fixture')" = "$schema_ddl"
dbadmin ddl apply - <<<"$rename" >/dev/null
test "$(dbadmin ddl export 'DbAdmin fixture')" = "$renamed_ddl"
[[ "$(dbadmin ddl apply - <<<"$rename")" == *'"steps": []'* ]]
database <<'SQL' >/dev/null
ALTER TABLE "DbAdmin fixture".items ADD COLUMN status text NOT NULL DEFAULT 'ready';
ALTER TABLE "DbAdmin fixture".items ALTER COLUMN status DROP DEFAULT;
SQL
final_ddl=$(dbadmin ddl export 'DbAdmin fixture')
comparison="{\"source\": $renamed_ddl, \"target\": $final_ddl}"
offline_plan=$("${compose[@]}" exec -T -e POSTGRES_HOST=offline.invalid backend galaris-backend dbadmin ddl compare - <<<"$comparison")
[[ "$offline_plan" == *'ADD COLUMN'* && "$offline_plan" == *'SET NOT NULL'* ]]
database -c 'ALTER TABLE "DbAdmin fixture".items DROP COLUMN status' >/dev/null
migration="${final_ddl%\}}, \"migrations\": [{
  \"name\": \"backfill-status\", \"schema\": \"DbAdmin fixture\",
  \"when\": {\"change\": \"add-column\", \"table\": \"items\", \"column\": \"status\"},
  \"after\": [\"UPDATE items SET status = upper(code) WHERE status IS NULL\"]
}]}"
[[ "$(dbadmin ddl diff - <<<"$migration")" == *'backfill-status'* ]]
test "$(dbadmin ddl export 'DbAdmin fixture')" = "$renamed_ddl"
bad_migration="${migration/upper(code)/unknown_function(code)}"
if dbadmin ddl apply - <<<"$bad_migration"; then
    echo 'DbAdmin unexpectedly accepted a failed conditional migration.' >&2
    exit 1
fi
test "$(dbadmin ddl export 'DbAdmin fixture')" = "$renamed_ddl"
watched_migration="${migration%\}}, \"listeners\": [
  {\"name\": \"observe-columns\", \"selector\": {\"sender\": \"column\"}, \"effect\": \"record\"},
  {\"name\": \"protect-status\", \"selector\": {\"sender\": \"column\", \"action\": \"create\", \"object\": \"status\", \"parent\": \"items\"}, \"effect\": \"no-exec\"}
]}"
if blocked=$(dbadmin ddl diff - <<<"$watched_migration"); then
    echo 'DbAdmin unexpectedly accepted a column veto in preview.' >&2
    exit 1
fi
[[ "$blocked" == *'observe-columns'*'protect-status'* ]]
if dbadmin ddl apply - <<<"$watched_migration"; then
    echo 'DbAdmin unexpectedly executed a column vetoed by a listener.' >&2
    exit 1
fi
test "$(dbadmin ddl export 'DbAdmin fixture')" = "$renamed_ddl"
dbadmin ddl apply - <<<"$migration" >/dev/null
test "$(database -c 'SELECT status FROM "DbAdmin fixture".items')" = ORIGINAL
[[ "$(dbadmin ddl apply - <<<"$migration")" == *'"steps": []'* ]]
database -c 'CREATE SEQUENCE "DbAdmin fixture".excluded_sequence' >/dev/null
filtered="${final_ddl%\}}, \"filters\": {\"objects\": {\"sequence\": {\"excludes\": [\"excluded%\"]}}}}"
[[ "$(dbadmin ddl apply - --prune <<<"$filtered")" == *'"steps": []'* ]]
test "$(database -c "SELECT to_regclass('\"DbAdmin fixture\".excluded_sequence') IS NOT NULL")" = t
filtered_export=$(dbadmin ddl export 'DbAdmin fixture' --filters - <<'JSON'
{"explicit":true,"table":{"includes":["items"]},"table_dependencies":true}
JSON
)
[[ "$filtered_export" == *'"kind": "index"'* && "$filtered_export" == *'"kind": "trigger"'* ]]
[[ "$filtered_export" != *'"sensor": {'* && "$filtered_export" != *'excluded_sequence'* ]]
[[ "$(dbadmin ddl apply - --prune <<<"$filtered_export")" == *'"steps": []'* ]]
test "$(database -c "SELECT to_regclass('\"DbAdmin fixture\".sensor') IS NOT NULL")" = t
reference_filters=$(dbadmin ddl filters - <<<"$filtered_export")
filtered_again=$(dbadmin ddl export 'DbAdmin fixture' --filters - <<<"$reference_filters")
[[ "$filtered_again" == *'"kind": "index"'* && "$filtered_again" != *'"sensor": {'* ]]
[[ "$(dbadmin ddl apply - --prune <<<"$filtered_again")" == *'"steps": []'* ]]
basename_filters='{"explicit":true,"table":"DbAdmin fixture.it_ms","index":{"includes":"DbAdmin fixture.weight%","excludes":"%_missing"}}'
short_filters=$(dbadmin ddl export 'DbAdmin fixture' --filters - <<<"$basename_filters")
[[ "$short_filters" == *'"items": {'* && "$short_filters" == *'"name": "weight_high"'* && "$short_filters" != *'"kind": "trigger"'* ]]
flat_empty_filter=$(dbadmin ddl export 'DbAdmin fixture' --filters - \
    <<<'{"explicit":true,"table":"items","index":null}')
nested_empty_filter=$(dbadmin ddl export 'DbAdmin fixture' --filters - \
    <<<'{"explicit":true,"table":"items","objects":{"index":null}}')
test "$flat_empty_filter" = "$nested_empty_filter"
[[ "$flat_empty_filter" == *'"items": {'* && "$flat_empty_filter" != *'"kind": "index"'* ]]
non_explicit_empty_filter=$(dbadmin ddl export 'DbAdmin fixture' --filters - <<<'{"index":null}')
[[ "$non_explicit_empty_filter" == *'"kind": "index"'* ]]
echo 'PostgreSQL JSON DDL export, preview, restore, idempotency, and guarded removal passed.'

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_named_migration;
CREATE TABLE protocol_named_migration.jobs(id integer PRIMARY KEY, label text NOT NULL);
CREATE TABLE protocol_named_migration.audit(marker text);
INSERT INTO protocol_named_migration.jobs VALUES (1, 'ready');
ALTER TABLE protocol_named_migration.jobs ADD COLUMN status text;
UPDATE protocol_named_migration.jobs SET status = 'old';
ALTER TABLE protocol_named_migration.jobs ALTER COLUMN status SET NOT NULL;
SQL
named=$(dbadmin ddl export protocol_named_migration)
database -c 'ALTER TABLE protocol_named_migration.jobs DROP COLUMN status' >/dev/null
named_hooks=$(cat <<'JSON'
[
  {"name":"copy-status","schema":"protocol_named_migration",
   "when":{"change":"all","conditions":[
      {"change":"exists","snapshot":"before","subject":{"kind":"column","table":"jobs","name":"label"}},
      {"change":"not","condition":{"change":"exists","snapshot":"before","subject":{"kind":"column","table":"jobs","name":"status"}}},
      {"change":"exists","snapshot":"after","subject":{"kind":"column","table":"jobs","name":"status"}}
   ]},
   "snapshots":[{"table":"jobs","name":"jobs"}],
   "before":["DELETE FROM jobs"],
   "after":["INSERT INTO jobs(id,label,status) SELECT id,label,upper(label) FROM pg_temp.jobs",
            "INSERT INTO audit VALUES ('selected')"],
   "after_dataset":["INSERT INTO audit SELECT live.status || ' after ' || old.label FROM jobs live CROSS JOIN pg_temp.jobs old WHERE live.id = 2 AND old.id = 1"]},
  {"name":"also-mark","schema":"protocol_named_migration",
   "when":{"change":"add-column","table":"jobs","column":"status"},
   "after":["INSERT INTO audit VALUES ('unselected')"]}
]
JSON
)
named="${named%\}}, \"migrations\": $named_hooks, \"datasets\": [
  {\"schema\":\"protocol_named_migration\",\"table\":\"jobs\",\"key\":[\"id\"],
   \"rows\":[{\"id\":2,\"label\":\"dataset row\",\"status\":\"LOADED\"}]}]}"
named_preview=$(dbadmin migration inspect copy-status - <<<"$named")
[[ "$named_preview" == *'"applicable": true'* && "$named_preview" == *'"rehearsed": false'* &&
   "$named_preview" == *'"after_dataset_statements": 1'* &&
   "$named_preview" == *'CREATE TEMP TABLE'* && "$named_preview" == *'DROP TABLE IF EXISTS'* &&
   "$named_preview" != *'also-mark'* ]]
named_rehearsal=$(dbadmin migration rehearse copy-status - <<<"$named")
[[ "$named_rehearsal" == *'"rehearsed": true'* ]]
test "$(database -c 'SELECT label FROM protocol_named_migration.jobs')" = ready
test "$(database -c "SELECT count(*) FROM information_schema.columns WHERE table_schema='protocol_named_migration' AND column_name='status'")" = 0
test "$(database -c 'SELECT count(*) FROM protocol_named_migration.audit')" = 0
if named_error=$(dbadmin migration rehearse copy-status - <<<"${named/upper(label)/(1 \/ 0)::text}" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a failing named migration rehearsal.' >&2
    exit 1
fi
[[ "$named_error" == *'SQLSTATE 22012'* ]]
bad_after_dataset="${named/SELECT live.status/SELECT (1 \/ 0)::text || live.status}"
if named_error=$(dbadmin ddl apply - <<<"$bad_after_dataset" 2>&1); then
    echo 'DbAdmin unexpectedly committed a DDL whose post-dataset migration failed.' >&2
    exit 1
fi
[[ "$named_error" == *'SQLSTATE 22012'* ]]
test "$(database -c 'SELECT label FROM protocol_named_migration.jobs')" = ready
test "$(database -c 'SELECT count(*) FROM protocol_named_migration.audit')" = 0
dbadmin ddl apply - <<<"$named" >/dev/null
test "$(database -c 'SELECT status FROM protocol_named_migration.jobs ORDER BY id')" = $'READY\nLOADED'
test "$(database -c 'SELECT marker FROM protocol_named_migration.audit ORDER BY marker')" = $'LOADED after ready\nselected\nunselected'
[[ "$(dbadmin ddl apply - <<<"$named")" == *'"steps": []'* ]]
test "$(database -c 'SELECT count(*) FROM protocol_named_migration.audit')" = 3
named_converged=$(dbadmin migration rehearse copy-status - <<<"$named")
[[ "$named_converged" == *'"applicable": false'* && "$named_converged" == *'"rehearsed": false'* ]]
if dbadmin migration inspect unknown - <<<"$named" >/dev/null 2>&1; then
    echo 'DbAdmin unexpectedly found an unknown migration.' >&2
    exit 1
fi
echo 'PostgreSQL named migration inspection, table snapshots, rehearsal and rollback passed.'
source back/tests/dbadmin/migration-before-ddl.sh
source back/tests/dbadmin/ddl-data-sources.sh
source back/tests/dbadmin/ddl-sequence-repair.sh

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_column_order;
CREATE TABLE protocol_column_order.samples (label text, id integer PRIMARY KEY, category integer, extra text);
INSERT INTO protocol_column_order.samples VALUES ('first catalog column', 1, 2, 'last catalog column');
SQL
original_order=$(dbadmin ddl export protocol_column_order)
ordered_ddl=$(dbadmin ddl export protocol_column_order --column-positions - <<'JSON'
{"protocol_column_order":{"samples":["obsolete","id","category","id"]},"other":{"table":["legacy"]}}
JSON
)
ordered_offline=$("${compose[@]}" exec -T backend sh -ec '
    galaris-backend dbadmin ddl reorder - /dev/fd/3 3<<\JSON
{"protocol_column_order":{"samples":["obsolete","id","category","id"]}}
JSON
' <<<"$original_order")
test "$ordered_offline" = "$ordered_ddl"
expected_order='id,category,label,extra'
[[ "$(dbadmin ddl positions - <<<"$ordered_ddl")" == *'"id"'*'"category"'*'"label"'*'"extra"'* ]]
[[ "$(dbadmin ddl apply - <<<"$ordered_ddl")" == *'"steps": []'* ]]
test "$(database -c 'SELECT * FROM protocol_column_order.samples')" = 'first catalog column|1|2|last catalog column'
database -c 'DROP SCHEMA protocol_column_order CASCADE' >/dev/null 2>&1
dbadmin ddl apply - <<<"$ordered_ddl" >/dev/null
test "$(database -c "
    SELECT string_agg(attname::text, ',' ORDER BY attnum)
    FROM pg_attribute WHERE attrelid = 'protocol_column_order.samples'::regclass
      AND attnum > 0 AND NOT attisdropped")" = "$expected_order"
test "$(dbadmin ddl export protocol_column_order)" = "$ordered_ddl"
echo 'PostgreSQL column order files, offline reordering, and ordered table creation passed.'

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_persistence;
CREATE TABLE protocol_persistence.a_parent (id serial PRIMARY KEY, label text);
CREATE TABLE protocol_persistence.z_referencing (id integer PRIMARY KEY, parent_id integer REFERENCES protocol_persistence.a_parent);
CREATE TABLE protocol_persistence.observed (phase text PRIMARY KEY, mode text);
INSERT INTO protocol_persistence.a_parent (label) VALUES ('preserved');
INSERT INTO protocol_persistence.z_referencing VALUES (7, 1);
SQL
logged_ddl=$(dbadmin ddl export protocol_persistence)
parent_oid=$(database -c "SELECT 'protocol_persistence.a_parent'::regclass::oid")
database <<'SQL' >/dev/null
ALTER TABLE ONLY protocol_persistence.z_referencing SET UNLOGGED;
ALTER TABLE ONLY protocol_persistence.a_parent SET UNLOGGED;
SQL
unlogged_ddl=$(dbadmin ddl export protocol_persistence)
unlogged_with_hooks="${unlogged_ddl%\}}, \"migrations\":[{
  \"name\":\"observe-wal-transition\",\"schema\":\"protocol_persistence\",
  \"when\":{\"change\":\"change-persistence\",\"table\":\"a_parent\"},
  \"before\":[\"INSERT INTO observed SELECT 'before', relpersistence::text FROM pg_class WHERE oid = 'protocol_persistence.a_parent'::regclass\"],
  \"after\":[\"INSERT INTO observed SELECT 'after', relpersistence::text FROM pg_class WHERE oid = 'protocol_persistence.a_parent'::regclass\"]
}]}"
database <<'SQL' >/dev/null
ALTER TABLE ONLY protocol_persistence.a_parent SET LOGGED;
ALTER TABLE ONLY protocol_persistence.z_referencing SET LOGGED;
SQL
dbadmin ddl apply - <<<"$unlogged_with_hooks" >/dev/null
[[ "$(dbadmin ddl apply - <<<"$unlogged_with_hooks")" == *'"steps": []'* ]]
test "$(dbadmin ddl export protocol_persistence)" = "$unlogged_ddl"
test "$(database -c 'SELECT phase, mode FROM protocol_persistence.observed ORDER BY phase DESC')" = $'before|p\nafter|u'
test "$(database -c "SELECT relpersistence FROM pg_class WHERE oid = 'protocol_persistence.a_parent_id_seq'::regclass")" = u
dbadmin ddl apply - <<<"$logged_ddl" >/dev/null
test "$(dbadmin ddl export protocol_persistence)" = "$logged_ddl"
test "$(database -c "SELECT 'protocol_persistence.a_parent'::regclass::oid")" = "$parent_oid"
test "$(database -c 'SELECT r.id, p.label FROM protocol_persistence.z_referencing r JOIN protocol_persistence.a_parent p ON p.id = r.parent_id')" = '7|preserved'
test "$(database -c "SELECT nextval('protocol_persistence.a_parent_id_seq')")" = 2
logged_parent=$(dbadmin ddl export protocol_persistence --filters - <<'JSON'
{"explicit":true,"table":"a_parent","table_dependencies":true}
JSON
)
unsafe_persistence="${logged_parent/\"persistence\": \"p\"/\"persistence\": \"u\"}"
if observed=$(dbadmin ddl apply - <<<"$unsafe_persistence" 2>&1); then
    echo 'DbAdmin unexpectedly made a table unlogged while a logged table still referenced it.' >&2
    exit 1
fi
[[ "$observed" == *'SQLSTATE 42P16'* ]]
test "$(dbadmin ddl export protocol_persistence)" = "$logged_ddl"
echo 'PostgreSQL LOGGED and UNLOGGED transitions, dependency retries, migration hooks, and rollback passed.'

database <<'SQL' >/dev/null
CREATE SCHEMA "scope.part";
CREATE SCHEMA scope;
CREATE SCHEMA protocol_filter_empty;
CREATE TABLE "scope.part".items (id integer PRIMARY KEY);
CREATE TABLE scope."part.items" (id integer PRIMARY KEY);
CREATE TYPE "scope.part".state AS ENUM ('ready');
CREATE TYPE scope."part.state" AS ENUM ('untouched');
INSERT INTO "scope.part".items VALUES (1);
INSERT INTO scope."part.items" VALUES (2);
SQL
dotted_reference=$(dbadmin ddl export scope 'scope.part' --filters - <<'JSON'
{"explicit":true,"table":"items","enum":"state","table_dependencies":true}
JSON
)
dotted_filters=$(dbadmin ddl filters - <<<"$dotted_reference")
dotted_export=$(dbadmin ddl export scope 'scope.part' --filters - <<<"$dotted_filters")
[[ "$dotted_export" == *'"items": {'* && "$dotted_export" == *'"state": {'* ]]
[[ "$dotted_export" != *'"part.items": {'* && "$dotted_export" != *'"part.state": {'* ]]
[[ "$(dbadmin ddl apply - --prune <<<"$dotted_export")" == *'"steps": []'* ]]
test "$(database -c 'SELECT id FROM scope."part.items"')" = 2

table_projection=$(dbadmin ddl export scope 'scope.part' protocol_filter_empty --filters - <<'JSON'
{"explicit":true,"table":"items"}
JSON
)
[[ "$table_projection" == *'"scope.part": {'* && "$table_projection" != *'"scope": {'* ]]
[[ "$table_projection" != *'"protocol_filter_empty": {'* ]]
schema_projection=$(dbadmin ddl export protocol_filter_empty --filters - <<'JSON'
{"explicit":true,"schema":"protocol_filter_empty"}
JSON
)
database -c 'DROP SCHEMA protocol_filter_empty' >/dev/null
dbadmin ddl apply - <<<"$table_projection" >/dev/null
test "$(database -c "SELECT to_regnamespace('protocol_filter_empty') IS NULL")" = t
dbadmin ddl apply - <<<"$schema_projection" >/dev/null
test "$(database -c "SELECT to_regnamespace('protocol_filter_empty') IS NOT NULL")" = t
[[ "$(dbadmin ddl apply - <<<"$schema_projection")" == *'"steps": []'* ]]

scope_reference=$(dbadmin ddl export 'scope.part')
scope_reference="${scope_reference%\}}, \"scope_from_target\":true,
  \"filters\":{\"index\":{\"includes\":\"missing_index\",\"excludes\":\"keep_%\"}},
  \"database_filters\":{\"sequence\":{\"includes\":[\"obsolete_sequence\"]}}}"
database <<'SQL' >/dev/null
CREATE TABLE "scope.part".unmanaged (id integer);
CREATE INDEX unmanaged_index ON "scope.part".unmanaged(id);
CREATE INDEX keep_index ON "scope.part".items(id);
CREATE INDEX replaced_index ON "scope.part".items(id);
CREATE SEQUENCE "scope.part".obsolete_sequence;
CREATE SEQUENCE "scope.part".unmanaged_sequence;
CREATE TYPE "scope.part".unmanaged_state AS ENUM ('untouched');
SQL
if scoped_preview=$(dbadmin ddl diff - <<<"$scope_reference"); then
    echo 'DbAdmin unexpectedly allowed filtered pruning without authorization.' >&2
    exit 1
fi
[[ "$scoped_preview" == *replaced_index* && "$scoped_preview" == *obsolete_sequence* ]]
scoped_plan=$(dbadmin ddl diff - --prune <<<"$scope_reference")
[[ "$scoped_plan" == *replaced_index* && "$scoped_plan" == *obsolete_sequence* ]]
[[ "$scoped_plan" != *unmanaged* && "$scoped_plan" != *keep_index* ]]
scope_current=$(dbadmin ddl export 'scope.part')
[[ "$(dbadmin ddl compare - --prune <<<"{\"source\":$scope_current,\"target\":$scope_reference}")" == "$scoped_plan" ]]
dbadmin ddl apply - --prune <<<"$scope_reference" >/dev/null
[[ "$(dbadmin ddl apply - --prune <<<"$scope_reference")" == *'"steps": []'* ]]
test "$(database -c 'SELECT id FROM "scope.part".items')" = 1
test "$(database -c "SELECT to_regclass('\"scope.part\".keep_index') IS NOT NULL AND to_regclass('\"scope.part\".unmanaged_index') IS NOT NULL AND to_regclass('\"scope.part\".replaced_index') IS NULL AND to_regclass('\"scope.part\".obsolete_sequence') IS NULL AND to_regclass('\"scope.part\".unmanaged_sequence') IS NOT NULL")" = t

enum_scope=$(dbadmin ddl export 'scope.part' --filters - <<'JSON'
{"explicit":true,"enum":{"includes":"%state","excludes":"unmanaged%"}}
JSON
)
enum_scope="${enum_scope/\"ready\"/\"ready\", \"working\"}"
dbadmin ddl apply - --prune <<<"$enum_scope" >/dev/null
[[ "$(dbadmin ddl apply - --prune <<<"$enum_scope")" == *'"steps": []'* ]]
test "$(database -c "SELECT enum_range(NULL::\"scope.part\".state), enum_range(NULL::\"scope.part\".unmanaged_state)")" = '{ready,working}|{untouched}'
echo 'PostgreSQL snapshot filter identities, additive dependency scope, and filtered ENUM changes passed.'

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_initial;
SET search_path TO protocol_initial;
CREATE TABLE source_table (
    id integer PRIMARY KEY, label text NOT NULL UNIQUE,
    parent_id integer REFERENCES source_table(id)
);
ALTER TABLE source_table ADD CONSTRAINT positive_id CHECK (id >= 0);
INSERT INTO source_table (id, label) VALUES (1, 'kept');
CREATE INDEX source_index ON source_table(label);
CREATE SEQUENCE source_sequence;
CREATE FUNCTION source_function(integer) RETURNS integer LANGUAGE sql IMMUTABLE AS 'SELECT $1 + 1';
CREATE FUNCTION source_function(text) RETURNS text LANGUAGE sql IMMUTABLE AS 'SELECT $1';
CREATE PROCEDURE source_procedure(integer) LANGUAGE sql AS 'SELECT $1 + 1';
CREATE FUNCTION preserve_trigger() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NEW; END';
CREATE TRIGGER source_trigger BEFORE INSERT ON source_table FOR EACH ROW EXECUTE FUNCTION preserve_trigger();
CREATE VIEW source_view AS SELECT id FROM source_table;
CREATE MATERIALIZED VIEW source_materialized AS SELECT count(*) AS total FROM source_view;
SQL
protocol_original=$(dbadmin ddl export protocol_initial)
protocol_filtered=$(dbadmin ddl export protocol_initial scope --filters - <<'JSON'
{
  "explicit": true,
  "schema": {"includes": ["protocol%", "scope"], "excludes": "scope"},
  "table": "protocol_initial.source_table",
  "sequence": "source_sequence",
  "function": "protocol_initial.source_function(integer)",
  "procedure": "source_procedure",
  "view": "source_view",
  "materialized-view": "source_materialized",
  "primary-constraint": "source_table_pkey",
  "ref-constraint": "source_table_parent_id_fkey",
  "unique-constraint": "source_table_label_key",
  "index": "source_index",
  "trigger": "protocol_initial.source_table.source_trigger"
}
JSON
)
for kind in sequence function procedure view materialized-view primary-constraint ref-constraint unique-constraint index trigger; do
    [[ "$protocol_filtered" == *"\"kind\": \"$kind\""* ]]
done
[[ "$protocol_filtered" == *'"source_table": {'* && "$protocol_filtered" == *'"identity_arguments": "integer"'* ]]
[[ "$protocol_filtered" != *'"scope": {'* && "$protocol_filtered" != *'"identity_arguments": "text"'* ]]
[[ "$(dbadmin ddl apply - --prune <<<"$protocol_filtered")" == *'"steps": []'* ]]
test "$(database -c "SELECT protocol_initial.source_function('overload'::text)")" = overload
database <<'SQL' >/dev/null
ALTER SCHEMA protocol_initial RENAME TO protocol_target;
SET search_path TO protocol_target;
ALTER TABLE source_table RENAME TO target_table;
ALTER INDEX source_index RENAME TO target_index;
ALTER SEQUENCE source_sequence RENAME TO target_sequence;
ALTER FUNCTION source_function(integer) RENAME TO target_function;
ALTER PROCEDURE source_procedure(integer) RENAME TO target_procedure;
ALTER TRIGGER source_trigger ON target_table RENAME TO target_trigger;
ALTER TABLE target_table DISABLE TRIGGER target_trigger;
ALTER VIEW source_view RENAME TO target_view;
ALTER MATERIALIZED VIEW source_materialized RENAME TO target_materialized;
SQL
protocol_target=$(dbadmin ddl export protocol_target)
database <<'SQL' >/dev/null
SET search_path TO protocol_target;
ALTER MATERIALIZED VIEW target_materialized RENAME TO source_materialized;
ALTER VIEW target_view RENAME TO source_view;
ALTER TABLE target_table ENABLE TRIGGER target_trigger;
ALTER TRIGGER target_trigger ON target_table RENAME TO source_trigger;
ALTER PROCEDURE target_procedure(integer) RENAME TO source_procedure;
ALTER FUNCTION target_function(integer) RENAME TO source_function;
ALTER SEQUENCE target_sequence RENAME TO source_sequence;
ALTER INDEX target_index RENAME TO source_index;
ALTER TABLE target_table RENAME TO source_table;
ALTER SCHEMA protocol_target RENAME TO protocol_initial;
SQL
protocol="${protocol_target%\}}, \"renames\": [
    {\"kind\": \"schema\", \"from\": \"protocol_initial\", \"to\": \"protocol_target\"},
    {\"kind\": \"table\", \"schema\": \"protocol_target\", \"from\": \"source_table\", \"to\": \"target_table\"},
    {\"kind\": \"object\", \"schema\": \"protocol_target\", \"object_kind\": \"index\", \"parent\": \"target_table\", \"from\": \"source_index\", \"to\": \"target_index\"},
    {\"kind\": \"object\", \"schema\": \"protocol_target\", \"object_kind\": \"sequence\", \"from\": \"source_sequence\", \"to\": \"target_sequence\"},
    {\"kind\": \"object\", \"schema\": \"protocol_target\", \"object_kind\": \"function\", \"identity_arguments\": \"integer\", \"from\": \"source_function\", \"to\": \"target_function\"},
    {\"kind\": \"object\", \"schema\": \"protocol_target\", \"object_kind\": \"procedure\", \"identity_arguments\": \"integer\", \"from\": \"source_procedure\", \"to\": \"target_procedure\"},
    {\"kind\": \"object\", \"schema\": \"protocol_target\", \"object_kind\": \"trigger\", \"parent\": \"target_table\", \"from\": \"source_trigger\", \"to\": \"target_trigger\"},
    {\"kind\": \"object\", \"schema\": \"protocol_target\", \"object_kind\": \"view\", \"from\": \"source_view\", \"to\": \"target_view\"},
    {\"kind\": \"object\", \"schema\": \"protocol_target\", \"object_kind\": \"materialized-view\", \"from\": \"source_materialized\", \"to\": \"target_materialized\"}
]}"
protocol="${protocol%\}}, \"migrations\": [{
  \"name\": \"before-and-after-table-rename\", \"schema\": \"protocol_target\",
  \"when\": {\"change\": \"add-object\", \"object\": {\"kind\": \"view\", \"name\": \"target_view\"}},
  \"before\": [\"UPDATE protocol_initial.source_table SET label = label || '-before'\"],
  \"after\": [\"UPDATE target_table SET label = label || '-after'\"]
}]}"
protocol_preview=$(dbadmin ddl diff - <<<"$protocol")
[[ "$protocol_preview" == *'RENAME TO'*'DISABLE TRIGGER'* ]]
test "$(dbadmin ddl export protocol_initial)" = "$protocol_original"
test "$(database -c 'SELECT label FROM protocol_initial.source_table')" = kept
dbadmin ddl apply - <<<"$protocol" >/dev/null
test "$(dbadmin ddl export protocol_target)" = "$protocol_target"
test "$(database -c 'SELECT label FROM protocol_target.target_table')" = kept-before-after
test "$(database -c 'SELECT protocol_target.target_function(9)')" = 10
[[ "$(dbadmin ddl apply - <<<"$protocol")" == *'"steps": []'* ]]
bad_check="${protocol_target/id >= 0/id >= 10}"
[[ "$bad_check" != "$protocol_target" ]]
if blocked_check=$(dbadmin ddl apply - <<<"$bad_check" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a CHECK violated by a retained row.' >&2
    exit 1
fi
[[ "$blocked_check" == *'SQLSTATE 23514'* ]]
test "$(dbadmin ddl export protocol_target)" = "$protocol_target"
good_check="${protocol_target/id >= 0/id >= 1}"
dbadmin ddl apply - <<<"$good_check" >/dev/null
test "$(database -c "SELECT pg_get_constraintdef(oid) LIKE '%id >= 1%' FROM pg_constraint WHERE conrelid = 'protocol_target.target_table'::regclass AND conname = 'positive_id'")" = t
dbadmin ddl apply - <<<"$protocol_target" >/dev/null
database -c 'ALTER TABLE protocol_target.target_table ENABLE TRIGGER target_trigger' >/dev/null
[[ "$(dbadmin ddl apply - <<<"$protocol")" == *'DISABLE TRIGGER'* ]]
remove_protocol='{"schemas":{},"remove_schemas":["protocol_target"]}'
if dbadmin ddl apply - <<<"$remove_protocol"; then
    echo 'DbAdmin unexpectedly removed a schema without explicit prune.' >&2
    exit 1
fi
dbadmin ddl apply - --prune <<<"$remove_protocol" >/dev/null
test "$(database -c "SELECT to_regnamespace('protocol_target') IS NULL")" = t
echo 'PostgreSQL manager protocol passed for schema and object renames, trigger state, and guarded clearing.'
source back/tests/dbadmin/rename-suggestions.sh

database <<'SQL' >/dev/null
CREATE SCHEMA "Enum fixture";
CREATE TYPE "Enum fixture".state AS ENUM ('ready', 'retired');
COMMENT ON TYPE "Enum fixture".state IS 'Synthetic states';
CREATE TABLE "Enum fixture".jobs (
    id integer PRIMARY KEY,
    status "Enum fixture".state DEFAULT 'ready'
);
CREATE INDEX job_state ON "Enum fixture".jobs(status);
CREATE TABLE "Enum fixture".enum_audit (phase text PRIMARY KEY, label text);
INSERT INTO "Enum fixture".jobs VALUES (1, 'ready'), (2, 'retired'), (3, NULL);
CREATE TABLE "Enum fixture".arrays (
    id integer PRIMARY KEY,
    statuses "Enum fixture".state[],
    initial "Enum fixture".state[] DEFAULT '[-2:0]={ready,NULL,retired}'
);
CREATE INDEX array_states ON "Enum fixture".arrays(statuses);
INSERT INTO "Enum fixture".arrays (id, statuses) VALUES
    (1, '[0:1][4:5]={{retired,NULL},{ready,retired}}'), (2, '{}'), (3, NULL);
SQL
database <<'SQL' >/dev/null
CREATE ROLE enum_observer LOGIN PASSWORD 'synthetic rust enum observer';
CREATE ROLE enum_reader NOLOGIN;
CREATE ROLE enum_owner NOLOGIN;
GRANT USAGE, CREATE ON SCHEMA "Enum fixture" TO enum_owner;
GRANT USAGE ON SCHEMA "Enum fixture" TO enum_observer;
ALTER TYPE "Enum fixture".state OWNER TO enum_owner;
REVOKE USAGE ON TYPE "Enum fixture".state FROM PUBLIC;
GRANT USAGE ON TYPE "Enum fixture".state TO enum_observer WITH GRANT OPTION;
SET ROLE enum_observer;
GRANT USAGE ON TYPE "Enum fixture".state TO enum_reader;
RESET ROLE;
SQL
enum_ref=$(dbadmin ddl export 'Enum fixture')
enum_added="${enum_ref/\"ready\",/\"queued\", \"ready\",}"
enum_observer_env=(-e POSTGRES_USER=enum_observer -e 'POSTGRES_PASSWORD=synthetic rust enum observer')
if enum_refusal=$("${compose[@]}" exec -T "${enum_observer_env[@]}" backend galaris-backend dbadmin ddl diff - <<<"$enum_added" 2>&1); then
    echo 'DbAdmin unexpectedly allowed an ENUM update with only USAGE privilege.' >&2
    exit 1
fi
[[ "$enum_refusal" == *'enum_observer cannot alter ENUM'* ]]
[[ "$(dbadmin ddl diff - <<<"$enum_added")" == *'ADD VALUE'* ]]
dbadmin ddl apply - <<<"$enum_added" >/dev/null
[[ "$(dbadmin ddl apply - <<<"$enum_added")" == *'"steps": []'* ]]
database -c 'INSERT INTO "Enum fixture".jobs VALUES (4, $q$queued$q$)' >/dev/null
database -c 'INSERT INTO "Enum fixture".arrays (id, statuses) VALUES (4, $q${queued,retired,NULL}$q$)' >/dev/null
enum_rename="${enum_added//retired/closed}"
enum_rename="${enum_rename%\}}, \"enum_mappings\": {\"Enum fixture\": {\"state\": {\"retired\": \"closed\"}}}}"
[[ "$(dbadmin ddl apply - <<<"$enum_rename")" == *'RENAME VALUE'* ]]
test "$(database -c 'SELECT status FROM "Enum fixture".jobs WHERE id = 2')" = closed
test "$(database -c 'SELECT statuses FROM "Enum fixture".arrays WHERE id = 1')" = '[0:1][4:5]={{closed,NULL},{ready,closed}}'
enum_changed=$(dbadmin ddl export 'Enum fixture')
enum_pruned=$(sed '/"queued",/d' <<<"$enum_changed")
if dbadmin ddl apply - <<<"$enum_pruned"; then
    echo 'DbAdmin unexpectedly removed an ENUM label without an explicit mapping.' >&2
    exit 1
fi
enum_pruned="${enum_pruned%\}}, \"enum_mappings\": {\"Enum fixture\": {\"state\": {\"queued\": \"closed\"}}},
  \"migrations\":[{
    \"name\":\"observe-enum-replacement\",\"schema\":\"Enum fixture\",\"when\":{\"change\":\"change-enum\",\"name\":\"state\"},
    \"before\":[\"INSERT INTO enum_audit SELECT \$v\$before\$v\$, status::text FROM jobs WHERE id = 4\"],
    \"after\":[\"INSERT INTO enum_audit SELECT \$v\$after\$v\$, status::text FROM jobs WHERE id = 4\"]
  }]}"
after_phase='$v$after$v$'
before_phase='$v$before$v$'
enum_failed_hook="${enum_pruned/"$after_phase"/"$before_phase"}"
if enum_failure=$(dbadmin ddl apply - <<<"$enum_failed_hook" 2>&1); then
    echo 'DbAdmin unexpectedly committed after an ENUM migration hook failed.' >&2
    exit 1
fi
[[ "$enum_failure" == *'SQLSTATE 23505'* ]]
test "$(database -c 'SELECT count(*) FROM "Enum fixture".enum_audit')" = 0
test "$(database -c 'SELECT status FROM "Enum fixture".jobs WHERE id = 4')" = queued
dbadmin ddl apply - <<<"$enum_pruned" >/dev/null
test "$(database -c 'SELECT phase, label FROM "Enum fixture".enum_audit ORDER BY phase DESC')" = $'before|queued\nafter|closed'
test "$(database -c 'SELECT status FROM "Enum fixture".jobs WHERE id = 4')" = closed
test "$(database -c 'SELECT status IS NULL FROM "Enum fixture".jobs WHERE id = 3')" = t
test "$(database -q -c 'INSERT INTO "Enum fixture".jobs (id) VALUES (5) RETURNING status')" = ready
test "$(database -c "SELECT obj_description('\"Enum fixture\".state'::regtype, 'pg_type')")" = 'Synthetic states'
test "$(database -c "SELECT count(*) FROM pg_type t, LATERAL aclexplode(t.typacl) a WHERE t.oid = '\"Enum fixture\".state'::regtype AND (a.grantee = 0 OR pg_get_userbyid(a.grantee) = 'enum_observer' AND NOT a.is_grantable)")" = 0
test "$(database -c "SELECT has_type_privilege('enum_observer', '\"Enum fixture\".state', 'USAGE WITH GRANT OPTION')")" = t
test "$(database -c "
    SELECT count(*) FROM pg_type t CROSS JOIN LATERAL aclexplode(t.typacl) a
    WHERE t.oid = '\"Enum fixture\".state'::regtype
    AND a.grantor = 'enum_observer'::regrole AND a.grantee = 'enum_reader'::regrole
    AND a.privilege_type = 'USAGE' AND NOT a.is_grantable")" = 1
test "$(database -c "SELECT to_regclass('\"Enum fixture\".job_state') IS NOT NULL")" = t
test "$(database -c 'SELECT statuses FROM "Enum fixture".arrays WHERE id = 1')" = '[0:1][4:5]={{closed,NULL},{ready,closed}}'
test "$(database -c 'SELECT statuses FROM "Enum fixture".arrays WHERE id = 4')" = '{closed,closed,NULL}'
test "$(database -c 'SELECT cardinality(statuses) = 0 FROM "Enum fixture".arrays WHERE id = 2')" = t
test "$(database -c 'SELECT statuses IS NULL FROM "Enum fixture".arrays WHERE id = 3')" = t
test "$(database -q -c 'INSERT INTO "Enum fixture".arrays (id) VALUES (5) RETURNING initial')" = '[-2:0]={ready,NULL,closed}'
test "$(database -c "SELECT indisvalid FROM pg_index WHERE indexrelid = '\"Enum fixture\".array_states'::regclass")" = t
[[ "$(dbadmin ddl apply - <<<"$enum_pruned")" == *'"steps": []'* ]]
enum_compacted=$(dbadmin ddl export 'Enum fixture')
enum_reordered=$(sed '/"values": \[/,/]/ { s/"ready",/"closed",/; s/"closed"$/"ready"/; }' <<<"$enum_compacted")
enum_reordered="${enum_reordered%\}}, \"enum_mappings\": {\"Enum fixture\": {\"state\": {}}}}"
database -c 'CREATE VIEW "Enum fixture".guard AS SELECT status FROM "Enum fixture".jobs' >/dev/null
guard_oid=$(database -c "SELECT '\"Enum fixture\".guard'::regclass::oid")
existing_view=$(dbadmin ddl export 'Enum fixture')
enum_with_view=$(sed '/"values": \[/,/]/ { s/"ready",/"closed",/; s/"closed"$/"ready"/; }' <<<"$existing_view")
enum_with_view="${enum_with_view%\}}, \"enum_mappings\": {\"Enum fixture\": {\"state\": {}}}}"
dbadmin ddl apply - <<<"$enum_with_view" >/dev/null
test "$(database -c "SELECT '\"Enum fixture\".guard'::regclass::oid")" != "$guard_oid"
test "$(database -c "SELECT count(*) FROM \"Enum fixture\".guard WHERE status = 'closed'")" = 2
database -c 'DROP VIEW "Enum fixture".guard' >/dev/null
dbadmin ddl apply - <<<"$enum_reordered" >/dev/null
test "$(database -c "SELECT enum_range(NULL::\"Enum fixture\".state)::text")" = '{closed,ready}'
test "$(database -c 'SELECT id FROM "Enum fixture".jobs ORDER BY status NULLS LAST, id' | paste -sd,)" = '2,4,1,5,3'
[[ "$(dbadmin ddl apply - <<<"$enum_reordered")" == *'"steps": []'* ]]
enum_ordered=$(dbadmin ddl export 'Enum fixture')
enum_with_default="${enum_ordered/\"ready\"/\"ready\", \"waiting\"}"
old_enum_default="'ready'::"
new_enum_default="'waiting'::"
enum_with_default="${enum_with_default/"$old_enum_default"/"$new_enum_default"}"
[[ "$enum_with_default" == *"$new_enum_default"* ]]
if add_and_use=$(dbadmin ddl apply - <<<"$enum_with_default" 2>&1); then
    echo 'DbAdmin unexpectedly used an uncommitted ENUM value without replacement.' >&2
    exit 1
fi
[[ "$add_and_use" == *'SQLSTATE 55P04'* ]]
test "$(dbadmin ddl export 'Enum fixture')" = "$enum_ordered"
enum_with_default="${enum_with_default%\}}, \"enum_mappings\": {\"Enum fixture\": {\"state\": {}}}}"
dbadmin ddl apply - <<<"$enum_with_default" >/dev/null
test "$(database -q -c 'INSERT INTO "Enum fixture".jobs (id) VALUES (6) RETURNING status')" = waiting
echo 'PostgreSQL ENUM changes, default values, delegated grants, migration hooks, rollback and idempotency passed.'

database <<'SQL' >/dev/null
CREATE ROLE enum_successor NOLOGIN;
GRANT USAGE, CREATE ON SCHEMA "Enum fixture" TO enum_successor;
CREATE TABLE "Enum fixture".access_audit (phase text PRIMARY KEY, owner text);
CREATE DOMAIN "Enum fixture".state_array AS "Enum fixture".state[];
CREATE TABLE "Enum fixture".array_domains (id integer PRIMARY KEY, statuses "Enum fixture".state_array);
INSERT INTO "Enum fixture".array_domains VALUES (1, '[3:5]={closed,NULL,waiting}'), (2, '{}'), (3, NULL);
CREATE TABLE "Enum fixture".array_formats (dates date[], measurements double precision[]);
INSERT INTO "Enum fixture".array_formats VALUES ('[0:0]={2025-02-03}', '[0:0]={1.2345678901234567}');
SQL
enum_export=$(dbadmin ddl export 'Enum fixture')
database -c 'ALTER TYPE "Enum fixture".state OWNER TO enum_successor' >/dev/null
successor_export=$(dbadmin ddl export 'Enum fixture')
dbadmin ddl apply - <<<"$enum_export" >/dev/null
enum_access_target="${successor_export%\}}, \"migrations\":[{
  \"name\":\"observe-enum-owner\",\"schema\":\"Enum fixture\",\"when\":{\"change\":\"change-enum-access\",\"name\":\"state\"},
  \"before\":[\"INSERT INTO access_audit SELECT \$v\$before\$v\$, pg_get_userbyid(typowner) FROM pg_type WHERE oid = 'state'::regtype\"],
  \"after\":[\"INSERT INTO access_audit SELECT \$v\$after\$v\$, pg_get_userbyid(typowner) FROM pg_type WHERE oid = 'state'::regtype\"]
}]}"
dbadmin ddl apply - <<<"$enum_access_target" >/dev/null
test "$(database -c 'SELECT phase, owner FROM "Enum fixture".access_audit ORDER BY phase DESC')" = $'before|enum_owner\nafter|enum_successor'
[[ "$(dbadmin ddl apply - <<<"$enum_access_target")" == *'"steps": []'* ]]
test "$(dbadmin ddl export 'Enum fixture')" = "$successor_export"

database <<'SQL' >/dev/null
ALTER ROLE rust_test IN DATABASE rust_test SET DateStyle TO 'SQL, DMY';
ALTER ROLE rust_test IN DATABASE rust_test SET extra_float_digits TO '-3';
SQL
test "$(database -c 'SHOW DateStyle')" = 'SQL, DMY'
enum_backup=$(dbadmin backup save 'Enum fixture')
database <<'SQL' >/dev/null
ALTER ROLE rust_test IN DATABASE rust_test SET DateStyle TO 'ISO, MDY';
ALTER ROLE rust_test IN DATABASE rust_test RESET extra_float_digits;
ALTER ROLE rust_test IN DATABASE rust_test SET array_nulls TO off;
SQL
database -c 'DROP SCHEMA "Enum fixture" CASCADE' >/dev/null 2>&1
dbadmin ddl apply - <<<"$successor_export" >/dev/null
test "$(dbadmin ddl export 'Enum fixture')" = "$successor_export"
test "$(database -c "SELECT pg_get_userbyid(typowner) FROM pg_type WHERE oid = '\"Enum fixture\".state'::regtype")" = enum_successor
test "$(database -c "
    SELECT count(*) FROM pg_type t CROSS JOIN LATERAL aclexplode(t.typacl) a
    WHERE t.oid = '\"Enum fixture\".state'::regtype
    AND a.grantor = 'enum_observer'::regrole AND a.grantee = 'enum_reader'::regrole
    AND a.privilege_type = 'USAGE' AND NOT a.is_grantable")" = 1
database -c 'DROP SCHEMA "Enum fixture" CASCADE' >/dev/null 2>&1
invalid_enum_backup="${enum_backup//enum_reader/missing_enum_reader}"
if observed=$(dbadmin backup restore - <<<"$invalid_enum_backup" 2>&1); then
    echo 'DbAdmin unexpectedly restored an ENUM backup referencing a missing grant recipient.' >&2
    exit 1
fi
[[ "$observed" == *'SQLSTATE 42704'* ]]
test "$(database -c "SELECT to_regnamespace('\"Enum fixture\"') IS NULL")" = t
dbadmin backup restore - <<<"$enum_backup" >/dev/null
test "$(dbadmin ddl export 'Enum fixture')" = "$successor_export"
test "$(database -c 'SELECT statuses FROM "Enum fixture".arrays WHERE id = 1')" = '[0:1][4:5]={{closed,NULL},{ready,closed}}'
test "$(database -c 'SELECT id, coalesce(statuses::text, '"'"'NULL'"'"') FROM "Enum fixture".array_domains ORDER BY id')" = $'1|[3:5]={closed,NULL,waiting}\n2|{}\n3|NULL'
test "$(database -c "
    SELECT dates[0] = DATE '2025-02-03'
        AND measurements[0] = 1.2345678901234567::double precision
    FROM \"Enum fixture\".array_formats")" = t
database -c 'ALTER ROLE rust_test IN DATABASE rust_test RESET DateStyle' >/dev/null
database -c 'ALTER ROLE rust_test IN DATABASE rust_test RESET array_nulls' >/dev/null
test "$(database -c 'SELECT phase, owner FROM "Enum fixture".access_audit ORDER BY phase DESC')" = $'before|enum_owner\nafter|enum_successor'
echo 'PostgreSQL ENUM owner hooks, delegated DDL and backup round trips, and stored array bounds passed.'

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_enum_swap;
SET search_path TO protocol_enum_swap;
CREATE TYPE state AS ENUM ('red', 'blue', 'dbadmin-enum-array-0:');
CREATE TABLE samples (value state[]);
INSERT INTO samples VALUES ('[0:3]={red,blue,dbadmin-enum-array-0:,NULL}');
SQL
enum_swap=$(dbadmin ddl export protocol_enum_swap)
enum_swap=$(sed '/"values": \[/,/]/ { s/"red",/"blue",/; t; s/"blue",/"red",/; }' <<<"$enum_swap")
enum_swap="${enum_swap%\}}, \"enum_mappings\": {\"protocol_enum_swap\": {\"state\": {\"red\": \"blue\", \"blue\": \"red\"}}}}"
dbadmin ddl apply - <<<"$enum_swap" >/dev/null
test "$(database -c 'SELECT value FROM protocol_enum_swap.samples')" = '[0:3]={blue,red,dbadmin-enum-array-0:,NULL}'
test "$(database -c 'SELECT enum_range(NULL::protocol_enum_swap.state)')" = '{blue,red,dbadmin-enum-array-0:}'
[[ "$(dbadmin ddl apply - <<<"$enum_swap")" == *'"steps": []'* ]]
echo 'PostgreSQL ENUM arrays preserve simultaneous mappings, dimensions, bounds, NULLs, indexes and defaults.'

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_enum_origin;
CREATE SCHEMA protocol_enum_consumer;
CREATE TYPE protocol_enum_origin.state AS ENUM ('ready', 'retired', 'closed');
CREATE TYPE protocol_enum_consumer.state AS ENUM ('keep', 'untouched');
CREATE TABLE protocol_enum_consumer.work (
    id integer PRIMARY KEY,
    status protocol_enum_origin.state DEFAULT 'retired',
    history protocol_enum_origin.state[] DEFAULT '[2:3]={ready,retired}',
    independent protocol_enum_consumer.state NOT NULL DEFAULT 'untouched'
);
INSERT INTO protocol_enum_consumer.work (id, history) VALUES
    (1, '[0:2]={retired,NULL,ready}'), (2, '{}');
CREATE INDEX work_status_ix ON protocol_enum_consumer.work(status);
SQL
cross_schema_enum=$(cat <<'JSON'
{
  "schemas": {
    "protocol_enum_origin":{
      "tables":{},
      "objects":{},
      "enums":{"state":{"values":["closed","ready"],"comment":null}}
    }
  },
  "filters":{"explicit":true,"enum":"protocol_enum_origin.state"},
  "enum_mappings":{"protocol_enum_origin":{"state":{"retired":"closed"}}}
}
JSON
)
cross_schema_failed="${cross_schema_enum%\}},
  \"migrations\":[{\"name\":\"reject-cross-schema-enum\",\"schema\":\"protocol_enum_origin\",
    \"when\":{\"change\":\"change-enum\",\"name\":\"state\"},
    \"after\":[\"INSERT INTO protocol_enum_consumer.work (id) VALUES (1)\"]}]}"
cross_schema_plan=$(dbadmin ddl diff - <<<"$cross_schema_enum")
[[ "$cross_schema_plan" == *'LOCK TABLE \"protocol_enum_consumer\".\"work\"'* ]]
if cross_schema_error=$(dbadmin ddl apply - <<<"$cross_schema_failed" 2>&1); then
    echo 'DbAdmin unexpectedly committed a cross-schema ENUM replacement after a failed hook.' >&2
    exit 1
fi
[[ "$cross_schema_error" == *'SQLSTATE 23505'* ]]
test "$(database -c 'SELECT status, history FROM protocol_enum_consumer.work WHERE id = 1')" = 'retired|[0:2]={retired,NULL,ready}'
test "$(database -c 'SELECT enum_range(NULL::protocol_enum_origin.state)')" = '{ready,retired,closed}'
dbadmin ddl apply - <<<"$cross_schema_enum" >/dev/null
database -c 'INSERT INTO protocol_enum_consumer.work (id) VALUES (3)' >/dev/null
test "$(database -c 'SELECT id, status, history, independent FROM protocol_enum_consumer.work ORDER BY id')" = \
    $'1|closed|[0:2]={closed,NULL,ready}|untouched\n2|closed|{}|untouched\n3|closed|[2:3]={ready,closed}|untouched'
test "$(database -c 'SELECT enum_range(NULL::protocol_enum_origin.state), enum_range(NULL::protocol_enum_consumer.state)')" = '{closed,ready}|{keep,untouched}'
test "$(database -c "SELECT indisvalid FROM pg_index WHERE indexrelid = 'protocol_enum_consumer.work_status_ix'::regclass")" = t
[[ "$(dbadmin ddl apply - <<<"$cross_schema_enum")" == *'"steps": []'* ]]
echo 'PostgreSQL filtered ENUM replacement preserves cross-schema rows, defaults, indexes and rollback.'

database <<'SQL' >/dev/null
CREATE TYPE protocol_enum_origin.partition_state AS ENUM ('ready', 'retired', 'closed');
CREATE TABLE protocol_enum_origin.enum_root (
    bucket integer, shard integer,
    status protocol_enum_origin.partition_state DEFAULT 'retired',
    history protocol_enum_origin.partition_state[] DEFAULT '[2:3]={ready,retired}'
) PARTITION BY RANGE (bucket);
CREATE TABLE protocol_enum_consumer.enum_middle
    PARTITION OF protocol_enum_origin.enum_root (status DEFAULT 'ready')
    FOR VALUES FROM (0) TO (100) PARTITION BY LIST (shard);
CREATE TABLE protocol_enum_consumer.enum_leaf
    PARTITION OF protocol_enum_consumer.enum_middle (history DEFAULT '[5:6]={retired,NULL}')
    FOR VALUES IN (1);
CREATE TABLE protocol_enum_consumer.enum_leaf_default
    PARTITION OF protocol_enum_consumer.enum_middle (status DEFAULT NULL) DEFAULT;
CREATE TABLE protocol_enum_consumer.enum_root_default
    PARTITION OF protocol_enum_origin.enum_root DEFAULT;
ALTER TABLE ONLY protocol_enum_consumer.enum_leaf_default ALTER COLUMN history DROP DEFAULT;
CREATE INDEX enum_status_index ON protocol_enum_origin.enum_root(status);
INSERT INTO protocol_enum_origin.enum_root (bucket, shard) VALUES (10,1),(10,2),(110,0);
INSERT INTO protocol_enum_consumer.enum_leaf (bucket, shard) VALUES (11,1);
CREATE TABLE protocol_enum_origin.enum_direct_key (status protocol_enum_origin.partition_state)
    PARTITION BY LIST (status);
CREATE TABLE protocol_enum_consumer.enum_ready PARTITION OF protocol_enum_origin.enum_direct_key
    FOR VALUES IN ('ready');
INSERT INTO protocol_enum_origin.enum_direct_key VALUES ('ready');
SQL
partition_enum=$(cat <<'JSON'
{
  "schemas": {
    "protocol_enum_origin":{
      "tables":{},
      "objects":{},
      "enums":{"partition_state":{"values":["closed","ready"],"comment":null}}
    }
  },
  "filters":{"explicit":true,"enum":"protocol_enum_origin.partition\\_state"},
  "enum_mappings":{"protocol_enum_origin":{"partition_state":{"retired":"closed"}}}
}
JSON
)
if partition_key_error=$(dbadmin ddl diff - <<<"$partition_enum" 2>&1); then
    echo 'DbAdmin unexpectedly accepted replacement of an ENUM used as a partition key.' >&2
    exit 1
fi
[[ "$partition_key_error" == *'Cannot replace ENUM used by partition key'*'enum_direct_key'* ]]
database -c 'DROP TABLE protocol_enum_origin.enum_direct_key' >/dev/null
database <<'SQL' >/dev/null
CREATE TABLE protocol_enum_origin.enum_expression_key (status protocol_enum_origin.partition_state)
    PARTITION BY LIST ((status IS NULL));
CREATE TABLE protocol_enum_consumer.enum_expression_rows PARTITION OF protocol_enum_origin.enum_expression_key
    FOR VALUES IN (false);
INSERT INTO protocol_enum_origin.enum_expression_key VALUES ('retired');
SQL
if expression_key_error=$(dbadmin ddl apply - <<<"$partition_enum" 2>&1); then
    echo 'DbAdmin unexpectedly replaced an ENUM used in a partition key expression.' >&2
    exit 1
fi
[[ "$expression_key_error" == *'SQLSTATE 42P16'* ]]
test "$(database -c 'SELECT status FROM protocol_enum_origin.enum_expression_key')" = retired
database -c 'DROP TABLE protocol_enum_origin.enum_expression_key' >/dev/null

partition_changed="${partition_enum%\}},
  \"migrations\":[{\"name\":\"attach-before-enum\",\"schema\":\"protocol_enum_origin\",
    \"when\":{\"change\":\"change-enum\",\"name\":\"partition_state\"},
    \"before\":[\"CREATE TABLE protocol_enum_consumer.enum_new PARTITION OF enum_root FOR VALUES FROM (100) TO (101)\"]}]}"
if partition_change_error=$(dbadmin ddl apply - <<<"$partition_changed" 2>&1); then
    echo 'DbAdmin unexpectedly used an ENUM plan after the partition hierarchy changed.' >&2
    exit 1
fi
[[ "$partition_change_error" == *'SQLSTATE P0001'* ]]
test "$(database -c "SELECT to_regclass('protocol_enum_consumer.enum_new') IS NULL")" = t
test "$(database -c 'SELECT enum_range(NULL::protocol_enum_origin.partition_state)')" = '{ready,retired,closed}'
test "$(database -c 'SELECT status, history FROM protocol_enum_origin.enum_root WHERE bucket = 10 AND shard = 1')" = 'retired|[2:3]={ready,retired}'

partition_tables=$(database -c "SELECT array_agg(relid::oid ORDER BY relid::oid) FROM pg_partition_tree('protocol_enum_origin.enum_root')")
dbadmin ddl apply - <<<"$partition_enum" >/dev/null
test "$(database -c "SELECT array_agg(relid::oid ORDER BY relid::oid) FROM pg_partition_tree('protocol_enum_origin.enum_root')")" = "$partition_tables"
test "$(database -c "SELECT count(*) FROM pg_partition_tree('protocol_enum_origin.enum_status_index') WHERE isleaf")" = 3
test "$(database -c "SELECT bool_and(i.indisvalid) FROM pg_partition_tree('protocol_enum_origin.enum_status_index') pt JOIN pg_index i ON i.indexrelid = pt.relid")" = t
database <<'SQL' >/dev/null
INSERT INTO protocol_enum_origin.enum_root (bucket,shard) VALUES (12,1);
INSERT INTO protocol_enum_consumer.enum_leaf (bucket,shard) VALUES (13,1);
INSERT INTO protocol_enum_consumer.enum_leaf_default (bucket,shard) VALUES (14,2);
SQL
test "$(database -c 'SELECT bucket, shard, status, history FROM protocol_enum_origin.enum_root ORDER BY bucket,shard')" = \
    $'10|1|closed|[2:3]={ready,closed}\n10|2|closed|[2:3]={ready,closed}\n11|1|ready|[5:6]={closed,NULL}\n12|1|closed|[2:3]={ready,closed}\n13|1|ready|[5:6]={closed,NULL}\n14|2||\n110|0|closed|[2:3]={ready,closed}'
[[ "$(dbadmin ddl apply - <<<"$partition_enum")" == *'"steps": []'* ]]

database <<'SQL' >/dev/null
CREATE TABLE protocol_enum_origin.enum_direct_key (status protocol_enum_origin.partition_state)
    PARTITION BY LIST (status);
CREATE TABLE protocol_enum_consumer.enum_ready PARTITION OF protocol_enum_origin.enum_direct_key
    FOR VALUES IN ('ready');
INSERT INTO protocol_enum_origin.enum_direct_key VALUES ('ready');
SQL
partition_enum_rename="${partition_enum//\"ready\"/\"settled\"}"
partition_enum_rename="${partition_enum_rename//\"retired\":\"closed\"/\"ready\":\"settled\"}"
[[ "$(dbadmin ddl apply - <<<"$partition_enum_rename")" == *'RENAME VALUE'* ]]
database -c "INSERT INTO protocol_enum_origin.enum_direct_key VALUES ('settled')" >/dev/null
test "$(database -c 'SELECT status, count(*) FROM protocol_enum_consumer.enum_ready GROUP BY status')" = 'settled|2'
[[ "$(dbadmin ddl apply - <<<"$partition_enum_rename")" == *'"steps": []'* ]]
echo 'PostgreSQL ENUM changes across partition trees preserve rows, routing, local defaults, indexes and rollback.'

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_enum_default_types;
CREATE SCHEMA protocol_enum_default_rows;
CREATE TYPE protocol_enum_default_types.state AS ENUM ('ready','retired','closed');
CREATE SEQUENCE protocol_enum_default_rows.calls;
CREATE FUNCTION protocol_enum_default_rows.local_limit(value text) RETURNS text
    LANGUAGE sql IMMUTABLE AS 'SELECT value';
CREATE TABLE protocol_enum_default_rows.jobs (
    id integer PRIMARY KEY,
    status protocol_enum_default_types.state DEFAULT CASE
        WHEN nextval('protocol_enum_default_rows.calls') > 0 THEN enum_first(NULL::protocol_enum_default_types.state)
    END,
    states protocol_enum_default_types.state[] DEFAULT enum_range(NULL::protocol_enum_default_types.state),
    chosen protocol_enum_default_types.state[] DEFAULT
        enum_range('retired'::protocol_enum_default_types.state, NULL::protocol_enum_default_types.state),
    obsolete protocol_enum_default_types.state[]
) PARTITION BY RANGE (id);
CREATE TABLE protocol_enum_default_rows.jobs_first PARTITION OF protocol_enum_default_rows.jobs
    (obsolete DEFAULT enum_range(NULL::protocol_enum_default_types.state, 'retired'::protocol_enum_default_types.state))
    FOR VALUES FROM (0) TO (100);
CREATE TABLE protocol_enum_default_rows.jobs_other PARTITION OF protocol_enum_default_rows.jobs
    (chosen DEFAULT '[2:3]={ready,retired}') DEFAULT;
INSERT INTO protocol_enum_default_rows.jobs VALUES
    (1, 'retired', '{ready,retired}', '{retired}', NULL),
    (101, 'ready', '{closed}', '{ready}', NULL);
SQL
computed_before=$(dbadmin ddl export protocol_enum_default_types protocol_enum_default_rows --filters - <<'JSON'
{"explicit":true,"table":["jobs","jobs\\_first"],"enum":"state"}
JSON
)
computed_enum=$(sed '/"values": \[/,/]/ {
    /"retired",/d
    s/"ready",/"closed",/
    s/"closed"$/"ready"/
}' <<<"$computed_before")
computed_enum="${computed_enum%\}},
    \"enum_mappings\":{\"protocol_enum_default_types\":{\"state\":{\"retired\":\"closed\"}}}}"
if computed_error=$(dbadmin ddl apply - <<<"$computed_enum" 2>&1); then
    echo 'DbAdmin unexpectedly restored a default expression with a retired ENUM literal.' >&2
    exit 1
fi
[[ "$computed_error" == *'SQLSTATE 22P02'* ]]
test "$(database -c 'SELECT enum_range(NULL::protocol_enum_default_types.state)')" = '{ready,retired,closed}'
test "$(database -c 'SELECT status, states, chosen FROM protocol_enum_default_rows.jobs WHERE id = 1')" = 'retired|{ready,retired}|{retired}'
test "$(database -c 'SELECT is_called FROM protocol_enum_default_rows.calls')" = f
test "$(dbadmin ddl export protocol_enum_default_types protocol_enum_default_rows --filters - <<<'{"explicit":true,"table":["jobs","jobs\\_first"],"enum":"state"}')" = "$computed_before"

old_chosen="enum_range('retired'::protocol_enum_default_types.state, NULL::protocol_enum_default_types.state)"
new_chosen="enum_range(NULL::protocol_enum_default_types.state, (local_limit('ready'::text))::protocol_enum_default_types.state)"
old_obsolete="\"default\": \"enum_range(NULL::protocol_enum_default_types.state, 'retired'::protocol_enum_default_types.state)\""
[[ "$computed_enum" == *"$old_chosen"* && "$computed_enum" == *"$old_obsolete"* ]]
computed_enum="${computed_enum//"$old_chosen"/"$new_chosen"}"
computed_enum="${computed_enum/"$old_obsolete"/\"default\": null}"
computed_plan=$(dbadmin ddl diff - <<<"$computed_enum")
[[ "$computed_plan" == *'enum_first(NULL::state)'*'SET DEFAULT enum_range(NULL::protocol_enum_default_types.state, (local_limit'* ]]
test "$(database -c 'SELECT is_called FROM protocol_enum_default_rows.calls')" = f
dbadmin ddl apply - <<<"$computed_enum" >/dev/null
test "$(database -c 'SELECT is_called FROM protocol_enum_default_rows.calls')" = f
test "$(database -c 'SELECT enum_range(NULL::protocol_enum_default_types.state)')" = '{closed,ready}'
database <<'SQL' >/dev/null
INSERT INTO protocol_enum_default_rows.jobs (id) VALUES (2);
INSERT INTO protocol_enum_default_rows.jobs_first (id) VALUES (3);
INSERT INTO protocol_enum_default_rows.jobs_other (id) VALUES (102);
SQL
test "$(database -c 'SELECT id, status, states, chosen, obsolete FROM protocol_enum_default_rows.jobs ORDER BY id')" = \
    $'1|closed|{ready,closed}|{closed}|\n2|closed|{closed,ready}|{closed,ready}|\n3|closed|{closed,ready}|{closed,ready}|\n101|ready|{closed}|{ready}|\n102|closed|{closed,ready}|[2:3]={ready,closed}|'
test "$(database -c 'SELECT last_value FROM protocol_enum_default_rows.calls')" = 3
[[ "$(dbadmin ddl apply - <<<"$computed_enum")" == *'"steps": []'* ]]
echo 'PostgreSQL ENUM replacement preserves computed defaults and applies declared partition defaults without evaluating expressions.'

database <<'SQL' >/dev/null
CREATE ROLE enum_view_editor LOGIN PASSWORD 'synthetic-only enum view editor';
CREATE ROLE enum_view_reader;
CREATE SCHEMA protocol_enum_view_data AUTHORIZATION enum_view_editor;
CREATE SCHEMA protocol_enum_view_api AUTHORIZATION enum_view_editor;
CREATE TABLE protocol_enum_view_data.reference (id integer PRIMARY KEY);
INSERT INTO protocol_enum_view_data.reference VALUES (1);
GRANT SELECT ON protocol_enum_view_data.reference TO enum_view_editor;
SET ROLE enum_view_editor;
CREATE TYPE protocol_enum_view_data.state AS ENUM ('ready','retired','closed');
CREATE TABLE protocol_enum_view_data.jobs (
    id integer PRIMARY KEY, label varchar(15) COLLATE "C",
    status protocol_enum_view_data.state NOT NULL DEFAULT 'ready'
);
INSERT INTO protocol_enum_view_data.jobs VALUES (1, 'scheduled', 'retired');
CREATE VIEW protocol_enum_view_api.report
    WITH (security_barrier = true, security_invoker = true, check_option = local) AS
    SELECT id, label, status::text AS display FROM protocol_enum_view_data.jobs WHERE id > 0;
CREATE VIEW protocol_enum_view_api.chain AS SELECT id, upper(display) AS display FROM protocol_enum_view_api.report;
CREATE VIEW protocol_enum_view_api.intermediate AS SELECT * FROM protocol_enum_view_api.report;
CREATE VIEW protocol_enum_view_api.a_checked WITH (check_option = cascaded) AS
    SELECT * FROM protocol_enum_view_api.intermediate
    WHERE display <> 'ready'::protocol_enum_view_data.state::text;
CREATE VIEW protocol_enum_view_api.joined AS SELECT j.status::text AS display
    FROM protocol_enum_view_data.jobs j JOIN protocol_enum_view_data.reference r USING (id);
CREATE VIEW protocol_enum_view_api.literal AS SELECT 'ready'::protocol_enum_view_data.state::text AS display;
CREATE VIEW protocol_enum_view_api.presence AS SELECT FROM protocol_enum_view_data.jobs WHERE status IS NOT NULL;
COMMENT ON VIEW protocol_enum_view_api.report IS 'Synthetic report';
COMMENT ON COLUMN protocol_enum_view_api.report.display IS 'Synthetic label';
GRANT SELECT ON protocol_enum_view_api.report TO enum_view_reader;
GRANT UPDATE (label) ON protocol_enum_view_api.report TO enum_view_reader;
RESET ROLE;
CREATE VIEW protocol_enum_view_api.total AS SELECT count(*) FROM protocol_enum_view_data.jobs;
SQL
enum_view_env=(-e POSTGRES_USER=enum_view_editor -e 'POSTGRES_PASSWORD=synthetic-only enum view editor')
enum_view_admin() {
    "${compose[@]}" exec -T "${enum_view_env[@]}" backend galaris-backend dbadmin "$@"
}
viewed_enum=$(cat <<'JSON'
{
  "schemas": {
    "protocol_enum_view_data":{
      "tables":{},
      "objects":{},
      "enums":{"state":{"values":["closed","ready"],"comment":null}}
    }
  },
  "filters":{"explicit":true,"enum":"state"},
  "enum_mappings":{"protocol_enum_view_data":{"state":{"retired":"closed"}}}
}
JSON
)
view_metadata() {
    database -c "SELECT c.oid, c.relowner, c.relacl, a.attacl, a.atttypmod, a.attcollation,
       ARRAY(SELECT unnest(c.reloptions) ORDER BY 1),
       obj_description(c.oid, 'pg_class'), col_description(c.oid, 3), pg_get_viewdef(c.oid)
       FROM pg_class c JOIN pg_attribute a ON a.attrelid = c.oid AND a.attname = 'label'
       WHERE c.oid = 'protocol_enum_view_api.report'::regclass"
}
enum_view_before=$(view_metadata)
enum_chain_oid=$(database -c "SELECT 'protocol_enum_view_api.chain'::regclass::oid")
viewed_enum_plan=$(enum_view_admin ddl diff - <<<"$viewed_enum")
[[ "$viewed_enum_plan" == *'WHERE false'*'CREATE OR REPLACE VIEW'* ]]
[[ "$viewed_enum_plan" != *'protocol_enum_view_api\".\"total'* ]]
test "$(view_metadata)" = "$enum_view_before"

database -c "CREATE MATERIALIZED VIEW protocol_enum_view_api.materialized AS SELECT status::text FROM protocol_enum_view_data.jobs" >/dev/null
materialized_plan=$(dbadmin ddl diff - <<<"$viewed_enum")
[[ "$materialized_plan" == *'DROP MATERIALIZED VIEW'*'REFRESH MATERIALIZED VIEW'* ]]
database -c 'DROP MATERIALIZED VIEW protocol_enum_view_api.materialized' >/dev/null

database -c "CREATE VIEW protocol_enum_view_api.removed_literal AS SELECT 'retired'::protocol_enum_view_data.state::text AS display" >/dev/null
if removed_literal_error=$(dbadmin ddl apply - <<<"$viewed_enum" 2>&1); then
    echo 'DbAdmin unexpectedly restored a view with a retired ENUM literal.' >&2
    exit 1
fi
[[ "$removed_literal_error" == *'SQLSTATE 22P02'* ]]
test "$(database -c 'SELECT display FROM protocol_enum_view_api.removed_literal')" = retired
test "$(database -c 'SELECT display FROM protocol_enum_view_api.joined')" = retired
test "$(view_metadata)" = "$enum_view_before"
database -c 'DROP VIEW protocol_enum_view_api.removed_literal' >/dev/null

view_changed="${viewed_enum%\}},
  \"migrations\":[{\"name\":\"change-view-before-enum\",\"schema\":\"protocol_enum_view_data\",
    \"when\":{\"change\":\"change-enum\",\"name\":\"state\"},
    \"before\":[\"CREATE OR REPLACE VIEW protocol_enum_view_api.literal AS SELECT 'closed'::state::text AS display\"]}]}"
if view_change_error=$(enum_view_admin ddl apply - <<<"$view_changed" 2>&1); then
    echo 'DbAdmin unexpectedly overwrote a view changed after the ENUM plan was built.' >&2
    exit 1
fi
[[ "$view_change_error" == *'SQLSTATE P0001'* ]]
test "$(database -c 'SELECT display FROM protocol_enum_view_api.literal')" = ready
test "$(database -c 'SELECT enum_range(NULL::protocol_enum_view_data.state)')" = '{ready,retired,closed}'
test "$(view_metadata)" = "$enum_view_before"

enum_view_admin ddl apply - <<<"$viewed_enum" >/dev/null
test "$(view_metadata)" = "$enum_view_before"
test "$(database -c "SELECT 'protocol_enum_view_api.chain'::regclass::oid")" = "$enum_chain_oid"
test "$(database -c 'SELECT id, display FROM protocol_enum_view_api.chain')" = '1|CLOSED'
test "$(database -c 'SELECT id, display FROM protocol_enum_view_api.a_checked')" = '1|closed'
test "$(database -c 'SELECT display FROM protocol_enum_view_api.joined')" = closed
test "$(database -c 'SELECT display FROM protocol_enum_view_api.literal')" = ready
test "$(database -c 'SELECT count(*) FROM protocol_enum_view_api.presence')" = 1
test "$(database -c 'SELECT count FROM protocol_enum_view_api.total')" = 1
test "$(database -c "SELECT has_table_privilege('enum_view_reader', 'protocol_enum_view_api.report', 'SELECT')
    AND has_column_privilege('enum_view_reader', 'protocol_enum_view_api.report', 'label', 'UPDATE')")" = t
if check_error=$(database -c 'UPDATE protocol_enum_view_api.a_checked SET id = 0 WHERE id = 1' 2>&1); then
    echo 'DbAdmin unexpectedly removed a cascaded check option during ENUM replacement.' >&2
    exit 1
fi
[[ "$check_error" == *'check option'* ]]
[[ "$(enum_view_admin ddl apply - <<<"$viewed_enum")" == *'"steps": []'* ]]
echo 'PostgreSQL ENUM replacement preserves ordinary views, view identities, grants, typmods and dependent queries.'

database <<'SQL' >/dev/null
CREATE ROLE enum_typed_owner NOLOGIN;
CREATE ROLE enum_typed_delegate NOLOGIN;
CREATE ROLE enum_typed_reader NOLOGIN;
CREATE SCHEMA protocol_typed_enum_data AUTHORIZATION enum_typed_owner;
CREATE SCHEMA protocol_typed_enum_api AUTHORIZATION enum_typed_owner;
GRANT USAGE ON SCHEMA protocol_typed_enum_data, protocol_typed_enum_api TO enum_typed_delegate, enum_typed_reader;
SET ROLE enum_typed_owner;
SET search_path = protocol_typed_enum_data;
CREATE TYPE state AS ENUM ('ready', 'retired', 'closed');
CREATE TABLE jobs (id integer PRIMARY KEY, status state NOT NULL, trail state[] NOT NULL);
INSERT INTO jobs VALUES (1, 'retired', '[0:1]={retired,ready}');
CREATE TABLE audit (id integer, status text);
CREATE VIEW protocol_typed_enum_api.typed WITH (security_barrier = true, check_option = local)
    AS SELECT id, status, trail FROM jobs WHERE id > 0;
ALTER VIEW protocol_typed_enum_api.typed ALTER COLUMN status SET DEFAULT 'retired';
ALTER VIEW protocol_typed_enum_api.typed ALTER COLUMN trail SET DEFAULT '[0:1]={retired,ready}';
COMMENT ON VIEW protocol_typed_enum_api.typed IS 'Synthetic typed view';
COMMENT ON COLUMN protocol_typed_enum_api.typed.status IS 'Synthetic typed column';
CREATE VIEW protocol_typed_enum_api.payloads AS
    SELECT t AS item FROM protocol_typed_enum_api.typed t;
CREATE VIEW protocol_typed_enum_api.labels AS
    SELECT (p.item).id AS id, (p.item).status::text AS label FROM protocol_typed_enum_api.payloads p;
CREATE VIEW protocol_typed_enum_api.writer AS SELECT id, status FROM jobs;
CREATE FUNCTION record_change() RETURNS trigger LANGUAGE plpgsql
    SET search_path = protocol_typed_enum_data AS
    'BEGIN INSERT INTO audit VALUES (NEW.id, NEW.status::text); RETURN NEW; END';
CREATE TRIGGER record_update INSTEAD OF UPDATE ON protocol_typed_enum_api.writer
    FOR EACH ROW EXECUTE FUNCTION record_change();
COMMENT ON TRIGGER record_update ON protocol_typed_enum_api.writer IS 'Synthetic view trigger';
CREATE RULE record_delete AS ON DELETE TO protocol_typed_enum_api.writer
    DO INSTEAD INSERT INTO protocol_typed_enum_data.audit VALUES (OLD.id, 'deleted');
COMMENT ON RULE record_delete ON protocol_typed_enum_api.writer IS 'Synthetic view rule';
GRANT SELECT ON protocol_typed_enum_api.typed TO enum_typed_delegate WITH GRANT OPTION;
GRANT UPDATE (status) ON protocol_typed_enum_api.typed TO enum_typed_delegate WITH GRANT OPTION;
SET ROLE enum_typed_delegate;
GRANT SELECT ON protocol_typed_enum_api.typed TO enum_typed_reader;
GRANT UPDATE (status) ON protocol_typed_enum_api.typed TO enum_typed_reader;
RESET ROLE;
SQL
typed_view_enum=$(cat <<'JSON'
{
  "schemas":{"protocol_typed_enum_data":{"tables":{},"objects":{},"enums":{"state":{"values":["closed","ready"],"comment":null}}}},
  "filters":{"explicit":true,"enum":"state"},
  "enum_mappings":{"protocol_typed_enum_data":{"state":{"retired":"closed"}}}
}
JSON
)
typed_view_oids() {
    database -c "SELECT 'protocol_typed_enum_data.state'::regtype::oid,
        'protocol_typed_enum_api.typed'::regclass::oid,
        'protocol_typed_enum_api.payloads'::regclass::oid,
        'protocol_typed_enum_api.labels'::regclass::oid"
}
typed_view_oids_before=$(typed_view_oids)
typed_view_snapshot=$(dbadmin ddl export protocol_typed_enum_api)
typed_view_plan=$(dbadmin ddl diff - <<<"$typed_view_enum")
[[ "$typed_view_plan" == *'DROP VIEW'*'CREATE VIEW'* && "$typed_view_plan" == *'CREATE OR REPLACE VIEW'* ]]
test "$(typed_view_oids)" = "$typed_view_oids_before"

database -c 'CREATE FUNCTION protocol_typed_enum_api.describe(protocol_typed_enum_api.typed)
    RETURNS text LANGUAGE sql AS $$ SELECT ($1).status::text $$' >/dev/null
if typed_view_error=$(dbadmin ddl apply - <<<"$typed_view_enum" 2>&1); then
    echo 'DbAdmin unexpectedly removed a function that depends on a view row type.' >&2
    exit 1
fi
if [[ "$typed_view_error" != *'SQLSTATE 2BP01'* ]]; then
    printf '%s\n' "$typed_view_error" >&2
    exit 1
fi
test "$(typed_view_oids)" = "$typed_view_oids_before"
test "$(database -c 'SELECT label FROM protocol_typed_enum_api.labels')" = retired
database -c 'DROP FUNCTION protocol_typed_enum_api.describe(protocol_typed_enum_api.typed)' >/dev/null

typed_view_drift="${typed_view_enum%\}},
  \"migrations\":[{\"name\":\"change-view-comment-before-enum\",\"schema\":\"protocol_typed_enum_data\",
    \"when\":{\"change\":\"change-enum\",\"name\":\"state\"},
    \"before\":[\"COMMENT ON COLUMN protocol_typed_enum_api.typed.status IS 'Changed during migration'\"]}]}"
if typed_view_error=$(dbadmin ddl apply - <<<"$typed_view_drift" 2>&1); then
    echo 'DbAdmin unexpectedly overwrote a view comment changed after the plan was built.' >&2
    exit 1
fi
if [[ "$typed_view_error" != *'SQLSTATE P0001'* ]]; then
    printf '%s\n' "$typed_view_error" >&2
    exit 1
fi
test "$(typed_view_oids)" = "$typed_view_oids_before"
test "$(database -c "SELECT col_description('protocol_typed_enum_api.typed'::regclass,2)")" = 'Synthetic typed column'

dbadmin ddl apply - <<<"$typed_view_enum" >/dev/null
IFS='|' read -r previous_type previous_view previous_payload previous_label <<<"$typed_view_oids_before"
IFS='|' read -r next_type next_view next_payload next_label <<<"$(typed_view_oids)"
[[ "$previous_type" != "$next_type" && "$previous_view" != "$next_view" &&
   "$previous_payload" != "$next_payload" && "$previous_label" == "$next_label" ]]
test "$(dbadmin ddl export protocol_typed_enum_api)" = "$typed_view_snapshot"
test "$(database -c "SELECT pg_get_userbyid(c.relowner), obj_description(c.oid, 'pg_class'), col_description(c.oid, 2),
    (SELECT atttypid = 'protocol_typed_enum_data.state'::regtype FROM pg_attribute WHERE attrelid = c.oid AND attnum = 2)
    FROM pg_class c WHERE c.oid = 'protocol_typed_enum_api.typed'::regclass")" = 'enum_typed_owner|Synthetic typed view|Synthetic typed column|t'
test "$(database -q -c 'SET ROLE enum_typed_reader; SELECT status, trail FROM protocol_typed_enum_api.typed')" = 'closed|[0:1]={closed,ready}'
test "$(database -c 'SELECT id, label FROM protocol_typed_enum_api.labels')" = '1|closed'
test "$(database -q -c 'INSERT INTO protocol_typed_enum_api.typed(id) VALUES (2) RETURNING status, trail')" = 'closed|[0:1]={closed,ready}'
if typed_view_error=$(database -c 'INSERT INTO protocol_typed_enum_api.typed(id) VALUES (-1)' 2>&1); then
    echo 'DbAdmin unexpectedly removed the typed view check option.' >&2
    exit 1
fi
[[ "$typed_view_error" == *'check option'* ]]
database -c "UPDATE protocol_typed_enum_api.writer SET status = 'ready' WHERE id = 1;
    DELETE FROM protocol_typed_enum_api.writer WHERE id = 1" >/dev/null
test "$(database -c 'SELECT id, status FROM protocol_typed_enum_data.audit ORDER BY status')" = $'1|deleted\n1|ready'
test "$(database -c "SELECT obj_description(t.oid, 'pg_trigger'), obj_description(r.oid, 'pg_rewrite')
    FROM pg_trigger t JOIN pg_rewrite r ON r.ev_class = t.tgrelid
    WHERE t.tgrelid = 'protocol_typed_enum_api.writer'::regclass AND r.rulename = 'record_delete'")" = \
    'Synthetic view trigger|Synthetic view rule'
[[ "$(dbadmin ddl apply - <<<"$typed_view_enum")" == *'"steps": []'* ]]
echo 'PostgreSQL ENUM-typed and row-typed views, stable downstream identities, default mapping, ACLs, triggers, rules and rollback passed.'

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_enum_mat_data;
CREATE SCHEMA protocol_enum_mat_api;
CREATE TYPE protocol_enum_mat_data.state AS ENUM ('ready','retired','closed');
CREATE TABLE protocol_enum_mat_data.jobs(id int PRIMARY KEY, status protocol_enum_mat_data.state);
INSERT INTO protocol_enum_mat_data.jobs VALUES (1,'retired'), (2,'closed');
CREATE MATERIALIZED VIEW protocol_enum_mat_api.cache WITH (fillfactor=75) AS SELECT id,status FROM protocol_enum_mat_data.jobs;
CREATE UNIQUE INDEX cache_key ON protocol_enum_mat_api.cache(id);
COMMENT ON INDEX protocol_enum_mat_api.cache_key IS 'Synthetic cache index';
COMMENT ON MATERIALIZED VIEW protocol_enum_mat_api.cache IS 'Synthetic cache';
GRANT USAGE ON SCHEMA protocol_enum_mat_api TO enum_typed_reader;
GRANT SELECT ON protocol_enum_mat_api.cache TO enum_typed_reader;
CREATE VIEW protocol_enum_mat_api.labels AS SELECT id,status::text FROM protocol_enum_mat_api.cache;
CREATE MATERIALIZED VIEW protocol_enum_mat_api.rollup AS SELECT count(*) FROM protocol_enum_mat_api.cache;
CREATE MATERIALIZED VIEW protocol_enum_mat_api.dormant AS SELECT id,status FROM protocol_enum_mat_data.jobs WITH NO DATA;
CREATE INDEX dormant_key ON protocol_enum_mat_api.dormant(id);
INSERT INTO protocol_enum_mat_data.jobs VALUES (3,'ready');
CREATE MATERIALIZED VIEW protocol_enum_mat_api.conflict AS SELECT status FROM protocol_enum_mat_data.jobs WHERE id <= 2;
CREATE UNIQUE INDEX conflict_key ON protocol_enum_mat_api.conflict(status);
SQL
mat_enum_target='{
  "schemas":{"protocol_enum_mat_data":{"tables":{},"objects":{},"enums":{"state":{"values":["closed","ready"],"comment":null}}}},
  "filters":{"explicit":true,"enum":"state"},
  "enum_mappings":{"protocol_enum_mat_data":{"state":{"retired":"closed"}}}
}'
mat_cache_oid=$(database -c "SELECT 'protocol_enum_mat_api.cache'::regclass::oid")
mat_labels_oid=$(database -c "SELECT 'protocol_enum_mat_api.labels'::regclass::oid")
if mat_error=$(dbadmin ddl apply - <<<"$mat_enum_target" 2>&1); then
    echo 'DbAdmin unexpectedly committed an invalid materialized view refresh.' >&2
    exit 1
fi
[[ "$mat_error" == *'SQLSTATE 23505'* ]]
test "$(database -c "SELECT 'protocol_enum_mat_api.cache'::regclass::oid")" = "$mat_cache_oid"
test "$(database -c 'SELECT id,status FROM protocol_enum_mat_api.cache ORDER BY id')" = $'1|retired\n2|closed'
database -c 'DROP MATERIALIZED VIEW protocol_enum_mat_api.conflict' >/dev/null
dbadmin ddl apply - <<<"$mat_enum_target" >/dev/null
test "$(database -c "SELECT 'protocol_enum_mat_api.labels'::regclass::oid")" = "$mat_labels_oid"
test "$(database -c 'SELECT id,status FROM protocol_enum_mat_api.cache ORDER BY id')" = $'1|closed\n2|closed\n3|ready'
test "$(database -c 'SELECT count FROM protocol_enum_mat_api.rollup')" = 3
test "$(database -c "SELECT NOT relispopulated, to_regclass('protocol_enum_mat_api.dormant_key') IS NOT NULL
    FROM pg_class WHERE oid='protocol_enum_mat_api.dormant'::regclass")" = 't|t'
test "$(database -c "SELECT reloptions, obj_description(oid, 'pg_class'),
    obj_description('protocol_enum_mat_api.cache_key'::regclass, 'pg_class'),
    has_table_privilege('enum_typed_reader', oid, 'SELECT')
    FROM pg_class WHERE oid = 'protocol_enum_mat_api.cache'::regclass")" = '{fillfactor=75}|Synthetic cache|Synthetic cache index|t'
[[ "$(dbadmin ddl apply - <<<"$mat_enum_target")" == *'"steps": []'* ]]
echo 'PostgreSQL ENUM replacement rebuilds materialized views, refreshes populated caches and rolls back a refresh failure.'

source back/tests/dbadmin/grouped-enums.sh
source back/tests/dbadmin/enum-foreign-keys.sh
source back/tests/dbadmin/enum-multiple-foreign-keys.sh
source back/tests/dbadmin/enum-partitions.sh
source back/tests/dbadmin/enum-partition-range.sh

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_types;
CREATE EXTENSION citext WITH SCHEMA protocol_types;
SET search_path TO protocol_types;
CREATE DOMAIN name_text AS text NOT NULL CONSTRAINT nonempty CHECK (VALUE <> '');
CREATE TYPE state AS ENUM ('ready', 'done');
CREATE TYPE job_value AS (current_state state, item_name name_text);
CREATE TYPE score_range AS RANGE (SUBTYPE = numeric);
CREATE TABLE items (id integer PRIMARY KEY, detail job_value, span score_range, tag citext);
INSERT INTO items VALUES (1, ROW('ready', 'synthetic'), '[1,3)'::score_range, 'Reference');
SQL
typed_ddl=$(dbadmin ddl export protocol_types)
for kind in extension domain composite-type range-type; do
    [[ "$typed_ddl" == *"\"kind\": \"$kind\""* ]]
done
typed_backup=$(dbadmin backup save protocol_types)
database -c 'DROP SCHEMA protocol_types CASCADE' >/dev/null 2>&1
dbadmin ddl apply - <<<"$typed_ddl" >/dev/null
test "$(dbadmin ddl export protocol_types)" = "$typed_ddl"
[[ "$(dbadmin ddl diff - <<<"$typed_ddl")" == *'"steps": []'* ]]
database -c 'DROP SCHEMA protocol_types CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$typed_backup" >/dev/null
test "$(database -c 'SELECT (detail).current_state, (detail).item_name, span::text, tag::text FROM protocol_types.items')" = 'ready|synthetic|[1,3)|Reference'
echo 'PostgreSQL extension, domain, composite, range, and ENUM dependencies passed DDL and data round trips.'
database -c 'DROP SCHEMA protocol_types CASCADE' >/dev/null 2>&1

source back/tests/dbadmin/type-access.sh
source back/tests/dbadmin/domains.sh
source back/tests/dbadmin/composite-types.sh
source back/tests/dbadmin/generated-columns.sh
source back/tests/dbadmin/base-types.sh
source back/tests/dbadmin/shell-types.sh
source back/tests/dbadmin/range-callbacks.sh
source back/tests/dbadmin/range-removal.sh
source back/tests/dbadmin/sequence-next.sh
source back/tests/dbadmin/legacy-sequences.sh
source back/tests/dbadmin/catalog-snapshot.sh
source back/tests/dbadmin/text-search.sh
source back/tests/dbadmin/casts.sh
source back/tests/dbadmin/conversions.sh
source back/tests/dbadmin/event-triggers.sh
source back/tests/dbadmin/model-reference.sh
source back/tests/dbadmin/trigger-modes.sh
source back/tests/dbadmin/trigger-replacement.sh
source back/tests/dbadmin/partition-trigger-replacement.sh
source back/tests/dbadmin/trigger-clone-archive.sh
source back/tests/dbadmin/trigger-granularity.sh
source back/tests/dbadmin/ddl-directory.sh
source back/tests/dbadmin/ddl-script.sh
source back/tests/dbadmin/ddl-clear.sh
source back/tests/dbadmin/ddl-filter.sh
source back/tests/dbadmin/languages.sh
source back/tests/dbadmin/operators.sh
source back/tests/dbadmin/operator-classes.sh
source back/tests/dbadmin/access-methods.sh
source back/tests/dbadmin/storage-options.sh
source back/tests/dbadmin/column-options.sh
source back/tests/dbadmin/tablespaces.sh
source back/tests/dbadmin/extension-configuration.sh
source back/tests/dbadmin/extension-configuration-dynamic-filter.sh
source back/tests/dbadmin/transforms.sh

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_catalog_objects;
CREATE SCHEMA protocol_catalog_source;
CREATE COLLATION protocol_catalog_objects.byte_sort (provider = libc, lc_collate = 'C', lc_ctype = 'C');
CREATE COLLATION protocol_catalog_objects.builtin_sort (provider = builtin, locale = 'C.UTF-8');
CREATE COLLATION protocol_catalog_objects.fold_case (provider = icu, locale = 'und-u-ks-level2', deterministic = false);
CREATE DOMAIN protocol_catalog_source.sorted_text AS text COLLATE protocol_catalog_objects.byte_sort;
CREATE TABLE protocol_catalog_source.items (
    id integer PRIMARY KEY, label protocol_catalog_source.sorted_text, bucket integer,
    case_label text COLLATE protocol_catalog_objects.fold_case
);
INSERT INTO protocol_catalog_source.items VALUES (1, 'kept', 3, 'Alpha'), (2, 'second', 3, 'Beta');
CREATE STATISTICS protocol_catalog_objects.correlation (dependencies, mcv)
    ON bucket, (lower(label::text)) FROM protocol_catalog_source.items;
CREATE STATISTICS protocol_catalog_objects.expression_only
    ON (lower(label::text)) FROM protocol_catalog_source.items;
ALTER STATISTICS protocol_catalog_objects.correlation SET STATISTICS 123;
COMMENT ON STATISTICS protocol_catalog_objects.correlation IS 'Synthetic correlation';
COMMENT ON COLLATION protocol_catalog_objects.byte_sort IS 'Synthetic sorting';
CREATE ROLE protocol_catalog_owner NOLOGIN;
ALTER COLLATION protocol_catalog_objects.byte_sort OWNER TO protocol_catalog_owner;
ALTER STATISTICS protocol_catalog_objects.correlation OWNER TO protocol_catalog_owner;
SQL
catalog_objects_ddl=$(dbadmin ddl export protocol_catalog_objects protocol_catalog_source)
[[ "$catalog_objects_ddl" == *'"kind": "collation"'* && "$catalog_objects_ddl" == *'"statistics_target": 123'* ]]
catalog_dependencies=$(dbadmin ddl export protocol_catalog_objects protocol_catalog_source --filters - <<'JSON'
{"explicit":true,"table":"protocol_catalog_source.items","table_dependencies":true}
JSON
)
[[ "$catalog_dependencies" == *'"name": "correlation"'* && "$catalog_dependencies" == *'"parent_schema": "protocol_catalog_source"'* ]]
[[ "$catalog_dependencies" != *'"kind": "collation"'* ]]
[[ "$(dbadmin ddl apply - <<<"$catalog_dependencies")" == *'"steps": []'* ]]
catalog_backup=$(dbadmin backup save protocol_catalog_objects protocol_catalog_source)
database -c 'DROP SCHEMA protocol_catalog_objects, protocol_catalog_source CASCADE' >/dev/null 2>&1
dbadmin ddl apply - <<<"$catalog_objects_ddl" >/dev/null
test "$(dbadmin ddl export protocol_catalog_objects protocol_catalog_source)" = "$catalog_objects_ddl"
database -c 'DROP SCHEMA protocol_catalog_objects, protocol_catalog_source CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$catalog_backup" >/dev/null
test "$(dbadmin ddl export protocol_catalog_objects protocol_catalog_source)" = "$catalog_objects_ddl"
test "$(database -c "SELECT label FROM protocol_catalog_source.items WHERE case_label = 'alpha'")" = kept
database -c 'ANALYZE protocol_catalog_source.items' >/dev/null
test "$(database -c "
    SELECT count(*) FROM pg_statistic_ext_data d JOIN pg_statistic_ext s ON s.oid = d.stxoid
    WHERE s.stxnamespace = 'protocol_catalog_objects'::regnamespace")" = 2

database <<'SQL' >/dev/null
ALTER COLLATION protocol_catalog_objects.byte_sort RENAME TO binary_order;
ALTER STATISTICS protocol_catalog_objects.correlation RENAME TO relation_stats;
ALTER STATISTICS protocol_catalog_objects.relation_stats SET STATISTICS DEFAULT;
COMMENT ON STATISTICS protocol_catalog_objects.relation_stats IS 'Updated synthetic definition';
SQL
catalog_renamed=$(dbadmin ddl export protocol_catalog_objects protocol_catalog_source)
catalog_renamed="${catalog_renamed%\}}, \"renames\":[
  {\"kind\":\"object\",\"object_kind\":\"collation\",\"schema\":\"protocol_catalog_objects\",\"from\":\"byte_sort\",\"to\":\"binary_order\"},
  {\"kind\":\"object\",\"object_kind\":\"extended-statistics\",\"schema\":\"protocol_catalog_objects\",\"parent\":\"items\",\"from\":\"correlation\",\"to\":\"relation_stats\"}
]}"
database <<'SQL' >/dev/null
ALTER COLLATION protocol_catalog_objects.binary_order RENAME TO byte_sort;
ALTER STATISTICS protocol_catalog_objects.relation_stats RENAME TO correlation;
ALTER STATISTICS protocol_catalog_objects.correlation SET STATISTICS 123;
COMMENT ON STATISTICS protocol_catalog_objects.correlation IS 'Synthetic correlation';
SQL
dbadmin ddl apply - <<<"$catalog_renamed" >/dev/null
[[ "$(dbadmin ddl apply - <<<"$catalog_renamed")" == *'"steps": []'* ]]
test "$(database -c "
    SELECT stxstattarget IS NULL AND obj_description(oid, 'pg_statistic_ext') = 'Updated synthetic definition'
    FROM pg_statistic_ext WHERE stxname = 'relation_stats'")" = t
catalog_unaltered=$(dbadmin ddl export protocol_catalog_objects protocol_catalog_source)
collation_conflict="${catalog_unaltered/DETERMINISTIC = false/DETERMINISTIC = true}"
if observed=$(dbadmin ddl apply - --prune <<<"$collation_conflict" 2>&1); then
    echo 'DbAdmin unexpectedly modified a collation definition in place.' >&2
    exit 1
fi
[[ "$observed" == *'Changing a collation definition needs a migration action'* ]]
test "$(dbadmin ddl export protocol_catalog_objects protocol_catalog_source)" = "$catalog_unaltered"
collation_drop='{"schemas":{"protocol_catalog_objects":{"tables":{},"objects":{}}},"filters":{"explicit":true,"collation":"binary_order"}}'
if observed=$(dbadmin ddl apply - --prune <<<"$collation_drop" 2>&1); then
    echo 'DbAdmin unexpectedly dropped a collation with an out-of-scope dependent domain.' >&2
    exit 1
fi
[[ "$observed" == *'SQLSTATE 2BP01'* ]]
test "$(database -c "SELECT label FROM protocol_catalog_source.items WHERE id = 1")" = kept
echo 'PostgreSQL collations, cross-schema extended statistics, catalog round trips, and guarded removal passed.'

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_aggregate;
CREATE SCHEMA protocol_aggregate_code;
SET search_path TO protocol_aggregate_code;
CREATE FUNCTION add_value(bigint, integer) RETURNS bigint LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS 'SELECT $1 + $2';
CREATE FUNCTION remove_value(bigint, integer) RETURNS bigint LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS 'SELECT $1 - $2';
CREATE FUNCTION scale10(bigint) RETURNS bigint LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS 'SELECT $1 * 10';
CREATE FUNCTION scale2(bigint) RETURNS bigint LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS 'SELECT $1 * 2';
CREATE FUNCTION count_step(bigint) RETURNS bigint LANGUAGE sql IMMUTABLE STRICT AS 'SELECT $1 + 1';
CREATE FUNCTION collect_step(integer[], integer) RETURNS integer[] LANGUAGE sql IMMUTABLE AS 'SELECT array_append($1, $2)';
CREATE FUNCTION pick_final(integer[], integer) RETURNS integer LANGUAGE sql IMMUTABLE AS
    'SELECT (array_agg(item ORDER BY item))[$2] FROM unnest($1) AS item';
CREATE FUNCTION rank_final(integer[], integer, integer) RETURNS bigint LANGUAGE sql IMMUTABLE AS
    'SELECT 1 + count(*) FROM unnest($1) AS item WHERE item < $2';
CREATE FUNCTION text_list(text, VARIADIC text[]) RETURNS text LANGUAGE sql IMMUTABLE AS
    'SELECT $1 || array_to_string($2, '','')';
CREATE FUNCTION row_number_copy() RETURNS bigint LANGUAGE internal WINDOW STABLE STRICT AS 'window_row_number';
CREATE AGGREGATE protocol_aggregate.window_total(value integer) (
    SFUNC = add_value, STYPE = bigint, SSPACE = 8, INITCOND = '0',
    FINALFUNC = scale10, COMBINEFUNC = pg_catalog.int8pl, PARALLEL = SAFE,
    MSFUNC = add_value, MINVFUNC = remove_value, MSTYPE = bigint, MSSPACE = 16,
    MINITCOND = '0', MFINALFUNC = scale10
);
CREATE AGGREGATE protocol_aggregate.count_rows(*) (
    SFUNC = count_step, STYPE = bigint, INITCOND = '0'
);
CREATE AGGREGATE protocol_aggregate.pick_at(rank_index integer ORDER BY value integer) (
    SFUNC = collect_step, STYPE = integer[], INITCOND = '{}',
    FINALFUNC = pick_final, FINALFUNC_MODIFY = READ_ONLY
);
CREATE AGGREGATE protocol_aggregate.rank_of(needle integer ORDER BY value integer) (
    SFUNC = collect_step, STYPE = integer[], INITCOND = '{}',
    FINALFUNC = rank_final, FINALFUNC_EXTRA, HYPOTHETICAL
);
CREATE AGGREGATE protocol_aggregate.concat_all(VARIADIC value text[]) (
    SFUNC = text_list, STYPE = text, INITCOND = ''
);
CREATE AGGREGATE protocol_aggregate.smallest(value integer) (
    SFUNC = pg_catalog.int4smaller, STYPE = integer, SORTOP = OPERATOR(pg_catalog.<), PARALLEL = SAFE
);
CREATE ROLE protocol_agg_owner NOLOGIN;
CREATE ROLE protocol_agg_delegate NOLOGIN;
CREATE ROLE protocol_agg_reader NOLOGIN;
CREATE ROLE protocol_agg_unexpected NOLOGIN;
ALTER AGGREGATE protocol_aggregate.pick_at(integer ORDER BY integer) OWNER TO protocol_agg_owner;
COMMENT ON AGGREGATE protocol_aggregate.pick_at(integer ORDER BY integer) IS 'Synthetic ordered aggregate';
GRANT USAGE ON SCHEMA protocol_aggregate TO protocol_agg_owner, protocol_agg_delegate, protocol_agg_reader;
SET ROLE protocol_agg_owner;
REVOKE EXECUTE ON FUNCTION protocol_aggregate.pick_at(integer, integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION protocol_aggregate.pick_at(integer, integer) TO protocol_agg_delegate WITH GRANT OPTION;
SET ROLE protocol_agg_delegate;
GRANT EXECUTE ON FUNCTION protocol_aggregate.pick_at(integer, integer) TO protocol_agg_reader;
RESET ROLE;
CREATE TABLE protocol_aggregate.items (id integer PRIMARY KEY, value integer);
INSERT INTO protocol_aggregate.items VALUES (1, 2), (2, 5), (3, 7);
CREATE FUNCTION protocol_aggregate.report() RETURNS bigint LANGUAGE sql STABLE
    RETURN (SELECT protocol_aggregate.window_total(value) FROM protocol_aggregate.items);
CREATE VIEW protocol_aggregate.summary AS
    SELECT protocol_aggregate.pick_at(2) WITHIN GROUP (ORDER BY value) AS picked,
           protocol_aggregate.rank_of(3) WITHIN GROUP (ORDER BY value) AS rank,
           protocol_aggregate.count_rows(*) AS total,
           protocol_aggregate.smallest(value) AS smallest
    FROM protocol_aggregate.items;
SQL
aggregate_ddl=$(dbadmin ddl export protocol_aggregate protocol_aggregate_code)
[[ "$aggregate_ddl" == *'"kind": "aggregate"'* && "$aggregate_ddl" == *'"identity_arguments": "*"'* ]]
[[ "$aggregate_ddl" == *'ORDER BY value integer'* && "$aggregate_ddl" == *'VARIADIC value text[]'* ]]
aggregate_filtered=$(dbadmin ddl export protocol_aggregate --filters - <<'JSON'
{"explicit":true,"aggregate":"protocol_aggregate.pick_at(integer, integer)"}
JSON
)
[[ "$aggregate_filtered" == *'"name": "pick_at"'* && "$aggregate_filtered" != *'"name": "rank_of"'* ]]
[[ "$(dbadmin ddl apply - <<<"$aggregate_filtered")" == *'"steps": []'* ]]
aggregate_backup=$(dbadmin backup save protocol_aggregate protocol_aggregate_code)
database -c 'DROP SCHEMA protocol_aggregate, protocol_aggregate_code CASCADE' >/dev/null 2>&1
dbadmin ddl apply - <<<"$aggregate_ddl" >/dev/null
test "$(dbadmin ddl export protocol_aggregate protocol_aggregate_code)" = "$aggregate_ddl"
database -c 'DROP SCHEMA protocol_aggregate, protocol_aggregate_code CASCADE' >/dev/null 2>&1
database <<'SQL' >/dev/null
CREATE SCHEMA protocol_aggregate;
ALTER DEFAULT PRIVILEGES IN SCHEMA protocol_aggregate GRANT EXECUTE ON FUNCTIONS TO protocol_agg_unexpected;
SQL
dbadmin backup restore - <<<"$aggregate_backup" >/dev/null
test "$(dbadmin ddl export protocol_aggregate protocol_aggregate_code)" = "$aggregate_ddl"
test "$(database -c 'SELECT picked, rank, total, smallest FROM protocol_aggregate.summary')" = '5|2|3|2'
test "$(database -c 'SELECT protocol_aggregate.report()')" = 140
test "$(database -c "
    SELECT protocol_aggregate.window_total(value) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW)
    FROM protocol_aggregate.items ORDER BY id")" = $'20\n70\n120'
test "$(database -c "SELECT protocol_aggregate.concat_all(x,y) FROM (VALUES ('a','b')) AS t(x,y)")" = 'a,b'
test "$(database -c '
    SELECT protocol_aggregate_code.row_number_copy() OVER (ORDER BY value DESC)
    FROM protocol_aggregate.items ORDER BY value DESC')" = $'1\n2\n3'
test "$(database -c "
    SELECT has_function_privilege('protocol_agg_reader', 'protocol_aggregate.pick_at(integer,integer)', 'EXECUTE')
       AND has_function_privilege('protocol_agg_delegate', 'protocol_aggregate.pick_at(integer,integer)', 'EXECUTE WITH GRANT OPTION')
       AND NOT has_function_privilege('protocol_agg_unexpected', 'protocol_aggregate.pick_at(integer,integer)', 'EXECUTE')")" = t
test "$(database -c 'SET ROLE protocol_agg_reader; SELECT protocol_aggregate.pick_at(2) WITHIN GROUP (ORDER BY item) FROM (VALUES (7), (2), (5)) t(item);' | tail -1)" = 5

database <<'SQL' >/dev/null
CREATE OR REPLACE AGGREGATE protocol_aggregate.window_total(value integer) (
    SFUNC = protocol_aggregate_code.add_value, STYPE = bigint, SSPACE = 8, INITCOND = '0',
    FINALFUNC = protocol_aggregate_code.scale2, COMBINEFUNC = pg_catalog.int8pl, PARALLEL = SAFE,
    MSFUNC = protocol_aggregate_code.add_value, MINVFUNC = protocol_aggregate_code.remove_value,
    MSTYPE = bigint, MSSPACE = 16, MINITCOND = '0', MFINALFUNC = protocol_aggregate_code.scale2
);
ALTER AGGREGATE protocol_aggregate.pick_at(integer ORDER BY integer) RENAME TO choose_at;
SQL
aggregate_updated=$(dbadmin ddl export protocol_aggregate protocol_aggregate_code)
database -c 'ALTER AGGREGATE protocol_aggregate.choose_at(integer ORDER BY integer) RENAME TO pick_at' >/dev/null
dbadmin ddl apply - <<<"$aggregate_ddl" >/dev/null
aggregate_oid=$(database -c "SELECT 'protocol_aggregate.pick_at(integer,integer)'::regprocedure::oid")
aggregate_updated="${aggregate_updated%\}}, \"renames\":[{
  \"kind\":\"object\",\"object_kind\":\"aggregate\",\"schema\":\"protocol_aggregate\",
  \"identity_arguments\":\"rank_index integer ORDER BY value integer\",\"from\":\"pick_at\",\"to\":\"choose_at\"
}]}"
dbadmin ddl apply - <<<"$aggregate_updated" >/dev/null
test "$(database -c "SELECT 'protocol_aggregate.choose_at(integer,integer)'::regprocedure::oid")" = "$aggregate_oid"
test "$(database -c 'SELECT protocol_aggregate.report()')" = 28
test "$(database -c 'SELECT picked FROM protocol_aggregate.summary')" = 5
[[ "$(dbadmin ddl apply - <<<"$aggregate_updated")" == *'"steps": []'* ]]
aggregate_drop='{"schemas":{"protocol_aggregate":{"tables":{},"objects":{}}},"filters":{"explicit":true,"aggregate":"choose_at"}}'
if observed=$(dbadmin ddl apply - --prune <<<"$aggregate_drop" 2>&1); then
    echo 'DbAdmin unexpectedly dropped an aggregate still used by a view.' >&2
    exit 1
fi
[[ "$observed" == *'SQLSTATE 2BP01'* ]]
test "$(database -c 'SELECT picked FROM protocol_aggregate.summary')" = 5
echo 'PostgreSQL aggregate and window snapshots, moving and ordered states, delegated privileges, and dependency preservation passed.'

database <<'SQL' >/dev/null
CREATE ROLE protocol_namespace_owner NOLOGIN;
CREATE ROLE protocol_namespace_successor NOLOGIN;
CREATE ROLE protocol_namespace_delegate NOLOGIN;
CREATE ROLE protocol_namespace_reader NOLOGIN;
CREATE ROLE protocol_namespace_unrelated NOLOGIN;
CREATE SCHEMA protocol_namespace AUTHORIZATION protocol_namespace_owner;
COMMENT ON SCHEMA protocol_namespace IS 'Synthetic namespace';
SET ROLE protocol_namespace_owner;
GRANT USAGE ON SCHEMA protocol_namespace TO PUBLIC;
GRANT USAGE ON SCHEMA protocol_namespace TO protocol_namespace_delegate WITH GRANT OPTION;
SET ROLE protocol_namespace_delegate;
GRANT USAGE ON SCHEMA protocol_namespace TO protocol_namespace_reader;
RESET ROLE;
CREATE TABLE protocol_namespace.items (id integer PRIMARY KEY, label text);
CREATE TABLE protocol_namespace.acl_audit (phase text PRIMARY KEY, can_create boolean);
INSERT INTO protocol_namespace.items VALUES (7, 'retained');
CREATE SEQUENCE protocol_namespace.refresh_ticket START WITH 10;
CREATE MATERIALIZED VIEW protocol_namespace.ticket AS SELECT nextval('protocol_namespace.refresh_ticket') AS ticket;
SELECT nextval('protocol_namespace.refresh_ticket');
ALTER DEFAULT PRIVILEGES FOR ROLE protocol_namespace_owner IN SCHEMA protocol_namespace
    GRANT SELECT ON TABLES TO protocol_namespace_reader;
ALTER DEFAULT PRIVILEGES FOR ROLE protocol_namespace_owner IN SCHEMA protocol_namespace
    GRANT USAGE ON SEQUENCES TO protocol_namespace_reader;
SQL
schema_baseline=$(dbadmin ddl export protocol_namespace)
[[ "$schema_baseline" == *'"owner": "protocol_namespace_owner"'* && "$schema_baseline" == *'"privilege": "usage"'* ]]
schema_table_only=$(dbadmin ddl export protocol_namespace --filters - <<'JSON'
{"explicit":true,"table":"items","table_dependencies":true}
JSON
)
[[ "$schema_table_only" != *'"access": {'* ]]
[[ "$schema_table_only" != *'"default_privileges"'* ]]
schema_backup=$(dbadmin backup save protocol_namespace)
database -c 'DROP SCHEMA protocol_namespace CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$schema_backup" >/dev/null
test "$(dbadmin ddl export protocol_namespace)" = "$schema_baseline"
test "$(database -c 'SELECT id, label FROM protocol_namespace.items')" = '7|retained'
test "$(database -c 'SELECT last_value FROM protocol_namespace.refresh_ticket')" = 11
test "$(database -c "SELECT has_schema_privilege('protocol_namespace_reader', 'protocol_namespace', 'USAGE')")" = t
database <<'SQL' >/dev/null
SET ROLE protocol_namespace_owner;
CREATE TABLE protocol_namespace.future_rows (id integer);
CREATE SEQUENCE protocol_namespace.future_seq;
RESET ROLE;
SQL
test "$(database -c "
    SELECT has_table_privilege('protocol_namespace_reader', 'protocol_namespace.future_rows', 'SELECT')
       AND has_sequence_privilege('protocol_namespace_reader', 'protocol_namespace.future_seq', 'USAGE')
       AND NOT has_table_privilege('protocol_namespace_reader', 'protocol_namespace.items', 'SELECT')")" = t
database -c 'DROP TABLE protocol_namespace.future_rows; DROP SEQUENCE protocol_namespace.future_seq' >/dev/null

database <<'SQL' >/dev/null
REVOKE USAGE ON SCHEMA protocol_namespace FROM PUBLIC;
GRANT CREATE ON SCHEMA protocol_namespace TO protocol_namespace_reader;
ALTER SCHEMA protocol_namespace OWNER TO protocol_namespace_successor;
COMMENT ON SCHEMA protocol_namespace IS 'Updated synthetic namespace';
ALTER DEFAULT PRIVILEGES FOR ROLE protocol_namespace_owner IN SCHEMA protocol_namespace
    REVOKE SELECT ON TABLES FROM protocol_namespace_reader;
SQL
schema_target=$(dbadmin ddl export protocol_namespace)
[[ "$(dbadmin ddl apply - <<<"$schema_table_only")" == *'"steps": []'* ]]
test "$(dbadmin ddl export protocol_namespace)" = "$schema_target"
dbadmin ddl apply - <<<"$schema_baseline" >/dev/null
test "$(dbadmin ddl export protocol_namespace)" = "$schema_baseline"
schema_target="${schema_target%\}}, \"migrations\":[{
  \"name\":\"observe-schema-access\",\"schema\":\"protocol_namespace\",
  \"when\":{\"change\":\"change-schema-access\"},
  \"before\":[\"INSERT INTO acl_audit VALUES ('before', has_schema_privilege('protocol_namespace_reader','protocol_namespace','CREATE'))\"],
  \"after\":[\"INSERT INTO acl_audit VALUES ('after', has_schema_privilege('protocol_namespace_reader','protocol_namespace','CREATE'))\"]
}]}"
dbadmin ddl apply - <<<"$schema_target" >/dev/null
[[ "$(dbadmin ddl apply - <<<"$schema_target")" == *'"steps": []'* ]]
test "$(database -c 'SELECT phase, can_create FROM protocol_namespace.acl_audit ORDER BY phase DESC')" = $'before|f\nafter|t'
test "$(database -c "
    SELECT pg_get_userbyid(nspowner) || '|' || obj_description(oid, 'pg_namespace')
    FROM pg_namespace WHERE nspname = 'protocol_namespace'")" = 'protocol_namespace_successor|Updated synthetic namespace'
test "$(database -c "
    SELECT NOT has_schema_privilege('protocol_namespace_unrelated', 'protocol_namespace', 'USAGE')
       AND has_schema_privilege('protocol_namespace_reader', 'protocol_namespace', 'USAGE')
       AND has_schema_privilege('protocol_namespace_reader', 'protocol_namespace', 'CREATE')")" = t

wrong_schema_grant='{"schemas":{"protocol_acl_refused":{"tables":{},"objects":{},"access":{
  "owner":"rust_test","grants":[
    {"grantor":"rust_test","grantee":"protocol_namespace_delegate","grantable":true,"privilege":"usage"},
    {"grantor":"protocol_namespace_delegate","grantee":"protocol_namespace_reader","grantable":false,"privilege":"create"}
  ]}}}}'
if observed=$(dbadmin ddl apply - <<<"$wrong_schema_grant" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a delegation of a different schema privilege.' >&2
    exit 1
fi
[[ "$observed" == *'Invalid privileges for schema'* ]]
test "$(database -c "SELECT to_regnamespace('protocol_acl_refused') IS NULL")" = t
missing_schema_role='{"schemas":{"protocol_acl_refused":{"tables":{},"objects":{},"access":{
  "owner":"rust_test","grants":[
    {"grantor":"rust_test","grantee":"protocol_namespace_nonexistent","grantable":false,"privilege":"usage"}
  ]}}}}'
if observed=$(dbadmin ddl apply - <<<"$missing_schema_role" 2>&1); then
    echo 'DbAdmin unexpectedly applied schema privileges referencing a missing role.' >&2
    exit 1
fi
[[ "$observed" == *'SQLSTATE 42704'* ]]
test "$(database -c "SELECT to_regnamespace('protocol_acl_refused') IS NULL")" = t
echo 'PostgreSQL schema owners, comments, delegated privileges, scoped filters, migration hooks, and rollback passed.'

database <<'SQL' >/dev/null
CREATE ROLE relation_owner NOLOGIN;
CREATE ROLE relation_delegate NOLOGIN;
CREATE ROLE relation_column_delegate NOLOGIN;
CREATE ROLE relation_reader NOLOGIN;
CREATE ROLE relation_stale_grantor NOLOGIN;
CREATE ROLE relation_stale_reader NOLOGIN;
CREATE SCHEMA protocol_relation_acl AUTHORIZATION relation_owner;
GRANT USAGE ON SCHEMA protocol_relation_acl TO relation_delegate, relation_column_delegate,
    relation_reader, relation_stale_grantor, relation_stale_reader;
CREATE TABLE protocol_relation_acl.items (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    ticket serial,
    payload text,
    secret text
);
INSERT INTO protocol_relation_acl.items (payload, secret) VALUES ('visible', 'restricted');
CREATE VIEW protocol_relation_acl.projection AS SELECT payload, secret FROM protocol_relation_acl.items;
CREATE MATERIALIZED VIEW protocol_relation_acl.summary AS SELECT count(*) AS total FROM protocol_relation_acl.items;
CREATE SEQUENCE protocol_relation_acl.standalone START 50;
CREATE TABLE protocol_relation_acl.audit (phase text PRIMARY KEY, stale_access boolean);
ALTER TABLE protocol_relation_acl.items OWNER TO relation_owner;
ALTER VIEW protocol_relation_acl.projection OWNER TO relation_owner;
ALTER MATERIALIZED VIEW protocol_relation_acl.summary OWNER TO relation_owner;
ALTER SEQUENCE protocol_relation_acl.standalone OWNER TO relation_owner;
GRANT SELECT ON TABLE protocol_relation_acl.items TO relation_delegate WITH GRANT OPTION;
GRANT UPDATE (payload) ON TABLE protocol_relation_acl.items TO relation_column_delegate WITH GRANT OPTION;
GRANT SELECT ON TABLE protocol_relation_acl.projection TO relation_delegate WITH GRANT OPTION;
GRANT SELECT ON TABLE protocol_relation_acl.summary TO PUBLIC;
GRANT USAGE ON SEQUENCE protocol_relation_acl.items_id_seq TO relation_delegate WITH GRANT OPTION;
GRANT SELECT ON SEQUENCE protocol_relation_acl.items_ticket_seq TO relation_reader;
GRANT UPDATE ON SEQUENCE protocol_relation_acl.standalone TO relation_reader;
SET ROLE relation_delegate;
GRANT SELECT (payload) ON TABLE protocol_relation_acl.items TO relation_reader;
GRANT SELECT (payload) ON TABLE protocol_relation_acl.projection TO relation_reader;
GRANT USAGE ON SEQUENCE protocol_relation_acl.items_id_seq TO relation_reader;
RESET ROLE;
SET ROLE relation_column_delegate;
GRANT UPDATE (payload) ON TABLE protocol_relation_acl.items TO relation_reader;
RESET ROLE;
SQL
relation_acl=$(dbadmin ddl export protocol_relation_acl)
[[ "$relation_acl" == *'"relation_access"'*'"items_id_seq": {'* &&
   "$relation_acl" == *'"grantor": "relation_delegate"'* && "$relation_acl" == *'"grantor": "relation_column_delegate"'* ]]
table_acl_only=$(dbadmin ddl export protocol_relation_acl --filters - <<<'{"explicit":true,"table":"items"}')
[[ "$table_acl_only" == *'"items_id_seq": {'* && "$table_acl_only" != *'"projection": {'* &&
   "$table_acl_only" != *'"standalone": {'* ]]
relation_archive=$(dbadmin backup save protocol_relation_acl)
database -c 'DROP SCHEMA protocol_relation_acl CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$relation_archive" >/dev/null
test "$(dbadmin ddl export protocol_relation_acl)" = "$relation_acl"
test "$(database -c "SELECT pg_get_userbyid(relowner) FROM pg_class WHERE oid = 'protocol_relation_acl.items_id_seq'::regclass")" = relation_owner
test "$(database -c 'SELECT id, ticket, payload, secret FROM protocol_relation_acl.items')" = '1|1|visible|restricted'
test "$(database -c "SELECT has_column_privilege('relation_reader','protocol_relation_acl.items','payload','SELECT'),
    has_column_privilege('relation_reader','protocol_relation_acl.items','secret','SELECT'),
    has_column_privilege('relation_reader','protocol_relation_acl.items','payload','UPDATE'),
    has_column_privilege('relation_reader','protocol_relation_acl.projection','payload','SELECT'),
    has_table_privilege('public','protocol_relation_acl.summary','SELECT'),
    has_sequence_privilege('relation_reader','protocol_relation_acl.items_id_seq','USAGE'),
    has_sequence_privilege('relation_reader','protocol_relation_acl.items_ticket_seq','SELECT'),
    has_sequence_privilege('relation_reader','protocol_relation_acl.standalone','UPDATE')")" = 't|f|t|t|t|t|t|t'

database <<'SQL' >/dev/null
GRANT SELECT ON TABLE protocol_relation_acl.items TO relation_stale_grantor WITH GRANT OPTION;
SET ROLE relation_stale_grantor;
GRANT SELECT (payload) ON TABLE protocol_relation_acl.items TO relation_stale_reader;
RESET ROLE;
REVOKE SELECT ON TABLE protocol_relation_acl.items FROM relation_stale_grantor CASCADE;
SQL
test "$(database -c "SELECT has_column_privilege('relation_stale_reader','protocol_relation_acl.items','payload','SELECT')")" = t
relation_hooks=$(cat <<'JSON'
[{"name":"observe-relation-access","schema":"protocol_relation_acl",
  "when":{"change":"change-relation-access","name":"items"},
  "before":["INSERT INTO audit VALUES ('before', has_column_privilege('relation_stale_reader','items','payload','SELECT'))"],
  "after":["INSERT INTO audit VALUES ('after', has_column_privilege('relation_stale_reader','items','payload','SELECT'))"]}]
JSON
)
relation_target="${relation_acl%\}}, \"migrations\": $relation_hooks}"
relation_old_grantee='"grantee": "relation_reader"'
relation_missing_grantee='"grantee": "relation_missing"'
invalid_relation_access="${relation_target//"$relation_old_grantee"/"$relation_missing_grantee"}"
[[ "$invalid_relation_access" != "$relation_target" ]]
if relation_error=$(dbadmin ddl apply - <<<"$invalid_relation_access" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a missing relation grant recipient.' >&2
    exit 1
fi
[[ "$relation_error" == *'SQLSTATE 42704'* ]]
test "$(database -c 'SELECT count(*) FROM protocol_relation_acl.audit')" = 0
test "$(database -c "SELECT has_column_privilege('relation_stale_reader','protocol_relation_acl.items','payload','SELECT')")" = t
dbadmin ddl apply - <<<"$relation_target" >/dev/null
test "$(database -c 'SELECT phase, stale_access FROM protocol_relation_acl.audit ORDER BY phase DESC')" = $'before|t\nafter|f'
test "$(dbadmin ddl export protocol_relation_acl)" = "$relation_acl"
[[ "$(dbadmin ddl apply - <<<"$relation_target")" == *'"steps": []'* ]]
echo 'PostgreSQL relation owners, column delegations, view and sequence grants, scoped export and backup restoration passed.'

database <<'SQL' >/dev/null
CREATE ROLE routine_owner NOLOGIN;
CREATE ROLE routine_delegate NOLOGIN;
CREATE ROLE routine_reader NOLOGIN;
CREATE ROLE routine_denied NOLOGIN;
CREATE SCHEMA protocol_routines AUTHORIZATION routine_owner;
GRANT USAGE ON SCHEMA protocol_routines TO routine_delegate, routine_reader, routine_denied;
SET search_path = protocol_routines;
CREATE TYPE "token,list" AS ENUM ('ok');
CREATE TABLE audit (phase text PRIMARY KEY, can_execute boolean);
CREATE FUNCTION resolved(integer) RETURNS text LANGUAGE sql SECURITY DEFINER
    SET search_path = pg_catalog AS 'SELECT current_user::text';
CREATE FUNCTION resolved(text) RETURNS text LANGUAGE sql AS 'SELECT $1';
CREATE FUNCTION row_copy() RETURNS bigint LANGUAGE internal WINDOW STABLE STRICT AS 'window_row_number';
CREATE PROCEDURE exchange(IN input "token,list", OUT result integer) LANGUAGE sql AS 'SELECT 1';
CREATE PROCEDURE exchange(IN input "token,list", INOUT reading integer)
    LANGUAGE sql AS 'SELECT reading + 1';
ALTER FUNCTION resolved(integer) OWNER TO routine_owner;
ALTER FUNCTION row_copy() OWNER TO routine_owner;
ALTER PROCEDURE exchange(IN "token,list", IN integer) OWNER TO routine_owner;
COMMENT ON FUNCTION resolved(integer) IS 'Synthetic security definer';
COMMENT ON PROCEDURE exchange(IN "token,list", IN integer) IS 'Synthetic inout procedure';
SET ROLE routine_owner;
REVOKE EXECUTE ON FUNCTION resolved(integer), row_copy() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION resolved(integer) TO routine_delegate WITH GRANT OPTION;
GRANT EXECUTE ON FUNCTION row_copy() TO routine_reader;
REVOKE EXECUTE ON PROCEDURE exchange(IN "token,list", IN integer) FROM PUBLIC;
GRANT EXECUTE ON PROCEDURE exchange(IN "token,list", IN integer) TO routine_delegate WITH GRANT OPTION;
SET ROLE routine_delegate;
GRANT EXECUTE ON FUNCTION resolved(integer) TO routine_reader;
GRANT EXECUTE ON PROCEDURE exchange(IN "token,list", IN integer) TO routine_reader;
RESET ROLE;
SQL
routine_ddl=$(dbadmin ddl export protocol_routines)
routine_archive=$(dbadmin backup save protocol_routines)
routine_filter='{"explicit":true,"function":"protocol_routines.resolved(integer)"}'
routine_scope=$(dbadmin ddl export protocol_routines --filters - <<<"$routine_filter")
[[ "$routine_scope" == *'"routine_access"'*'"grantor": "routine_delegate"'* &&
   "$routine_scope" != *'resolved(text)'* && "$routine_scope" != *'exchange('* && "$routine_scope" != *'row_copy'* ]]
database -c 'DROP SCHEMA protocol_routines CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$routine_archive" >/dev/null
test "$(dbadmin ddl export protocol_routines)" = "$routine_ddl"
test "$(database -q -c "SET ROLE routine_reader; SELECT protocol_routines.resolved(1)")" = routine_owner
test "$(database -q -c "SET ROLE routine_reader; SELECT protocol_routines.row_copy() OVER () FROM generate_series(1, 2)")" = $'1\n2'
test "$(database -q -c "SET ROLE routine_reader; CALL protocol_routines.exchange(input => 'ok', reading => 2)")" = 3
if routine_denial=$(database -q -c 'SET ROLE routine_denied; SELECT protocol_routines.resolved(1)' 2>&1); then
    echo 'DbAdmin unexpectedly opened the private overload.' >&2
    exit 1
fi
[[ "$routine_denial" == *'permission denied for function resolved'* ]]
test "$(database -q -c "SET ROLE routine_denied; SELECT protocol_routines.resolved('public'::text)")" = public
test "$(database -c "SELECT pg_get_userbyid(p.proowner), obj_description(p.oid, 'pg_proc')
    FROM pg_proc p WHERE p.oid = 'protocol_routines.exchange(protocol_routines.\"token,list\", integer)'::regprocedure")" = \
    'routine_owner|Synthetic inout procedure'

database <<'SQL' >/dev/null
REVOKE EXECUTE ON FUNCTION protocol_routines.resolved(integer) FROM routine_delegate CASCADE;
REVOKE EXECUTE ON FUNCTION protocol_routines.resolved(text) FROM PUBLIC;
ALTER FUNCTION protocol_routines.resolved(integer) OWNER TO rust_test;
COMMENT ON FUNCTION protocol_routines.resolved(integer) IS 'Changed comment';
SQL
routine_hooks=$(cat <<'JSON'
[{"name":"observe-routine-access","schema":"protocol_routines",
  "when":{"change":"change-routine-access","object":{"kind":"function","name":"resolved","identity_arguments":"integer"}},
  "before":["INSERT INTO audit VALUES ('before', has_function_privilege('routine_reader','resolved(integer)','EXECUTE'))"],
  "after":["INSERT INTO audit VALUES ('after', has_function_privilege('routine_reader','resolved(integer)','EXECUTE'))"]}]
JSON
)
routine_target="${routine_scope%\}}, \"migrations\": $routine_hooks}"
routine_invalid="${routine_target/\"grantee\": \"routine_reader\"/\"grantee\": \"routine_missing\"}"
[[ "$routine_invalid" != "$routine_target" ]]
if routine_failure=$(dbadmin ddl apply - <<<"$routine_invalid" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a missing routine grant recipient.' >&2
    exit 1
fi
[[ "$routine_failure" == *'SQLSTATE 42704'* ]]
test "$(database -c 'SELECT count(*) FROM protocol_routines.audit')" = 0
test "$(database -c "SELECT pg_get_userbyid(proowner), obj_description(oid, 'pg_proc') FROM pg_proc
    WHERE oid = 'protocol_routines.resolved(integer)'::regprocedure")" = 'rust_test|Changed comment'
dbadmin ddl apply - <<<"$routine_target" >/dev/null
test "$(database -c 'SELECT phase, can_execute FROM protocol_routines.audit ORDER BY phase DESC')" = $'before|f\nafter|t'
test "$(dbadmin ddl export protocol_routines --filters - <<<"$routine_filter")" = "$routine_scope"
test "$(database -c "SELECT has_function_privilege('routine_denied', 'protocol_routines.resolved(text)', 'EXECUTE')")" = f
[[ "$(dbadmin ddl apply - <<<"$routine_target")" == *'"steps": []'* ]]

database -c 'SET search_path = protocol_routines; ALTER PROCEDURE exchange(IN "token,list", IN integer) RENAME TO exchange_old' >/dev/null
routine_renamed=$(dbadmin ddl export protocol_routines)
database -c 'SET search_path = protocol_routines; ALTER PROCEDURE exchange_old(IN "token,list", IN integer) RENAME TO exchange' >/dev/null
routine_rename="${routine_renamed%\}}, \"renames\": [
    {\"kind\": \"object\", \"schema\": \"protocol_routines\", \"object_kind\": \"procedure\",
     \"from\": \"exchange\", \"to\": \"exchange_old\", \"identity_arguments\": \"\\\"token,list\\\", integer\"}
]}"
dbadmin ddl apply - <<<"$routine_rename" >/dev/null
test "$(dbadmin ddl export protocol_routines)" = "$routine_renamed"

database -c 'SET search_path = protocol_routines; ALTER PROCEDURE exchange_old(IN "token,list", IN integer) RENAME TO exchange' >/dev/null
database -c 'SET search_path = protocol_routines; DROP PROCEDURE exchange(IN "token,list", IN integer)' >/dev/null
routine_prune=$(dbadmin ddl export protocol_routines)
dbadmin ddl apply - <<<"$routine_ddl" >/dev/null
dbadmin ddl apply - --prune <<<"$routine_prune" >/dev/null
test "$(dbadmin ddl export protocol_routines)" = "$routine_prune"
[[ "$(dbadmin ddl apply - --prune <<<"$routine_prune")" == *'"steps": []'* ]]
echo 'PostgreSQL routine ownership, overload-scoped grants, window invocation, renames, drops, backup restoration, and rollback passed.'

database <<'SQL' >/dev/null
CREATE ROLE protocol_global_creator NOLOGIN;
CREATE SCHEMA protocol_acl_future AUTHORIZATION protocol_global_creator;
SQL
global_defaults='{"schemas":{},"default_privileges":[{"role":"protocol_global_creator","kind":"routines","grants":[
  {"grantor":"protocol_global_creator","grantee":"protocol_global_creator","grantable":false,"privilege":"execute"},
  {"grantor":"protocol_global_creator","grantee":"protocol_namespace_reader","grantable":false,"privilege":"execute"}
]}]}'
dbadmin ddl apply - <<<"$global_defaults" >/dev/null
[[ "$(dbadmin ddl apply - <<<"$global_defaults")" == *'"steps": []'* ]]
full_default_catalogue=$(dbadmin ddl export)
[[ "$full_default_catalogue" == *'"default_privileges": ['* && "$full_default_catalogue" == *'"role": "protocol_global_creator"'* ]]
scoped_default_catalogue=$(dbadmin ddl export protocol_namespace)
[[ "$scoped_default_catalogue" != *'"role": "protocol_global_creator"'* ]]
database <<'SQL' >/dev/null
SET ROLE protocol_global_creator;
CREATE FUNCTION protocol_acl_future.private_call() RETURNS integer LANGUAGE sql IMMUTABLE AS 'SELECT 1';
RESET ROLE;
SQL
test "$(database -c "
    SELECT has_function_privilege('protocol_namespace_reader', 'protocol_acl_future.private_call()', 'EXECUTE')
       AND NOT has_function_privilege('protocol_namespace_unrelated', 'protocol_acl_future.private_call()', 'EXECUTE')")" = t
default_reset='{"schemas":{},"default_privileges":[]}'
dbadmin ddl apply - <<<"$default_reset" >/dev/null
[[ "$(dbadmin ddl apply - <<<"$default_reset")" == *'"steps": []'* ]]
test "$(database -c "SELECT count(*) FROM pg_default_acl WHERE defaclnamespace = 0 AND defaclrole = 'protocol_global_creator'::regrole")" = 0
database <<'SQL' >/dev/null
SET ROLE protocol_global_creator;
CREATE FUNCTION protocol_acl_future.public_call() RETURNS integer LANGUAGE sql IMMUTABLE AS 'SELECT 2';
RESET ROLE;
SQL
test "$(database -c "
    SELECT has_function_privilege('protocol_namespace_unrelated', 'protocol_acl_future.public_call()', 'EXECUTE')
       AND NOT has_function_privilege('protocol_namespace_unrelated', 'protocol_acl_future.private_call()', 'EXECUTE')")" = t
echo 'PostgreSQL schema and database default privileges passed for new objects, snapshot scope, reset, and idempotency.'

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_partitions;
SET search_path TO protocol_partitions;
CREATE TABLE requests (
    id integer, year integer NOT NULL, kind text NOT NULL DEFAULT 'base', PRIMARY KEY (id, year, kind)
) PARTITION BY RANGE (year);
CREATE TABLE a_current PARTITION OF requests FOR VALUES FROM (2026) TO (2027) PARTITION BY LIST (kind);
CREATE TABLE current_general PARTITION OF a_current FOR VALUES IN ('base');
CREATE TABLE part_other PARTITION OF requests DEFAULT;
ALTER TABLE part_other ALTER COLUMN kind SET DEFAULT 'other';
CREATE INDEX request_kind ON requests(kind);
INSERT INTO requests VALUES (1, 2026, 'base'), (2, 2027, 'other');
SQL
partition_ddl=$(dbadmin ddl export protocol_partitions)
partition_backup=$(dbadmin backup save protocol_partitions)
database -c 'DROP SCHEMA protocol_partitions CASCADE' >/dev/null 2>&1
partition_plan=$(dbadmin ddl apply - <<<"$partition_ddl")
[[ "$partition_plan" == *'PARTITION BY RANGE'* && "$partition_plan" == *'PARTITION OF'* ]]
test "$(dbadmin ddl export protocol_partitions)" = "$partition_ddl"
database -c 'DROP SCHEMA protocol_partitions CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$partition_backup" >/dev/null
test "$(database -c 'SELECT id, kind FROM protocol_partitions.requests ORDER BY id')" = $'1|base\n2|other'
test "$(dbadmin ddl export protocol_partitions)" = "$partition_ddl"
root_only='{"schemas":{"protocol_partitions":{"tables":{},"objects":{}}},"filters":{"explicit":true,"table":"requests"}}'
if dbadmin ddl apply - --prune <<<"$root_only"; then
    echo 'DbAdmin unexpectedly removed a partitioned table with detached scope.' >&2
    exit 1
fi
test "$(database -c 'SELECT count(*) FROM protocol_partitions.requests')" = 2
partition_dataset='{"schema":"protocol_partitions","table":"requests","key":["id"],"rows":[{"id":2,"year":2026,"kind":"base"}]}'
test "$(dbadmin dataset apply - <<<"$partition_dataset")" = '{"insert":0,"update":1,"delete":0,"archive":0,"restore":0}'
test "$(database -c 'SELECT id, kind FROM protocol_partitions.current_general ORDER BY id')" = $'1|base\n2|base'
echo 'PostgreSQL partition hierarchies, primary keys, indexes, backups and scope preservation passed.'
source back/tests/dbadmin/incomplete-partition-indexes.sh

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_inherit_a;
CREATE SCHEMA protocol_inherit_z;
CREATE TABLE protocol_inherit_z.first_parent (
    id integer NOT NULL CONSTRAINT positive CHECK (id > 0),
    caption text DEFAULT 'from parent'
);
CREATE TABLE protocol_inherit_z.second_parent (id integer NOT NULL, category text);
CREATE TABLE protocol_inherit_a.child (
    id integer, local_value text,
    CONSTRAINT positive CHECK (id > 0)
) INHERITS (protocol_inherit_z.second_parent, protocol_inherit_z.first_parent);
ALTER TABLE ONLY protocol_inherit_a.child ALTER COLUMN caption SET DEFAULT 'from child';
CREATE TABLE protocol_inherit_a.grandchild (extra text) INHERITS (protocol_inherit_a.child);
CREATE TABLE protocol_inherit_a.detachable (id integer NOT NULL, caption text, CONSTRAINT positive CHECK (id > 0));
INSERT INTO protocol_inherit_z.first_parent (id) VALUES (10);
INSERT INTO protocol_inherit_z.second_parent (id, category) VALUES (11, 'parent');
INSERT INTO protocol_inherit_a.child (id, category, local_value) VALUES (12, 'child', 'local');
INSERT INTO protocol_inherit_a.grandchild (id, category, local_value, extra) VALUES (13, 'grandchild', 'local', 'extra');
INSERT INTO protocol_inherit_a.detachable VALUES (14, 'detachable');
SQL
inheritance_ddl=$(dbadmin ddl export protocol_inherit_a protocol_inherit_z)
inheritance_backup=$(dbadmin backup save protocol_inherit_a protocol_inherit_z)
database -c 'DROP SCHEMA protocol_inherit_a, protocol_inherit_z CASCADE' >/dev/null 2>&1
inheritance_plan=$(dbadmin ddl apply - <<<"$inheritance_ddl")
[[ "$inheritance_plan" == *'INHERITS'* ]]
test "$(dbadmin ddl export protocol_inherit_a protocol_inherit_z)" = "$inheritance_ddl"
[[ "$(dbadmin ddl diff - <<<"$inheritance_ddl")" == *'"steps": []'* ]]
database -c 'DROP SCHEMA protocol_inherit_a, protocol_inherit_z CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$inheritance_backup" >/dev/null
test "$(dbadmin ddl export protocol_inherit_a protocol_inherit_z)" = "$inheritance_ddl"
test "$(database -c 'SELECT id, caption FROM protocol_inherit_z.first_parent ORDER BY id')" = $'10|from parent\n12|from child\n13|from child'
test "$(database -c 'SELECT id FROM ONLY protocol_inherit_a.child')" = 12
test "$(database -c 'SELECT id, extra FROM ONLY protocol_inherit_a.grandchild')" = '13|extra'
test "$(database -c "SELECT attislocal, attinhcount FROM pg_attribute WHERE attrelid = 'protocol_inherit_a.child'::regclass AND attname = 'id'")" = 't|2'
test "$(database -c "SELECT conislocal, coninhcount FROM pg_constraint WHERE conrelid = 'protocol_inherit_a.child'::regclass AND conname = 'positive'")" = 't|1'

database -c "ALTER TABLE protocol_inherit_z.first_parent ADD COLUMN audit_tag text DEFAULT 'kept'" >/dev/null
expanded_inheritance=$(dbadmin ddl export protocol_inherit_a protocol_inherit_z)
excluded_children=$(dbadmin ddl export protocol_inherit_z)
database -c 'ALTER TABLE protocol_inherit_z.first_parent DROP COLUMN audit_tag' >/dev/null
if inheritance_refusal=$(dbadmin ddl apply - <<<"$excluded_children" 2>&1); then
    echo 'DbAdmin unexpectedly changed an inherited table outside the DDL scope.' >&2
    exit 1
fi
[[ "$inheritance_refusal" == *'Inherited table'*'outside the DDL scope'* ]]
test "$(dbadmin ddl export protocol_inherit_a protocol_inherit_z)" = "$inheritance_ddl"
dbadmin ddl apply - <<<"$expanded_inheritance" >/dev/null
test "$(database -c 'SELECT id, audit_tag FROM protocol_inherit_z.first_parent ORDER BY id')" = $'10|kept\n12|kept\n13|kept'
[[ "$(dbadmin ddl apply - <<<"$expanded_inheritance")" == *'"steps": []'* ]]

database -c 'ALTER TABLE protocol_inherit_a.detachable ADD COLUMN audit_tag text' >/dev/null
detached=$(dbadmin ddl export protocol_inherit_a)
database -c 'ALTER TABLE protocol_inherit_a.detachable INHERIT protocol_inherit_z.first_parent' >/dev/null
attached=$(dbadmin ddl export protocol_inherit_a)
database -c 'ALTER TABLE protocol_inherit_a.detachable NO INHERIT protocol_inherit_z.first_parent' >/dev/null
dbadmin ddl apply - <<<"$attached" >/dev/null
test "$(database -c 'SELECT id FROM protocol_inherit_z.first_parent ORDER BY id')" = $'10\n12\n13\n14'
if dbadmin ddl apply - <<<"$detached"; then
    echo 'DbAdmin unexpectedly detached an inherited table without authorization.' >&2
    exit 1
fi
dbadmin ddl apply - --prune <<<"$detached" >/dev/null
test "$(database -c 'SELECT id, caption FROM ONLY protocol_inherit_a.detachable')" = '14|detachable'
test "$(database -c 'SELECT id FROM protocol_inherit_z.first_parent ORDER BY id')" = $'10\n12\n13'
[[ "$(dbadmin ddl apply - --prune <<<"$detached")" == *'"steps": []'* ]]

database <<'SQL' >/dev/null
INSERT INTO protocol_inherit_z.first_parent (id, caption) VALUES (19, 'root extra');
INSERT INTO protocol_inherit_a.child (id, caption) VALUES (10, 'child duplicate'), (19, 'child extra');
SQL
parent_dataset=$(dbadmin dataset export protocol_inherit_z first_parent id)
[[ "$parent_dataset" == *'root extra'* && "$parent_dataset" != *'child duplicate'* && "$parent_dataset" != *'child extra'* ]]
local_merge='{"schema":"protocol_inherit_z","table":"first_parent","key":["id"],
    "rows":[{"id":10,"caption":"updated at root"},{"id":15,"caption":"added at root"}],"removal":"delete"}'
expected_local_merge='{"insert":1,"update":1,"delete":1,"archive":0,"restore":0}'
test "$(dbadmin dataset diff - <<<"$local_merge")" = "$expected_local_merge"
test "$(dbadmin dataset apply - <<<"$local_merge")" = "$expected_local_merge"
test "$(database -c 'SELECT id, caption FROM ONLY protocol_inherit_z.first_parent ORDER BY id')" = $'10|updated at root\n15|added at root'
test "$(database -c 'SELECT id, caption FROM ONLY protocol_inherit_a.child ORDER BY id')" = $'10|child duplicate\n12|from child\n19|child extra'
test "$(dbadmin dataset apply - <<<"$local_merge")" = '{"insert":0,"update":0,"delete":0,"archive":0,"restore":0}'
echo 'PostgreSQL table inheritance, merged declarations, local row backups, scoped changes, and dataset isolation passed.'

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_publish;
CREATE SCHEMA protocol_publish_else;
CREATE TABLE protocol_publish.events (id integer NOT NULL, message text NOT NULL, private_note text);
CREATE UNIQUE INDEX events_replica ON protocol_publish.events (id);
ALTER TABLE protocol_publish.events REPLICA IDENTITY USING INDEX events_replica;
CREATE TABLE protocol_publish.ledger (id integer PRIMARY KEY, message text NOT NULL, private_note text) PARTITION BY RANGE (id);
CREATE TABLE protocol_publish.ledger_slice PARTITION OF protocol_publish.ledger DEFAULT;
CREATE TABLE protocol_publish_else.audit (id integer);
CREATE PUBLICATION protocol_delivery_old
    FOR TABLE protocol_publish.events (id, message) WHERE (id > 100),
              protocol_publish.ledger (id, message) WHERE (id > 100)
    WITH (publish = 'insert, update, delete', publish_via_partition_root = true);
COMMENT ON PUBLICATION protocol_delivery_old IS 'Synthetic publication';
CREATE ROLE protocol_publication_owner NOLOGIN;
ALTER PUBLICATION protocol_delivery_old OWNER TO protocol_publication_owner;
CREATE PUBLICATION protocol_mixed
    FOR TABLE protocol_publish.events, TABLES IN SCHEMA protocol_publish_else WITH (publish = 'insert');
CREATE PUBLICATION protocol_all FOR ALL TABLES WITH (publish = 'insert');
CREATE PUBLICATION protocol_empty;
CREATE SCHEMA protocol_cross_parent;
CREATE SCHEMA protocol_cross_child;
CREATE TABLE protocol_cross_parent.partitioned (id integer) PARTITION BY RANGE (id);
CREATE TABLE protocol_cross_child.external_slice PARTITION OF protocol_cross_parent.partitioned DEFAULT;
CREATE PUBLICATION protocol_cross_partition FOR TABLE protocol_cross_parent.partitioned WITH (publish = 'insert');
INSERT INTO protocol_publish.events VALUES (110, 'archived', NULL);
SQL
publications=$(dbadmin ddl export --filters - <<'JSON'
{"publication":"protocol%"}
JSON
)
[[ "$publications" == *'"protocol_all": {'* && "$publications" == *'"protocol_empty": {'* ]]
scoped_publication=$(dbadmin ddl export protocol_publish)
[[ "$scoped_publication" == *'"protocol_delivery_old": {'* && "$scoped_publication" == *'events_replica'* ]]
[[ "$scoped_publication" != *'"protocol_all": {'* && "$scoped_publication" != *'"protocol_mixed": {'* ]]
cross_parent=$(dbadmin ddl export protocol_cross_parent)
cross_complete=$(dbadmin ddl export protocol_cross_parent protocol_cross_child)
[[ "$cross_parent" != *'"protocol_cross_partition": {'* && "$cross_complete" == *'"protocol_cross_partition": {'* ]]
publication_filters=$(dbadmin ddl filters - <<<"$scoped_publication")
filtered_publication=$(dbadmin ddl export protocol_publish --filters - <<<"$publication_filters")
[[ "$filtered_publication" == *'"protocol_delivery_old": {'* && "$filtered_publication" != *'"protocol_mixed": {'* ]]
[[ "$(dbadmin ddl apply - <<<"$filtered_publication")" == *'"steps": []'* ]]

publication_backup=$(dbadmin backup save protocol_publish)
database -c 'DROP SCHEMA protocol_publish CASCADE' >/dev/null 2>&1
database -c 'ALTER PUBLICATION protocol_delivery_old ADD TABLE protocol_publish_else.audit' >/dev/null
if publication_refusal=$(dbadmin backup restore - <<<"$publication_backup" 2>&1); then
    echo 'DbAdmin unexpectedly changed a publication with tables outside the backup.' >&2
    exit 1
fi
[[ "$publication_refusal" == *'memberships outside the backup'* ]]
test "$(database -c "SELECT to_regnamespace('protocol_publish') IS NULL")" = t
database -c 'ALTER PUBLICATION protocol_delivery_old DROP TABLE protocol_publish_else.audit' >/dev/null
dbadmin backup restore - <<<"$publication_backup" >/dev/null
test "$(dbadmin ddl export protocol_publish)" = "$scoped_publication"
test "$(database -c 'SELECT id, message FROM protocol_publish.events')" = '110|archived'
test "$(database -c "SELECT indisreplident FROM pg_index WHERE indexrelid = 'protocol_publish.events_replica'::regclass")" = t

database <<'SQL' >/dev/null
ALTER PUBLICATION protocol_delivery_old SET TABLE
    protocol_publish.events (id, message) WHERE (id > 200),
    protocol_publish.ledger (id, message) WHERE (id > 200);
ALTER PUBLICATION protocol_delivery_old SET (publish = 'insert, update');
ALTER PUBLICATION protocol_delivery_old RENAME TO protocol_delivery;
SQL
publication_target=$(dbadmin ddl export protocol_publish)
publication_target="${publication_target%\}}, \"renames\":[{\"kind\":\"publication\",\"from\":\"protocol_delivery_old\",\"to\":\"protocol_delivery\"}]}"
publication_oid=$(database -c "SELECT oid FROM pg_publication WHERE pubname = 'protocol_delivery'")
database <<'SQL' >/dev/null
ALTER PUBLICATION protocol_delivery RENAME TO protocol_delivery_old;
ALTER PUBLICATION protocol_delivery_old SET TABLE
    protocol_publish.events (id, message) WHERE (id > 100),
    protocol_publish.ledger (id, message) WHERE (id > 100);
ALTER PUBLICATION protocol_delivery_old SET (publish = 'insert, update, delete');
SQL
publication_preview=$(dbadmin ddl diff - <<<"$publication_target")
[[ "$publication_preview" == *'RENAME TO'*'SET TABLE'*'publish'* ]]
dbadmin ddl apply - <<<"$publication_target" >/dev/null
test "$(database -c "SELECT oid FROM pg_publication WHERE pubname = 'protocol_delivery'")" = "$publication_oid"
[[ "$(dbadmin ddl apply - <<<"$publication_target")" == *'"steps": []'* ]]

database <<'SQL' >/dev/null
SELECT pg_create_logical_replication_slot('rust_publication_test', 'pgoutput');
INSERT INTO protocol_publish.events VALUES (150, 'excluded row', 'private payload'), (210, 'published row', 'private payload');
UPDATE protocol_publish.events SET message = 'published update' WHERE id = 210;
INSERT INTO protocol_publish.ledger VALUES (220, 'partition row', 'private payload');
SQL
logical_changes=$(database <<'SQL'
WITH stream AS (
    SELECT data FROM pg_logical_slot_peek_binary_changes(
        'rust_publication_test', NULL, NULL, 'proto_version', '1', 'publication_names', 'protocol_delivery'
    )
), changes AS (
    SELECT data, get_byte(data, 0) AS action,
           CASE WHEN get_byte(data, 0) IN (ascii('I'), ascii('U')) THEN
               (get_byte(data, 1)::bigint << 24) + (get_byte(data, 2) << 16)
               + (get_byte(data, 3) << 8) + get_byte(data, 4)
           END AS relation
    FROM stream
)
SELECT count(*) FILTER (WHERE action = ascii('I')),
       count(*) FILTER (WHERE action = ascii('U')),
       bool_or(position(convert_to('published update', 'UTF8') IN data) > 0),
       bool_or(position(convert_to('private payload', 'UTF8') IN data) > 0),
       bool_or(position(convert_to('excluded row', 'UTF8') IN data) > 0),
       bool_or(relation = 'protocol_publish.ledger'::regclass::oid::bigint),
       bool_or(relation = 'protocol_publish.ledger_slice'::regclass::oid::bigint)
FROM changes;
SQL
)
if [[ "$logical_changes" != '2|1|t|f|f|t|f' ]]; then
    printf 'Unexpected pgoutput summary: %s\n' "$logical_changes" >&2
    exit 1
fi
database -c "SELECT pg_drop_replication_slot('rust_publication_test')" >/dev/null

mixed_publication='{"schemas":{},"publications":{"protocol_mixed":{
    "tables":[{"schema":"protocol_publish","table":"events"}],
    "schemas":["protocol_publish_else"],"publish":["insert"]
}}}'
database -c 'DROP PUBLICATION protocol_mixed' >/dev/null
dbadmin ddl apply - <<<"$mixed_publication" >/dev/null
database -c 'CREATE TABLE protocol_publish_else.future_member (id integer)' >/dev/null
test "$(database -c "SELECT array_agg(tablename ORDER BY tablename)::text FROM pg_publication_tables WHERE pubname = 'protocol_mixed'")" = '{audit,events,future_member}'
[[ "$(dbadmin ddl apply - <<<"$mixed_publication")" == *'"steps": []'* ]]
database -c 'CREATE TABLE protocol_publish_else.hook_result (value text)' >/dev/null
publication_change='{
  "schemas":{"protocol_publish_else":{"tables":{},"objects":{}}},
  "filters":{"explicit":true,"publication":"protocol_mixed"},
  "publications":{"protocol_mixed":{
    "tables":[{"schema":"protocol_publish","table":"events"}],
    "schemas":["protocol_publish_else"],"publish":["insert","truncate"]
  }},
  "migrations":[{
    "name":"observe-publication-transition","schema":"protocol_publish_else",
    "when":{"change":"change-publication","name":"protocol_mixed"},
    "before":["INSERT INTO hook_result SELECT $q$before$q$ WHERE EXISTS (SELECT FROM pg_publication WHERE pubname = $q$protocol_mixed$q$ AND NOT pubtruncate)"],
    "after":["INSERT INTO hook_result SELECT $q$after$q$ WHERE EXISTS (SELECT FROM pg_publication WHERE pubname = $q$protocol_mixed$q$ AND pubtruncate)"]
  }]
}'
dbadmin ddl apply - <<<"$publication_change" >/dev/null
[[ "$(dbadmin ddl apply - <<<"$publication_change")" == *'"steps": []'* ]]
test "$(database -c 'SELECT value FROM protocol_publish_else.hook_result ORDER BY value')" = $'after\nbefore'
empty_publication='{"schemas":{},"publications":{"protocol_mixed":{"publish":["insert"]}}}'
dbadmin ddl apply - <<<"$empty_publication" >/dev/null
test "$(database -c "SELECT count(*) FROM pg_publication_tables WHERE pubname = 'protocol_mixed'")" = 0
[[ "$(dbadmin ddl apply - <<<"$empty_publication")" == *'"steps": []'* ]]

reset_publication='{"schemas":{},"publications":{"protocol_all":{"publish":["insert"]}}}'
if dbadmin ddl apply - <<<"$reset_publication"; then
    echo 'DbAdmin unexpectedly changed a database-wide publication without pruning authorization.' >&2
    exit 1
fi
dbadmin ddl apply - --prune <<<"$reset_publication" >/dev/null
test "$(database -c "SELECT NOT puballtables FROM pg_publication WHERE pubname = 'protocol_all'")" = t
remove_publications='{"schemas":{},"remove_publications":["protocol_all","protocol_delivery","protocol_empty","protocol_mixed","protocol_cross_partition"]}'
dbadmin ddl apply - --prune <<<"$remove_publications" >/dev/null
[[ "$(dbadmin ddl apply - --prune <<<"$remove_publications")" == *'"steps": []'* ]]
test "$(database -c "SELECT count(*) FROM pg_publication WHERE pubname LIKE 'protocol%'")" = 0
test "$(database -c 'SELECT count(*) FROM protocol_publish.events')" = 3
echo 'PostgreSQL publication filters, snapshots, replica identity, native logical output, and scoped restore passed.'

database -c 'CREATE DATABASE rust_subscriber' >/dev/null
subscriber_db() {
    "${compose[@]}" exec -T postgres psql -XAt -v ON_ERROR_STOP=1 -U rust_test -d rust_subscriber "$@"
}
subscriber_admin() {
    "${compose[@]}" exec -T -e POSTGRES_DB=rust_subscriber backend galaris-backend dbadmin "$@"
}
"${compose[@]}" exec -T postgres sh -ec '
    umask 077
    {
        printf "[dbadmin_rust_publisher]\nhost=127.0.0.1\ndbname=rust_test\nuser=rust_test\n"
        printf "password=%s\n" "$POSTGRES_PASSWORD"
    } > "$PGSERVICEFILE"
    chown postgres:postgres "$PGSERVICEFILE"
'
database <<'SQL' >/dev/null
CREATE SCHEMA protocol_replication;
CREATE TABLE protocol_replication.items (id integer PRIMARY KEY, label text);
INSERT INTO protocol_replication.items VALUES (1, 'initial copy');
CREATE PUBLICATION rust_fixture_delivery FOR TABLE protocol_replication.items;
SQL
subscriber_db <<'SQL' >/dev/null
CREATE SCHEMA protocol_replication;
CREATE TABLE protocol_replication.items (id integer PRIMARY KEY, label text);
CREATE SUBSCRIPTION opaque_fixture CONNECTION 'host=/dev/null password=synthetic-unexported-dsn'
    PUBLICATION rust_fixture_delivery WITH (connect = false, slot_name = NONE);
SQL
subscriber_export=$(subscriber_admin ddl export --filters - <<'JSON'
{"subscription":"opaque_fixture"}
JSON
)
[[ "$subscriber_export" == *'"opaque_fixture": {'* && "$subscriber_export" == *'"service": null'* ]]
[[ "$subscriber_export" != *'synthetic-unexported-dsn'* ]]
subscriber_scope=$(subscriber_admin ddl export protocol_replication)
[[ "$subscriber_scope" != *'"subscriptions"'* ]]
subscriber_backup=$(subscriber_admin backup save protocol_replication)
[[ "$subscriber_backup" != *'"subscriptions"'* ]]

test "$(dbadmin replication create-slot rust_dbadmin_slot)" = '{"changed":true}'
test "$(dbadmin replication create-slot rust_dbadmin_slot)" = '{"changed":false}'
if subscriber_admin replication drop-slot rust_dbadmin_slot; then
    echo 'DbAdmin unexpectedly dropped a slot belonging to another database.' >&2
    exit 1
fi
[[ "$(dbadmin replication slots)" == *'"name": "rust_dbadmin_slot"'* ]]
test "$(subscriber_admin replication slots)" = '[]'

subscription='{"schemas":{},"subscriptions":{"rust_delivery":{
    "publications":["rust_fixture_delivery"],"service":"dbadmin_rust_publisher",
    "slot":"rust_dbadmin_slot","enabled":false,"comment":"Synthetic subscriber"
}}}'
invalid_connection="${subscription/dbadmin_rust_publisher/password=synthetic-invalid-connection}"
if observed=$(subscriber_admin ddl apply - <<<"$invalid_connection" 2>&1); then
    echo 'DbAdmin unexpectedly accepted credentials in a subscription declaration.' >&2
    exit 1
fi
[[ "$observed" == *'Invalid or conflicting subscription declaration'* && "$observed" != *'synthetic-invalid-connection'* ]]
enabled_subscription="${subscription/\"enabled\":false/\"enabled\":true}"
if subscriber_admin ddl apply - <<<"$enabled_subscription"; then
    echo 'DbAdmin unexpectedly created an enabled subscription before setup.' >&2
    exit 1
fi
subscriber_admin ddl apply - <<<"$subscription" >/dev/null
[[ "$(subscriber_admin ddl apply - <<<"$subscription")" == *'"steps": []'* ]]
subscription_snapshot=$(subscriber_admin ddl export --filters - <<'JSON'
{"subscription":"rust_delivery"}
JSON
)
snapshot_filters=$(subscriber_admin ddl filters - <<<"$subscription_snapshot")
[[ "$(subscriber_admin ddl export --filters - <<<"$snapshot_filters")" == *'"rust_delivery": {'* ]]
if subscriber_admin replication refresh rust_delivery; then
    echo 'DbAdmin unexpectedly refreshed a disabled subscription.' >&2
    exit 1
fi
test "$(subscriber_admin replication failover rust_delivery on)" = '{"changed":true}'
test "$(dbadmin replication slots | sed -n 's/.*"failover": \(.*\),/\1/p')" = true
test "$(subscriber_admin replication failover rust_delivery on)" = '{"changed":false}'
test "$(subscriber_admin replication failover rust_delivery off)" = '{"changed":true}'

enabled_subscription="${enabled_subscription/\"enabled\":true/\"enabled\":true,\"binary\":true,\"streaming\":\"parallel\",\"disable_on_error\":true}"
subscriber_admin ddl apply - <<<"$enabled_subscription" >/dev/null
subscriber_admin replication refresh rust_delivery --copy-data >/dev/null
database -c "INSERT INTO protocol_replication.items VALUES (2, 'streamed change')" >/dev/null
expected_rows=$'1|initial copy\n2|streamed change'
for ((wait_for_replication=0; wait_for_replication<40; wait_for_replication++)); do
    replicated_rows=$(subscriber_db -c 'SELECT id, label FROM protocol_replication.items ORDER BY id')
    table_ready=$(subscriber_db -c "SELECT srsubstate FROM pg_subscription_rel WHERE srrelid = 'protocol_replication.items'::regclass")
    if [[ "$replicated_rows" == "$expected_rows" && "$table_ready" == r ]]; then break; fi
    sleep 0.25
done
test "$replicated_rows" = "$expected_rows"
test "$table_ready" = r
if dbadmin replication drop-slot rust_dbadmin_slot; then
    echo 'DbAdmin unexpectedly dropped a slot while it was active.' >&2
    exit 1
fi
[[ "$(subscriber_admin ddl apply - <<<"$enabled_subscription")" == *'"steps": []'* ]]

disabled_subscription="${enabled_subscription/\"enabled\":true/\"enabled\":false}"
subscriber_admin ddl apply - <<<"$disabled_subscription" >/dev/null
renamed_subscription="${disabled_subscription/rust_delivery/rust_delivery_renamed}"
renamed_subscription="${renamed_subscription%\}}, \"renames\":[{\"kind\":\"subscription\",\"from\":\"rust_delivery\",\"to\":\"rust_delivery_renamed\"}]}"
original_subscription_oid=$(subscriber_db -c "SELECT oid FROM pg_subscription WHERE subname = 'rust_delivery'")
subscriber_admin ddl apply - <<<"$renamed_subscription" >/dev/null
test "$(subscriber_db -c "SELECT oid FROM pg_subscription WHERE subname = 'rust_delivery_renamed'")" = "$original_subscription_oid"
remove_subscriptions='{"schemas":{},"remove_subscriptions":["rust_delivery_renamed","opaque_fixture"]}'
if subscriber_admin ddl apply - <<<"$remove_subscriptions"; then
    echo 'DbAdmin unexpectedly dropped an subscription without authorizing removal.' >&2
    exit 1
fi
subscriber_admin ddl apply - --prune <<<"$remove_subscriptions" >/dev/null
[[ "$(subscriber_admin ddl apply - --prune <<<"$remove_subscriptions")" == *'"steps": []'* ]]
[[ "$(dbadmin replication slots)" == *'"name": "rust_dbadmin_slot"'* ]]
test "$(dbadmin replication drop-slot rust_dbadmin_slot)" = '{"changed":true}'
test "$(dbadmin replication drop-slot rust_dbadmin_slot)" = '{"changed":false}'
test "$(subscriber_db -c 'SELECT id, label FROM protocol_replication.items ORDER BY id')" = "$expected_rows"
echo 'PostgreSQL subscription snapshots, protected connections, live replication, and scoped slot lifecycle passed.'

database <<'SQL' >/dev/null
CREATE ROLE policy_reader LOGIN PASSWORD 'synthetic rust policy reader';
CREATE SCHEMA protocol_policies;
SET search_path TO protocol_policies;
CREATE TABLE items (id integer PRIMARY KEY, label text NOT NULL);
INSERT INTO items VALUES (1, 'visible'), (2, 'restricted');
CREATE POLICY filter_items ON items FOR SELECT TO policy_reader USING (id = 1);
ALTER TABLE items ENABLE ROW LEVEL SECURITY;
ALTER TABLE items FORCE ROW LEVEL SECURITY;
CREATE RULE preserve_items AS ON DELETE TO items DO INSTEAD NOTHING;
GRANT USAGE ON SCHEMA protocol_policies TO policy_reader;
GRANT SELECT ON items TO policy_reader;
SQL
security_ddl=$(dbadmin ddl export protocol_policies)
[[ "$security_ddl" == *'"kind": "policy"'* && "$security_ddl" == *'"kind": "rule"'* && "$security_ddl" == *'"forced": true'* ]]
policy_reader_env=(-e POSTGRES_USER=policy_reader -e 'POSTGRES_PASSWORD=synthetic rust policy reader')
if partial_backup=$("${compose[@]}" exec -T "${policy_reader_env[@]}" backend galaris-backend dbadmin backup save protocol_policies 2>&1); then
    echo 'DbAdmin unexpectedly accepted a backup that would omit rows hidden by a policy.' >&2
    exit 1
fi
[[ "$partial_backup" == *'SQLSTATE 42501'* ]]
security_backup=$(dbadmin backup save protocol_policies)
database -c 'DROP SCHEMA protocol_policies CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$security_backup" >/dev/null
test "$(dbadmin ddl export protocol_policies)" = "$security_ddl"
database <<'SQL' >/dev/null
GRANT USAGE ON SCHEMA protocol_policies TO policy_reader;
GRANT SELECT ON protocol_policies.items TO policy_reader;
DELETE FROM protocol_policies.items;
SQL
test "$(database -c 'SELECT count(*) FROM protocol_policies.items')" = 2
test "$(database -q -c 'SET ROLE policy_reader; SELECT label FROM protocol_policies.items')" = visible
[[ "$(dbadmin ddl diff - <<<"$security_ddl")" == *'"steps": []'* ]]
echo 'PostgreSQL row security, policy visibility, rules and full backup passed.'
source back/tests/dbadmin/model-row-security.sh
source back/tests/dbadmin/alter-policies.sh

database <<'SQL' >/dev/null
CREATE ROLE fdw_catalog_owner SUPERUSER NOLOGIN;
CREATE ROLE fdw_server_owner NOLOGIN;
CREATE ROLE fdw_catalog_delegate NOLOGIN;
CREATE ROLE fdw_catalog_reader NOLOGIN;
CREATE ROLE fdw_catalog_drift NOLOGIN;
CREATE SCHEMA protocol_fdw_extension;
CREATE EXTENSION postgres_fdw WITH SCHEMA protocol_fdw_extension;
ALTER FOREIGN DATA WRAPPER postgres_fdw OWNER TO fdw_catalog_owner;
COMMENT ON FOREIGN DATA WRAPPER postgres_fdw IS 'Synthetic wrapper metadata';
GRANT USAGE ON FOREIGN DATA WRAPPER postgres_fdw TO PUBLIC;
GRANT USAGE ON FOREIGN DATA WRAPPER postgres_fdw TO fdw_server_owner;
GRANT USAGE ON FOREIGN DATA WRAPPER postgres_fdw TO fdw_catalog_delegate WITH GRANT OPTION;
SET ROLE fdw_catalog_delegate;
GRANT USAGE ON FOREIGN DATA WRAPPER postgres_fdw TO fdw_catalog_reader;
RESET ROLE;
CREATE SCHEMA protocol_fdw;
CREATE TABLE protocol_fdw.access_audit (
    phase text PRIMARY KEY, wrapper_owner text, server_owner text, reader_can_use_server boolean
);
CREATE SEQUENCE protocol_fdw.access_after_calls;
CREATE SCHEMA protocol_fdw_source;
CREATE TABLE protocol_fdw_source.source_table (remote_id integer PRIMARY KEY, label text);
INSERT INTO protocol_fdw_source.source_table VALUES (1, 'remote only');
CREATE SERVER fixture_server FOREIGN DATA WRAPPER postgres_fdw
    OPTIONS (host '127.0.0.1', port '5432', dbname 'rust_test', connect_timeout '1');
ALTER SERVER fixture_server OWNER TO fdw_server_owner;
COMMENT ON SERVER fixture_server IS 'Synthetic server metadata';
GRANT USAGE ON FOREIGN SERVER fixture_server TO fdw_catalog_delegate WITH GRANT OPTION;
SET ROLE fdw_catalog_delegate;
GRANT USAGE ON FOREIGN SERVER fixture_server TO fdw_catalog_reader;
RESET ROLE;
CREATE SERVER unrelated_server FOREIGN DATA WRAPPER postgres_fdw OPTIONS (port '8');
CREATE USER MAPPING FOR rust_test SERVER fixture_server OPTIONS (user 'rust_test');
CREATE FOREIGN TABLE protocol_fdw.items (id integer OPTIONS (column_name 'remote_id'), label text)
    SERVER fixture_server OPTIONS (schema_name 'protocol_fdw_source', table_name 'source_table');
COMMENT ON FOREIGN TABLE protocol_fdw.items IS 'Remote projection';
SQL
foreign_ddl=$(dbadmin ddl export protocol_fdw)
[[ "$foreign_ddl" == *'"fixture_server"'* && "$foreign_ddl" == *'"column_name": "remote_id"'* ]]
[[ "$foreign_ddl" != *'"unrelated_server"'* ]]
[[ "$foreign_ddl" == *'"owner": "fdw_catalog_owner"'* && "$foreign_ddl" == *'"owner": "fdw_server_owner"'* &&
   "$foreign_ddl" == *'"comment": "Synthetic wrapper metadata"'* && "$foreign_ddl" == *'"comment": "Synthetic server metadata"'* &&
   "$foreign_ddl" == *'"grantor": "fdw_catalog_delegate"'* ]]
database -c 'DROP SCHEMA protocol_fdw CASCADE; DROP SCHEMA protocol_fdw_extension CASCADE' >/dev/null
dbadmin ddl apply - <<<"$foreign_ddl" >/dev/null
test "$(dbadmin ddl export protocol_fdw)" = "$foreign_ddl"
[[ "$(dbadmin ddl diff - <<<"$foreign_ddl")" == *'"steps": []'* ]]
test "$(database -c "SELECT has_foreign_data_wrapper_privilege('fdw_catalog_reader','postgres_fdw','USAGE'),
    has_foreign_data_wrapper_privilege('public','postgres_fdw','USAGE'),
    has_server_privilege('fdw_catalog_reader','fixture_server','USAGE'),
    has_server_privilege('public','fixture_server','USAGE')")" = 't|t|t|f'

server_access_only=$(dbadmin ddl export --filters - <<<'{"explicit":true,"foreign-server":"fixture_server"}')
old_recipient='"grantee": "fdw_catalog_reader"'
unauthorized_recipient='"grantee": "policy_reader"'
foreign_unauthorized_access="${server_access_only/"$old_recipient"/"$unauthorized_recipient"}"
[[ "$foreign_unauthorized_access" != "$server_access_only" ]]
if observed=$("${compose[@]}" exec -T "${policy_reader_env[@]}" backend galaris-backend dbadmin ddl apply - <<<"$foreign_unauthorized_access" 2>&1); then
    echo 'DbAdmin unexpectedly allowed a non-owner to grant themselves foreign-server access.' >&2
    exit 1
fi
[[ "$observed" == *'SQLSTATE 42501'* ]]
test "$(dbadmin ddl export --filters - <<<'{"explicit":true,"foreign-server":"fixture_server"}')" = "$server_access_only"

database <<'SQL' >/dev/null
ALTER FOREIGN DATA WRAPPER postgres_fdw OWNER TO rust_test;
ALTER SERVER fixture_server OWNER TO rust_test;
COMMENT ON FOREIGN DATA WRAPPER postgres_fdw IS 'Drifted wrapper';
COMMENT ON SERVER fixture_server IS 'Drifted server';
REVOKE USAGE ON FOREIGN DATA WRAPPER postgres_fdw FROM PUBLIC;
REVOKE USAGE ON FOREIGN DATA WRAPPER postgres_fdw FROM fdw_catalog_delegate CASCADE;
REVOKE USAGE ON FOREIGN SERVER fixture_server FROM fdw_catalog_delegate CASCADE;
GRANT USAGE ON FOREIGN SERVER fixture_server TO fdw_catalog_drift;
SQL
foreign_access_hooks=$(cat <<'JSON'
[
  {"name":"observe-foreign-access","schema":"protocol_fdw",
   "when":{"change":"all","conditions":[
     {"change":"change-foreign-data-wrapper-access","name":"postgres_fdw"},
     {"change":"change-foreign-server-access","name":"fixture_server"}
   ]},
   "before":["INSERT INTO access_audit SELECT 'before', (SELECT pg_get_userbyid(fdwowner) FROM pg_foreign_data_wrapper WHERE fdwname = 'postgres_fdw'), (SELECT pg_get_userbyid(srvowner) FROM pg_foreign_server WHERE srvname = 'fixture_server'), has_server_privilege('fdw_catalog_reader','fixture_server','USAGE')"],
   "after":["INSERT INTO access_audit SELECT 'after', (SELECT pg_get_userbyid(fdwowner) FROM pg_foreign_data_wrapper WHERE fdwname = 'postgres_fdw'), (SELECT pg_get_userbyid(srvowner) FROM pg_foreign_server WHERE srvname = 'fixture_server'), has_server_privilege('fdw_catalog_reader','fixture_server','USAGE')",
            "SELECT nextval('access_after_calls')"]}
]
JSON
)
foreign_access_target="${foreign_ddl%\}}, \"migrations\": $foreign_access_hooks}"
invalid_recipient='"grantee": "fdw_catalog_missing"'
foreign_invalid_access="${foreign_access_target//"$old_recipient"/"$invalid_recipient"}"
[[ "$foreign_invalid_access" != "$foreign_access_target" ]]
if observed=$(dbadmin ddl apply - <<<"$foreign_invalid_access" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a missing foreign-data grant recipient.' >&2
    exit 1
fi
[[ "$observed" == *'SQLSTATE 42704'* ]]
test "$(database -c 'SELECT count(*) FROM protocol_fdw.access_audit')" = 0
test "$(database -c 'SELECT is_called FROM protocol_fdw.access_after_calls')" = f
test "$(database -c "SELECT pg_get_userbyid(fdwowner) FROM pg_foreign_data_wrapper WHERE fdwname = 'postgres_fdw'")" = rust_test
test "$(database -c "SELECT has_server_privilege('fdw_catalog_drift','fixture_server','USAGE')")" = t
dbadmin ddl apply - <<<"$foreign_access_target" >/dev/null
test "$(dbadmin ddl export protocol_fdw)" = "$foreign_ddl"
test "$(database -c 'SELECT phase, wrapper_owner, server_owner, reader_can_use_server FROM protocol_fdw.access_audit ORDER BY phase DESC')" = \
    $'before|rust_test|rust_test|f\nafter|fdw_catalog_owner|fdw_server_owner|t'
test "$(database -c "SELECT has_server_privilege('fdw_catalog_drift','fixture_server','USAGE')")" = f
[[ "$(dbadmin ddl apply - <<<"$foreign_access_target")" == *'"steps": []'* ]]
test "$(database -c 'SELECT is_called, last_value FROM protocol_fdw.access_after_calls')" = 't|1'

database -c "ALTER USER MAPPING FOR rust_test SERVER fixture_server OPTIONS (ADD password 'synthetic@rust:test/only')" >/dev/null
test "$(database -c 'SELECT id, label FROM protocol_fdw.items')" = '1|remote only'
remote_only_plan=$(dbadmin ddl export protocol_fdw)
[[ "$remote_only_plan" == *'"password": null'* && "$remote_only_plan" != *'synthetic@rust:test/only'* ]]
diff=$(dbadmin ddl diff - <<<"$remote_only_plan")
[[ "$diff" == *'"steps": []'* && "$diff" != *'synthetic@rust:test/only'* ]]
with_plaintext="${remote_only_plan/\"password\": null/\"password\": \"do-not-show-this-credential\"}"
if observed=$(dbadmin ddl diff - <<<"$with_plaintext" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a credential in the JSON document.' >&2
    exit 1
fi
[[ "$observed" == *'Protected foreign-data options'* && "$observed" != *'do-not-show-this-credential'* ]]
database <<'SQL' >/dev/null
CREATE VIEW protocol_fdw.remote_projection AS SELECT id FROM protocol_fdw.items;
CREATE MATERIALIZED VIEW protocol_fdw.cached_projection AS SELECT id FROM protocol_fdw.remote_projection;
ALTER SERVER fixture_server OPTIONS (SET port '1');
SQL
if observed=$(dbadmin backup save protocol_fdw 2>&1); then
    echo 'DbAdmin unexpectedly archived a populated materialized view that would require reading remote data to restore.' >&2
    exit 1
fi
[[ "$observed" == *'materialized view that depends on a foreign table'* ]]
database -c 'REFRESH MATERIALIZED VIEW protocol_fdw.cached_projection WITH NO DATA' >/dev/null
foreign_before_backup=$(dbadmin ddl export protocol_fdw)
foreign_archive=$(dbadmin backup save protocol_fdw)
[[ "$foreign_archive" != *'remote only'* && "$foreign_archive" != *'synthetic@rust:test/only'* ]]
database <<'SQL' >/dev/null
COMMENT ON FOREIGN DATA WRAPPER postgres_fdw IS 'Drift before restoration';
REVOKE USAGE ON FOREIGN SERVER fixture_server FROM fdw_catalog_delegate CASCADE;
GRANT USAGE ON FOREIGN SERVER fixture_server TO fdw_catalog_drift;
SQL
database -c 'DROP SCHEMA protocol_fdw CASCADE; DROP USER MAPPING FOR rust_test SERVER fixture_server' >/dev/null
if observed=$(dbadmin backup restore - <<<"$foreign_archive" 2>&1); then
    echo 'DbAdmin unexpectedly restored a user mapping with a missing credential.' >&2
    exit 1
fi
[[ "$observed" == *'Provision the protected foreign-data option'* ]]
test "$(database -c "SELECT to_regnamespace('protocol_fdw') IS NULL")" = t
database -c "CREATE USER MAPPING FOR rust_test SERVER fixture_server OPTIONS (user 'rust_test', password 'synthetic@rust:test/only')" >/dev/null
populated_archive="${foreign_archive/\"materialized_unpopulated\":true/\"materialized_unpopulated\":false}"
[[ "$populated_archive" != "$foreign_archive" ]]
if observed=$(dbadmin backup restore - <<<"$populated_archive" 2>&1); then
    echo 'DbAdmin unexpectedly refreshed a foreign-dependent materialized view during restoration.' >&2
    exit 1
fi
[[ "$observed" == *'materialized view that depends on a foreign table'* ]]
test "$(database -c "SELECT to_regnamespace('protocol_fdw') IS NULL")" = t
dbadmin backup restore - <<<"$foreign_archive" >/dev/null
test "$(database -c "SELECT relispopulated FROM pg_class WHERE oid = 'protocol_fdw.cached_projection'::regclass")" = f
foreign_restored=$(dbadmin ddl export protocol_fdw)
test "$foreign_restored" = "$foreign_before_backup"
test "$(database -c "SELECT has_server_privilege('fdw_catalog_reader','fixture_server','USAGE'),
    has_server_privilege('fdw_catalog_drift','fixture_server','USAGE')")" = 't|f'
foreign_changed="${foreign_restored/\"port\": \"1\"/\"port\": \"5432\"}"
foreign_changed="${foreign_changed/\"schema_name\": \"protocol_fdw_source\"/\"fetch_size\": \"25\", \"schema_name\": \"protocol_fdw_source\"}"
database -c 'ALTER TABLE protocol_fdw_source.source_table RENAME COLUMN remote_id TO remote_key' >/dev/null
foreign_changed="${foreign_changed/\"column_name\": \"remote_id\"/\"column_name\": \"remote_key\"}"
dbadmin ddl apply - <<<"$foreign_changed" >/dev/null
test "$(database -c 'SELECT id, label FROM protocol_fdw.items')" = '1|remote only'
[[ "$(dbadmin ddl diff - <<<"$foreign_changed")" == *'"steps": []'* ]]
remove_foreign='{"schemas":{},"foreign_data":{"remove_servers":["fixture_server"]}}'
if dbadmin ddl apply - --prune <<<"$remove_foreign"; then
    echo 'DbAdmin unexpectedly removed a server used by a foreign table outside scope.' >&2
    exit 1
fi
test "$(database -c "SELECT to_regclass('protocol_fdw.items') IS NOT NULL")" = t
database -c 'ALTER SERVER fixture_server RENAME TO fixture_renamed' >/dev/null
renamed_server=$(dbadmin ddl export protocol_fdw)
database -c 'ALTER SERVER fixture_renamed RENAME TO fixture_server' >/dev/null
renamed_server="${renamed_server%\}}, \"renames\": [{\"kind\": \"foreign-server\", \"from\": \"fixture_server\", \"to\": \"fixture_renamed\"}]}"
[[ "$(dbadmin ddl diff - <<<"$renamed_server")" == *'ALTER SERVER'*'RENAME TO'* ]]
dbadmin ddl apply - <<<"$renamed_server" >/dev/null
test "$(database -c 'SELECT id, label FROM protocol_fdw.items')" = '1|remote only'
[[ "$(dbadmin ddl diff - <<<"$renamed_server")" == *'"steps": []'* ]]
create_wrapper='{"schemas":{},"foreign_data":{"wrappers":{"fixture_wrapper":{"handler":null,"validator":null,"extension":null}}}}'
dbadmin ddl apply - <<<"$create_wrapper" >/dev/null
rename_wrapper='{"schemas":{},"foreign_data":{"wrappers":{"fixture_wrapper_target":{"handler":null,"validator":null,"extension":null}}},"renames":[{"kind":"foreign-data-wrapper","from":"fixture_wrapper","to":"fixture_wrapper_target"}]}'
dbadmin ddl apply - <<<"$rename_wrapper" >/dev/null
[[ "$(dbadmin ddl diff - <<<"$rename_wrapper")" == *'"steps": []'* ]]
remove_wrapper='{"schemas":{},"foreign_data":{"remove_wrappers":["fixture_wrapper_target"]}}'
dbadmin ddl apply - --prune <<<"$remove_wrapper" >/dev/null
test "$(database -c "SELECT count(*) FROM pg_foreign_data_wrapper WHERE fdwname IN ('fixture_wrapper','fixture_wrapper_target')")" = 0
echo 'PostgreSQL foreign tables, wrapper and server ownership, delegated grants, protected mappings and metadata-only backups passed.'

database <<'SQL' >/dev/null
CREATE FOREIGN DATA WRAPPER "filter-wrapper";
CREATE SERVER "foreign.filter" VERSION 'original' FOREIGN DATA WRAPPER postgres_fdw;
CREATE SERVER "foreign.only" VERSION 'original' FOREIGN DATA WRAPPER postgres_fdw;
CREATE ROLE "filter.reader";
CREATE USER MAPPING FOR "filter.reader" SERVER "foreign.filter" OPTIONS
    (user 'reader', password 'synthetic-only scoped foreign mapping');
CREATE USER MAPPING FOR PUBLIC SERVER "foreign.filter" OPTIONS (user 'fallback');
SQL
wrapper_projection=$(dbadmin ddl export protocol_fdw --filters - <<<'{"explicit":true,"foreign-data-wrapper":"filter-wrapper"}')
[[ "$wrapper_projection" == *'"filter-wrapper": {'* &&
   "$wrapper_projection" != *'"foreign.filter": {'* && "$wrapper_projection" != *'"postgres_fdw": {'* ]]
wrapper_id_filter=$(dbadmin ddl filters - <<<"$wrapper_projection")
wrapper_round_trip=$(dbadmin ddl export --filters - <<<"$wrapper_id_filter")
[[ "$wrapper_round_trip" == *'"filter-wrapper": {'* && "$wrapper_round_trip" != *'"postgres_fdw": {'* ]]

server_projection=$(dbadmin ddl export --filters - <<'JSON'
{"explicit":true,"foreign-server":{"includes":"foreign.%","excludes":"foreign.only"}}
JSON
)
[[ "$server_projection" == *'"foreign.filter": {'* &&
   "$server_projection" != *'"foreign.only": {'* && "$server_projection" != *'"postgres_fdw": {'* ]]
server_id_filter=$(dbadmin ddl filters - <<<"$server_projection")
server_round_trip=$(dbadmin ddl export --filters - <<<"$server_id_filter")
[[ "$server_round_trip" == *'"foreign.filter": {'* && "$server_round_trip" != *'"foreign.only": {'* ]]
attached_server=$(dbadmin ddl export protocol_fdw --filters - <<'JSON'
{"explicit":true,"table":"items","table_dependencies":true,"foreign-server":"detached-never-matches"}
JSON
)
[[ "$attached_server" == *'"fixture_renamed": {'* && "$attached_server" != *'"foreign.filter": {'* ]]
excluded_dependency=$(dbadmin ddl export protocol_fdw --filters - <<'JSON'
{"explicit":true,"table":"items","table_dependencies":true,
 "foreign-server":{"excludes":"fixture_renamed"}}
JSON
)
[[ "$excluded_dependency" == *'"items": {'* && "$excluded_dependency" != *'"fixture_renamed": {'* ]]
[[ "$(dbadmin ddl apply - <<<"$excluded_dependency")" == *'"steps": []'* ]]

mapping_projection=$(dbadmin ddl export --filters - <<'JSON'
{"explicit":true,"user-mapping":{"includes":"FOR % SERVER \"foreign.filter\"","excludes":"FOR PUBLIC %"}}
JSON
)
[[ "$mapping_projection" == *'"role": "filter.reader"'* && "$mapping_projection" == *'"password": null'* &&
   "$mapping_projection" != *'"role": null'* && "$mapping_projection" != *'"foreign.filter": {'* &&
   "$mapping_projection" != *'synthetic-only scoped foreign mapping'* ]]
mapping_id_filter=$(dbadmin ddl filters - <<<"$mapping_projection")
mapping_round_trip=$(dbadmin ddl export --filters - <<<"$mapping_id_filter")
[[ "$mapping_round_trip" == *'"role": "filter.reader"'* && "$mapping_round_trip" != *'"role": null'* ]]
mapping_changed="${mapping_round_trip/\"user\": \"reader\"/\"user\": \"reader_next\"}"
dbadmin ddl apply - <<<"$mapping_changed" >/dev/null
[[ "$(dbadmin ddl apply - <<<"$mapping_changed")" == *'"steps": []'* ]]
test "$(database -c "SELECT usename, option_name, option_value FROM pg_user_mappings,
    LATERAL pg_options_to_table(umoptions) WHERE srvname = 'foreign.filter'
    AND option_name = 'user' ORDER BY usename")" = $'filter.reader|user|reader_next\npublic|user|fallback'
test "$(database -c "SELECT EXISTS(SELECT FROM pg_user_mappings, LATERAL pg_options_to_table(umoptions)
    WHERE srvname = 'foreign.filter' AND usename = 'filter.reader' AND option_name = 'password')")" = t

scoped_servers=$(dbadmin ddl export --filters - <<<'{"explicit":true,"foreign-server":"foreign.%"}')
server_targets=$(cat <<'JSON'
{
  "schemas":{},
  "filters":{"explicit":true,"foreign-server":"foreign.%"},
  "database_filters":{"foreign-server":{"excludes":"foreign.only"}},
  "foreign_data":{"servers":{
    "foreign.filter":{"wrapper":"postgres_fdw","server_type":null,"version":"changed"},
    "foreign.only":{"wrapper":"postgres_fdw","server_type":null,"version":"excluded"}
  }}
}
JSON
)
server_diff=$(dbadmin ddl diff - <<<"$server_targets")
[[ "$server_diff" == *'"object": "foreign.filter"'* && "$server_diff" != *'foreign.only'* ]]
test "$(dbadmin ddl compare - <<<"{\"source\":$scoped_servers,\"target\":$server_targets}")" = "$server_diff"
dbadmin ddl apply - <<<"$server_targets" >/dev/null
[[ "$(dbadmin ddl diff - <<<"$server_targets")" == *'"steps": []'* ]]
test "$(database -c "SELECT srvname, srvversion FROM pg_foreign_server WHERE srvname LIKE 'foreign.%' ORDER BY srvname")" = \
    $'foreign.filter|changed\nforeign.only|original'
empty_filter_result=$(dbadmin ddl apply - <<'JSON'
{
  "schemas":{},
  "filters":{"explicit":true,"foreign-server":null},
  "foreign_data":{"servers":{
    "foreign.filter":{"wrapper":"postgres_fdw","server_type":null,"version":"must_stay_unchanged"}
  }}
}
JSON
)
[[ "$empty_filter_result" == *'"steps": []'* ]]
test "$(database -c "SELECT srvversion FROM pg_foreign_server WHERE srvname = 'foreign.filter'")" = changed

scoped_foreign_removal=$(cat <<'JSON'
{
  "schemas":{},
  "filters":{"explicit":true,"foreign-data-wrapper":"filter-wrapper","foreign-server":"foreign.filter",
             "user-mapping":{"includes":"FOR % SERVER \"foreign.filter\"","excludes":"FOR PUBLIC %"}},
  "foreign_data":{
    "remove_wrappers":["filter-wrapper","postgres_fdw"],
    "remove_servers":["foreign.filter","foreign.only"],
    "remove_mappings":[{"server":"foreign.filter","role":"filter.reader"},{"server":"foreign.filter","role":null}]
  }
}
JSON
)
if prune_refusal=$(dbadmin ddl apply - <<<"$scoped_foreign_removal" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a filtered foreign-data removal without --prune.' >&2
    exit 1
fi
[[ "$prune_refusal" == *'Foreign-data removal requires --prune'* ]]
if dependency_refusal=$(dbadmin ddl apply - --prune <<<"$scoped_foreign_removal" 2>&1); then
    echo 'DbAdmin unexpectedly removed a server with an excluded public mapping.' >&2
    exit 1
fi
[[ "$dependency_refusal" == *'SQLSTATE 2BP01'* ]]
test "$(database -c "SELECT count(*) FROM pg_user_mappings WHERE srvname = 'foreign.filter'")" = 2
allow_public=",\"excludes\":\"FOR PUBLIC %\""
scoped_foreign_cleanup="${scoped_foreign_removal/"$allow_public"/}"
dbadmin ddl apply - --prune <<<"$scoped_foreign_cleanup" >/dev/null
[[ "$(dbadmin ddl apply - --prune <<<"$scoped_foreign_cleanup")" == *'"steps": []'* ]]
test "$(database -c "SELECT srvname FROM pg_foreign_server WHERE srvname LIKE 'foreign.%'")" = foreign.only
test "$(database -c "SELECT count(*) FROM pg_foreign_data_wrapper WHERE fdwname IN ('filter-wrapper', 'postgres_fdw')")" = 1
test "$(database -c 'SELECT id, label FROM protocol_fdw.items')" = '1|remote only'
database -c 'DROP SERVER "foreign.only"; DROP ROLE "filter.reader"' >/dev/null
echo 'PostgreSQL SQL/MED filters preserve scope, protected mappings, dependent tables and transactional removals.'

database <<'SQL' >/dev/null
INSERT INTO "DbAdmin fixture".items (id, code, weight, status) VALUES (10, 'next', 3, 'NEXT');
CREATE MATERIALIZED VIEW "DbAdmin fixture".a_total AS SELECT total FROM "DbAdmin fixture".ready;
SQL
[[ "$(dbadmin repair-sequences 'DbAdmin fixture')" == *'items_id_seq'* ]]
test "$(dbadmin repair-sequences 'DbAdmin fixture')" = '[]'
test "$(database -c "SELECT nextval('\"DbAdmin fixture\".items_id_seq')")" = 11
[[ "$(dbadmin refresh-views 'DbAdmin fixture')" == *'ready'*'a_total'* ]]
test "$(database -c 'SELECT total FROM "DbAdmin fixture".a_total')" = 2
echo 'PostgreSQL sequence repair and dependency-ordered materialized view refresh passed.'

source back/tests/dbadmin/maintenance-filters.sh
source back/tests/dbadmin/view-metadata.sh
source back/tests/dbadmin/materialized-view-rebuild.sh
source back/tests/dbadmin/materialized-backup-owner.sh

database <<'SQL' >/dev/null
CREATE TABLE "DbAdmin fixture".inventory (
    scope text, code text, weight integer, description text, archived_at timestamptz,
    archived_by integer, created_at timestamptz, created_by integer,
    updated_at timestamptz, updated_by integer, PRIMARY KEY (scope, code)
);
INSERT INTO "DbAdmin fixture".inventory (scope, code, weight, description, archived_at)
VALUES ('managed', 'A', 1, 'keep', now()), ('managed', 'B', 2, NULL, NULL),
       ('external', 'C', 3, 'untouched', NULL);
SQL
dataset='{
  "schema": "DbAdmin fixture", "table": "inventory", "key": ["scope", "code"],
  "rows": [
    {"scope": "managed", "code": "A", "weight": 4, "description": "ignored"},
    {"scope": "managed", "code": "D", "weight": 5}
  ],
  "filter": {"scope": "managed"}, "update_only_null": ["description"], "removal": "archive",
  "history": {"archived_at": "archived_at", "archived_by": "archived_by", "created_at": "created_at",
              "created_by": "created_by", "updated_at": "updated_at", "updated_by": "updated_by", "actor": 99}
}'
expected_merge='{"insert":1,"update":1,"delete":0,"archive":1,"restore":1}'
test "$(dbadmin dataset diff - <<<"$dataset")" = "$expected_merge"
test "$(database -c 'SELECT weight FROM "DbAdmin fixture".inventory WHERE code = $q$A$q$')" = 1
test "$(dbadmin dataset apply - <<<"$dataset")" = "$expected_merge"
test "$(dbadmin dataset apply - <<<"$dataset")" = '{"insert":0,"update":0,"delete":0,"archive":0,"restore":0}'
test "$(database -c 'SELECT code, weight, description, archived_at IS NOT NULL, coalesce(archived_by, created_by, updated_by) FROM "DbAdmin fixture".inventory ORDER BY code')" = $'A|4|keep|f|99\nB|2||t|99\nC|3|untouched|f|\nD|5||f|99'
invalid_dataset="${dataset/\"weight\": 5/\"weight\": \"invalid\"}"
if dbadmin dataset apply - <<<"$invalid_dataset"; then
    echo 'DbAdmin unexpectedly accepted an invalid dataset value.' >&2
    exit 1
fi
test "$(database -c 'SELECT count(*) FROM "DbAdmin fixture".inventory')" = 4
echo 'PostgreSQL dataset filtering, preview, merge, history, and idempotency passed.'

source back/tests/dbadmin/dataset-history.sh
source back/tests/dbadmin/dataset-identity.sh
source back/tests/dbadmin/dataset-legacy-id.sh
source back/tests/dbadmin/dataset-attribution.sh
source back/tests/dbadmin/dataset-bddadmin-projection.sh
source back/tests/dbadmin/dataset-float-tolerance.sh

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_dataset_events;
CREATE TABLE protocol_dataset_events.items (
    id integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    code text NOT NULL UNIQUE,
    label text NOT NULL CHECK (label <> 'invalid'),
    server_label text,
    archived_at timestamptz
);
INSERT INTO protocol_dataset_events.items (code, label, archived_at)
VALUES ('A', 'old', now()), ('B', 'remove', NULL), ('S', 'same', NULL);
CREATE TABLE protocol_dataset_events.no_source (id integer PRIMARY KEY);
CREATE FUNCTION protocol_dataset_events.set_server_label() RETURNS trigger LANGUAGE plpgsql
AS $$ BEGIN NEW.server_label := 'server:' || NEW.label; RETURN NEW; END $$;
CREATE TRIGGER set_server_label BEFORE INSERT OR UPDATE ON protocol_dataset_events.items
FOR EACH ROW EXECUTE FUNCTION protocol_dataset_events.set_server_label();
SQL
(
    coproc MERGE_LISTENER { database -q; }
    listener_pid=$MERGE_LISTENER_PID
    exec {listener_read}<&"${MERGE_LISTENER[0]}"
    exec {listener_write}>&"${MERGE_LISTENER[1]}"
    printf "LISTEN dbadmin_test_events;\nSELECT 'ready';\n" >&"$listener_write"
    IFS= read -r -t 10 -u "$listener_read" listener_ready
    test "$listener_ready" = ready

    read_notifications() {
        local marker=$1 line payload
        while IFS= read -r -t 10 -u "$listener_read" line; do
            if [[ "$line" == *'with payload "'* ]]; then
                payload=${line#* with payload \"}
                payload=${payload%\" received from server process with PID *}
                if [[ "$payload" == "$marker" ]]; then
                    return 0
                fi
                printf '%s\n' "$payload"
            fi
        done
        return 1
    }

    event_dataset='{
      "schema":"protocol_dataset_events","table":"items","key":["code"],"removal":"archive",
      "history":{"archived_at":"archived_at"},
      "rows":[{"code":"A","label":"updated"},{"code":"S","label":"same"},{"code":"D","label":"inserted"}],
      "events":{"report":true,"channel":"dbadmin_test_events","include_data":true,"include_unchanged":true}
    }'
    test "$(dbadmin dataset diff - <<<"$event_dataset")" = '{"insert":1,"update":1,"delete":0,"archive":1,"restore":1}'
    failed_event_dataset="${event_dataset/inserted/invalid}"
    if observed=$(dbadmin dataset apply - <<<"$failed_event_dataset" 2>&1); then
        echo 'DbAdmin unexpectedly committed a merge with a late CHECK violation.' >&2
        exit 1
    fi
    [[ "$observed" == *'SQLSTATE 23514'* ]]
    database -c "SELECT pg_notify('dbadmin_test_events','after_failed_write')" >/dev/null
    printf 'SELECT 1;\n' >&"$listener_write"
    failed_events=$(read_notifications after_failed_write)
    test -z "$failed_events"
    test "$(database -c "SELECT label FROM protocol_dataset_events.items WHERE code = 'A'")" = old

    report=$(dbadmin dataset apply - <<<"$event_dataset")
    database -c "SELECT pg_notify('dbadmin_test_events','after_merge')" >/dev/null
    printf 'SELECT 1;\n' >&"$listener_write"
    committed=$(read_notifications after_merge)
    test "$(printf '%s\n' "$committed" | wc -l)" = 4
    for action in '"actions":["update","restore"]' '"actions":["archive"]' '"actions":["insert"]' '"actions":["same"]'; do
        [[ "$report" == *"$action"* && "$committed" == *"$action"* ]]
    done
    while IFS= read -r payload; do
        [[ "$report" == *"$payload"* && "$payload" == *'"total":4'* ]]
    done <<<"$committed"
    [[ "$committed" == *'"server_label":"server:updated"'* ]]
    [[ "$committed" == *'"position":1'* && "$committed" == *'"position":4'* ]]

    if observed=$(dbadmin dataset run update - 2>&1 <<'JSON'
{
  "sources":[{"kind":"inline","tables":{"protocol_dataset_events":{"items":[{"code":"A","label":"must roll back"}]}}}],
  "tables":[
    {"dataset":{"schema":"protocol_dataset_events","table":"items","key":["code"],
      "events":{"channel":"dbadmin_test_events"}}},
    {"dataset":{"schema":"protocol_dataset_events","table":"no_source"}}
  ]
}
JSON
    ); then
        echo 'DbAdmin unexpectedly committed a manifest with a missing source.' >&2
        exit 1
    fi
    [[ "$observed" == *'No dataset source provides protocol_dataset_events.no_source'* ]]
    database -c "SELECT pg_notify('dbadmin_test_events','after_failed_manifest')" >/dev/null
    printf 'SELECT 1;\n' >&"$listener_write"
    failed_events=$(read_notifications after_failed_manifest)
    test -z "$failed_events"
    test "$(database -c "SELECT label FROM protocol_dataset_events.items WHERE code = 'A'")" = updated

    test "$(dbadmin dataset apply - <<'JSON'
{"schema":"protocol_dataset_events","table":"items","key":["code"],"rows":[],"filter":{"code":"D"},
 "removal":"delete","events":{"channel":"dbadmin_test_events"}}
JSON
    )" = '{"insert":0,"update":0,"delete":1,"archive":0,"restore":0}'
    database -c "SELECT pg_notify('dbadmin_test_events','after_delete')" >/dev/null
    printf 'SELECT 1;\n' >&"$listener_write"
    deletion=$(read_notifications after_delete)
    [[ "$deletion" == *'"actions":["delete"]'* && "$deletion" == *'"key":{"code":"D"}'* && "$deletion" != *'"data":'* ]]
    printf '\\q\n' >&"$listener_write"
    wait "$listener_pid"
)
echo 'PostgreSQL dataset event reports and notifications passed commit, rollback, and row-action checks.'

database <<'SQL' >/dev/null
CREATE TABLE "DbAdmin fixture".selected_items (
    id integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    code text NOT NULL UNIQUE,
    tenant text NOT NULL,
    eligible boolean NOT NULL DEFAULT true,
    label text NOT NULL CHECK (label <> 'invalid')
);
CREATE TABLE "DbAdmin fixture".selected_rules (code text PRIMARY KEY);
INSERT INTO "DbAdmin fixture".selected_rules VALUES ('*'), ('A');
INSERT INTO "DbAdmin fixture".selected_items (code, tenant, eligible, label) VALUES
    ('A', 'managed', true, 'old'), ('B', 'managed', true, 'remove'),
    ('C', 'managed', false, 'protected'), ('X', 'external', true, 'external');
SQL
selection='WITH eligible AS (SELECT item.code FROM selected_items item JOIN selected_rules rule ON rule.code IN (item.code, $q$*$q$) WHERE item.eligible) SELECT code FROM eligible'
selection_options="{\"filter\":{\"tenant\":\"managed\"},\"omit_columns\":[\"id\"],\"custom_select\":\"$selection\"}"
selected_export=$(dbadmin dataset export 'DbAdmin fixture' selected_items code --options - <<<"$selection_options")
[[ "$selected_export" == *'"code": "A"'* && "$selected_export" == *'"code": "B"'* ]]
[[ "$selected_export" != *'"code": "C"'* && "$selected_export" != *'"code": "X"'* ]]
test "$(dbadmin dataset diff - <<<"$selected_export")" = '{"insert":0,"update":0,"delete":0,"archive":0,"restore":0}'
selected_dataset="{
  \"schema\":\"DbAdmin fixture\",\"table\":\"selected_items\",\"key\":[\"code\"],
  \"custom_select\":\"$selection\",\"filter\":{\"tenant\":\"managed\"},
  \"removal\":\"delete\",\"return_insert_data\":true,
  \"rows\":[
    {\"code\":\"A\",\"tenant\":\"managed\",\"label\":\"updated\"},
    {\"code\":\"D\",\"tenant\":\"managed\",\"label\":\"newly inserted\"}
  ]
}"
test "$(dbadmin dataset diff - <<<"$selected_dataset")" = '{"insert":1,"update":1,"delete":1,"archive":0,"restore":0}'
source_code='"D"'
excluded_code='"C"'
outside_selection="${selected_dataset/"$source_code"/"$excluded_code"}"
if observed=$(dbadmin dataset apply - <<<"$outside_selection" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a source key which belongs to an unselected target.' >&2
    exit 1
fi
[[ "$observed" == *'outside custom_select'* ]]
writing_selection='WITH moved AS (DELETE FROM selected_items WHERE code = $q$C$q$ RETURNING code) SELECT code FROM moved'
writing_dataset="${selected_dataset/"$selection"/"$writing_selection"}"
if dbadmin dataset apply - <<<"$writing_dataset" >/dev/null 2>&1; then
    echo 'DbAdmin unexpectedly accepted a data-modifying selection.' >&2
    exit 1
fi
bad_selection="${selected_dataset/"$selection"/SELECT label FROM selected_items}"
if observed=$(dbadmin dataset diff - <<<"$bad_selection" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a selection without its key.' >&2
    exit 1
fi
[[ "$observed" == *'must return dataset key code'* ]]
invalid_insert="${selected_dataset/newly inserted/invalid}"
if observed=$(dbadmin dataset apply - <<<"$invalid_insert" 2>&1); then
    echo 'DbAdmin unexpectedly committed a scoped merge with an invalid insert.' >&2
    exit 1
fi
[[ "$observed" == *'SQLSTATE 23514'* ]]
test "$(database -c 'SELECT code, label FROM "DbAdmin fixture".selected_items ORDER BY code')" = $'A|old\nB|remove\nC|protected\nX|external'
applied_selection=$(dbadmin dataset apply - <<<"$selected_dataset")
inserted_id=$(database -c 'SELECT id FROM "DbAdmin fixture".selected_items WHERE code = $q$D$q$')
[[ "$inserted_id" =~ ^[0-9]+$ ]]
test "$applied_selection" = "{\"insert\":1,\"update\":1,\"delete\":1,\"archive\":0,\"restore\":0,\"insert_data\":[{\"code\":\"D\",\"id\":$inserted_id}]}"
test "$(database -c 'SELECT code, label FROM "DbAdmin fixture".selected_items ORDER BY code')" = $'A|updated\nC|protected\nD|newly inserted\nX|external'
test "$(dbadmin dataset apply - <<<"$selected_dataset")" = '{"insert":0,"update":0,"delete":0,"archive":0,"restore":0,"insert_data":[]}'

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_dataset_rule;
CREATE TABLE protocol_dataset_rule.backing (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, code text UNIQUE);
CREATE VIEW protocol_dataset_rule.items AS SELECT id, code FROM protocol_dataset_rule.backing;
CREATE RULE expand_insert AS ON INSERT TO protocol_dataset_rule.items DO INSTEAD
    INSERT INTO protocol_dataset_rule.backing(code)
    SELECT NEW.code || suffix FROM generate_series(1,2) suffix RETURNING id, code;
SQL
if observed=$(dbadmin dataset apply - 2>&1 <<'JSON'
{"schema":"protocol_dataset_rule","table":"items","key":["code"],"rows":[{"code":"synthetic"}],"return_insert_data":true}
JSON
); then
    echo 'DbAdmin unexpectedly accepted multiple rows returned by one dataset insertion.' >&2
    exit 1
fi
[[ "$observed" == *'Dataset write did not affect exactly one row'* ]]
test "$(database -c 'SELECT count(*) FROM protocol_dataset_rule.backing')" = 0
echo 'PostgreSQL custom dataset selection and returned identity passed scope, rollback, and idempotency checks.'

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_projection;
CREATE TABLE protocol_projection.items (
    code text PRIMARY KEY, label text, guarded text, quota integer, tags text[]
);
INSERT INTO protocol_projection.items VALUES
    ('A', 'MiXeD', 'keep', 7, '[3:4]={tag,tag}'),
    ('B', 'old', NULL, 8, '{}'),
    ('C', 'excluded', 'keep', 9, '{}');
SQL
projection='SELECT code, lower(label) AS label, NULL::text AS guarded, lpad(quota::text, 3, $q$0$q$) AS quota, array_fill($q$tag$q$::text, ARRAY[2], ARRAY[0]) AS tags FROM items CROSS JOIN generate_series(1,2) AS copies(copy) WHERE code <> $q$C$q$'
projection_options="{\"custom_select\":\"$projection\",\"compare_columns\":[\"label\",\"guarded\",\"quota\",\"tags\"]}"
projected_export=$(dbadmin dataset export protocol_projection items code --options - <<<"$projection_options")
[[ "$projected_export" == *'"label": "mixed"'* && "$projected_export" == *'"quota": 7'* && "$projected_export" == *'"tags": "[0:1]={tag,tag}"'* ]]
[[ "$projected_export" != *'"code": "C"'* && "$projected_export" == *'"compare_columns"'* ]]
test "$(dbadmin dataset diff - <<<"$projected_export")" = '{"insert":0,"update":0,"delete":0,"archive":0,"restore":0}'
projected_dataset="{
  \"schema\":\"protocol_projection\",\"table\":\"items\",\"key\":[\"code\"],
  \"custom_select\":\"$projection\",\"compare_columns\":[\"label\",\"guarded\",\"quota\",\"tags\"],
  \"update_only_null\":[\"guarded\"],\"removal\":\"delete\",
  \"rows\":[
    {\"code\":\"A\",\"label\":\"mixed\",\"guarded\":\"blocked\",\"quota\":7,\"tags\":\"[0:1]={tag,tag}\"},
    {\"code\":\"B\",\"label\":\"new\"}
  ]
}"
test "$(dbadmin dataset diff - <<<"$projected_dataset")" = '{"insert":0,"update":1,"delete":0,"archive":0,"restore":0}'
lower_label='lower(label) AS label'
conflicting_label='CASE copy WHEN 1 THEN lower(label) ELSE upper(label) END AS label'
conflicting_projection="${projected_dataset/"$lower_label"/"$conflicting_label"}"
if observed=$(dbadmin dataset apply - <<<"$conflicting_projection" 2>&1); then
    echo 'DbAdmin unexpectedly accepted conflicting projections of one dataset key.' >&2
    exit 1
fi
[[ "$observed" == *'SQLSTATE 21000'* ]]
test "$(database -c 'SELECT label FROM protocol_projection.items WHERE code = $q$B$q$')" = old
bad_comparison='"label","guarded","quota","tags"'
projected_key="${projected_dataset/"$bad_comparison"/\"code\"}"
if observed=$(dbadmin dataset apply - <<<"$projected_key" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a projected dataset key.' >&2
    exit 1
fi
[[ "$observed" == *'cannot project dataset keys'* ]]
test "$(dbadmin dataset apply - <<<"$projected_dataset")" = '{"insert":0,"update":1,"delete":0,"archive":0,"restore":0}'
test "$(dbadmin dataset apply - <<<"$projected_dataset")" = '{"insert":0,"update":0,"delete":0,"archive":0,"restore":0}'
test "$(database -c 'SELECT code, label, guarded, quota, tags::text FROM protocol_projection.items ORDER BY code')" = $'A|MiXeD|keep|7|[3:4]={tag,tag}\nB|new||8|{}\nC|excluded|keep|9|{}'
echo 'PostgreSQL comparison projections passed typed output, stored-row protection, ambiguity, and idempotency checks.'

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_sources;
CREATE TABLE protocol_sources.alpha (id integer PRIMARY KEY, label text NOT NULL);
CREATE TABLE protocol_sources.beta (LIKE protocol_sources.alpha INCLUDING ALL);
CREATE TABLE protocol_sources.gamma (LIKE protocol_sources.alpha INCLUDING ALL);
CREATE TABLE protocol_sources.cleared (LIKE protocol_sources.alpha INCLUDING ALL);
CREATE TABLE protocol_sources.resolved (LIKE protocol_sources.alpha INCLUDING ALL);
INSERT INTO protocol_sources.alpha VALUES (1, 'original');
INSERT INTO protocol_sources.cleared VALUES (1, 'obsolete');
SQL
manifest=/dataset-fixtures/manifest.json
dataset_plan=$(dbadmin dataset plan update "$manifest")
[[ "$dataset_plan" == *'"table":"alpha","source":1,"summary":{"insert":0,"update":1,'* ]]
[[ "$dataset_plan" == *'"table":"cleared","source":1,"summary":{"insert":0,"update":0,"delete":1,'* ]]
[[ "$dataset_plan" == *'"table":"beta","source":3,'* && "$dataset_plan" == *'"table":"gamma","source":5,'* ]]
[[ "$dataset_plan" == *'"table":"resolved","source":6,'* ]]
test "$(database -c 'SELECT label FROM protocol_sources.alpha')" = original
test "$(database -c 'SELECT label FROM protocol_sources.cleared')" = obsolete
dbadmin dataset run install "$manifest" protocol_sources beta >/dev/null
test "$(database -c 'SELECT label FROM protocol_sources.beta')" = file
test "$(database -c 'SELECT count(*) FROM protocol_sources.gamma')" = 0
dbadmin dataset run install "$manifest" >/dev/null
test "$(database -c 'SELECT count(*) FROM protocol_sources.resolved')" = 0
database -c "UPDATE protocol_sources.alpha SET label = 'drift' WHERE id = 1" >/dev/null
dbadmin dataset run update "$manifest" >/dev/null
test "$(database -c 'SELECT label FROM protocol_sources.alpha')" = inline
test "$(database -c 'SELECT count(*) FROM protocol_sources.cleared')" = 0
test "$(database -c 'SELECT label FROM protocol_sources.gamma')" = directory
test "$(database -c 'SELECT label FROM protocol_sources.resolved')" = 'inline:update'
dataset_noop=$(dbadmin dataset run update "$manifest")
empty_summary='{"insert":0,"update":0,"delete":0,"archive":0,"restore":0}'
[[ "${dataset_noop//"$empty_summary"/}" != *'"insert":'* ]]
test "$dataset_noop" = "$(dbadmin dataset plan update "$manifest")"

if observed=$(dbadmin dataset run update - 2>&1 <<'JSON'
{
  "sources": [{"kind":"inline","tables":{"protocol_sources":{"alpha":[{"id":1,"label":"must roll back"}]}}}],
  "tables": [
    {"dataset":{"schema":"protocol_sources","table":"alpha"}},
    {"dataset":{"schema":"protocol_sources","table":"resolved","removal":"delete"}}
  ]
}
JSON
); then
    echo 'DbAdmin unexpectedly accepted a manifest without a source for its second table.' >&2
    exit 1
fi
[[ "$observed" == *'No dataset source provides protocol_sources.resolved'* ]]
test "$(database -c 'SELECT label FROM protocol_sources.alpha')" = inline
test "$(database -c 'SELECT label FROM protocol_sources.resolved')" = 'inline:update'
if observed=$(dbadmin dataset run update - 2>&1 <<'JSON'
{
  "sources":[
    {"kind":"inline","tables":{"protocol_sources":{"alpha":[{"id":1,"label":"must roll back"}]}}},
    {"kind":"query","tables":{"protocol_sources":{"resolved":"SELECT jsonb_build_object('id', 1)"}}},
    {"kind":"inline","tables":{"protocol_sources":{"resolved":[]}}}
  ],
  "tables":[
    {"dataset":{"schema":"protocol_sources","table":"alpha"}},
    {"dataset":{"schema":"protocol_sources","table":"resolved","removal":"delete"}}
  ]
}
JSON
); then
    echo 'DbAdmin unexpectedly fell back after a malformed dataset source.' >&2
    exit 1
fi
[[ "$observed" == *'source 2 for protocol_sources.resolved'* && "$observed" == *'return a JSON array of rows or null'* ]]
test "$(database -c 'SELECT label FROM protocol_sources.alpha')" = inline
test "$(database -c 'SELECT label FROM protocol_sources.resolved')" = 'inline:update'
echo 'PostgreSQL dataset sources passed priority, empty sources, actions, table selection, and atomic rollback checks.'

database <<'SQL' >/dev/null
CREATE TABLE "DbAdmin fixture".categories (id integer PRIMARY KEY, code text UNIQUE NOT NULL);
INSERT INTO "DbAdmin fixture".categories VALUES (10, 'first'), (20, 'second');
CREATE TABLE "DbAdmin fixture".catalogue (category integer PRIMARY KEY REFERENCES "DbAdmin fixture".categories, label text);
INSERT INTO "DbAdmin fixture".catalogue VALUES (10, 'old');
SQL
transformed='{
  "schema": "DbAdmin fixture", "table": "catalogue", "key": ["category"],
  "rows": [{"category": "first", "label": " O\u0027Brien %_ "}, {"category": "second", "label": " other "}],
  "transformers": {
    "category": "SELECT id FROM categories WHERE code = $1",
    "label": "SELECT trim($1)"
  }
}'
test "$(dbadmin dataset diff - <<<"$transformed")" = '{"insert":1,"update":1,"delete":0,"archive":0,"restore":0}'
test "$(database -c 'SELECT label FROM "DbAdmin fixture".catalogue WHERE category = 10')" = old
dbadmin dataset apply - <<<"$transformed" >/dev/null
test "$(dbadmin dataset apply - <<<"$transformed")" = '{"insert":0,"update":0,"delete":0,"archive":0,"restore":0}'
test "$(database -c 'SELECT label FROM "DbAdmin fixture".catalogue WHERE category = 10')" = "O'Brien %_"
bad_transform="${transformed/SELECT id FROM categories WHERE code = \$1/SELECT id FROM categories WHERE \$1 IS NOT NULL}"
if dbadmin dataset apply - <<<"$bad_transform"; then
    echo 'DbAdmin unexpectedly accepted an ambiguous scalar transformer.' >&2
    exit 1
fi
test "$(database -c 'SELECT count(*) FROM "DbAdmin fixture".catalogue')" = 2
transformed_export=$(dbadmin dataset export 'DbAdmin fixture' catalogue category --options - <<'JSON'
{"omit_columns":["label"],"transformers":{"category":"SELECT code FROM categories WHERE id = $1::integer"}}
JSON
)
[[ "$transformed_export" == *'"category": "first"'* && "$transformed_export" != *'"label"'* ]]
echo 'PostgreSQL dataset transformations passed for import, export, comparisons and invalid results.'

database <<'SQL' >/dev/null
CREATE TYPE "DbAdmin fixture".fixture_band AS ENUM ('ready', 'halted');
CREATE DOMAIN "DbAdmin fixture".bounded_scope AS integer[];
CREATE TABLE "DbAdmin fixture".bounded_arrays (
    natural_key integer[] PRIMARY KEY CHECK (array_position(natural_key, -1) IS NULL),
    scope "DbAdmin fixture".bounded_scope,
    bands "DbAdmin fixture".fixture_band[],
    notes jsonb
);
INSERT INTO "DbAdmin fixture".bounded_arrays VALUES
    ('[0:1]={1,2}', '[2:3]={7,8}', '[-1:0][4:5]={{ready,NULL},{halted,ready}}', '[1,2]'),
    ('[4:5]={1,2}', '[2:3]={7,8}', '{}', NULL),
    ('[6:7]={1,2}', '[0:1]={7,8}', '[0:0]={halted}', NULL);
SQL
database -c 'ALTER ROLE rust_test IN DATABASE rust_test SET array_nulls TO off' >/dev/null
test "$(database -c 'SHOW array_nulls')" = off
no_dataset_change='{"insert":0,"update":0,"delete":0,"archive":0,"restore":0}'
bounded_export=$(dbadmin dataset export 'DbAdmin fixture' bounded_arrays natural_key --options - <<'JSON'
{"filter":{"scope":"[2:3]={7,8}"}}
JSON
)
[[ "$bounded_export" == *'"[0:1]={1,2}"'* && "$bounded_export" == *'"[4:5]={1,2}"'* ]]
[[ "$bounded_export" != *'"[6:7]={1,2}"'* && "$bounded_export" == *'"[-1:0][4:5]={{ready,NULL},{halted,ready}}"'* ]]
[[ "$bounded_export" == *'"scope": "[2:3]={7,8}"'* && "$bounded_export" == *'"notes": ['* ]]
test "$(dbadmin dataset diff - <<<"$bounded_export")" = "$no_dataset_change"
bounded_merge='{
  "schema":"DbAdmin fixture","table":"bounded_arrays","key":["natural_key"],
  "filter":{"scope":"[2:3]={7,8}"},"removal":"delete",
  "rows":[
    {"natural_key":"[0:1]={1,2}","scope":"[2:3]={7,8}","bands":"[-2:-1][4:5]={{ready,NULL},{halted,ready}}"},
    {"natural_key":"[12:13]={1,2}","scope":"[2:3]={7,8}","bands":["halted",null]}
  ]
}'
bounded_summary='{"insert":1,"update":1,"delete":1,"archive":0,"restore":0}'
test "$(dbadmin dataset diff - <<<"$bounded_merge")" = "$bounded_summary"
valid_array_key='"[12:13]={1,2}"'
invalid_array_key='"[12:13]={-1,2}"'
invalid_bounded_merge="${bounded_merge/"$valid_array_key"/"$invalid_array_key"}"
if observed=$(dbadmin dataset apply - <<<"$invalid_bounded_merge" 2>&1); then
    echo 'DbAdmin unexpectedly accepted an invalid array key in a dataset.' >&2
    exit 1
fi
if [[ "$observed" != *'SQLSTATE 23514'* ]]; then
    printf 'Expected the INSERT check constraint to reject the dataset: %s\n' "$observed" >&2
    exit 1
fi
test "$(dbadmin dataset export 'DbAdmin fixture' bounded_arrays natural_key --options - <<'JSON'
{"filter":{"scope":"[2:3]={7,8}"}}
JSON
)" = "$bounded_export"
test "$(dbadmin dataset apply - <<<"$bounded_merge")" = "$bounded_summary"
test "$(dbadmin dataset apply - <<<"$bounded_merge")" = "$no_dataset_change"
test "$(database -c '
    SELECT natural_key::text, scope::text, bands::text
    FROM "DbAdmin fixture".bounded_arrays ORDER BY array_lower(natural_key, 1)
')" = $'[0:1]={1,2}|[2:3]={7,8}|[-2:-1][4:5]={{ready,NULL},{halted,ready}}\n[6:7]={1,2}|[0:1]={7,8}|[0:0]={halted}\n[12:13]={1,2}|[2:3]={7,8}|{halted,NULL}'

transformed_bound='{
  "schema":"DbAdmin fixture","table":"bounded_arrays","key":["natural_key"],
  "rows":[{"natural_key":"[12:13]={1,2}","bands":"ready"}],
  "transformers":{"bands":"SELECT array_fill($1::fixture_band, ARRAY[2], ARRAY[-3])"}
}'
test "$(dbadmin dataset apply - <<<"$transformed_bound")" = '{"insert":0,"update":1,"delete":0,"archive":0,"restore":0}'
test "$(dbadmin dataset apply - <<<"$transformed_bound")" = "$no_dataset_change"
test "$(database -c 'SELECT bands::text FROM "DbAdmin fixture".bounded_arrays WHERE array_lower(natural_key, 1) = 12')" = '[-3:-2]={ready,ready}'
transformed_json=$(dbadmin dataset export 'DbAdmin fixture' bounded_arrays natural_key --options - <<'JSON'
{"filter":{"natural_key":"[0:1]={1,2}"},"transformers":{"notes":"SELECT $1::jsonb"}}
JSON
)
[[ "$transformed_json" == *'"notes": ['* ]]
database -c 'ALTER ROLE rust_test IN DATABASE rust_test RESET array_nulls' >/dev/null
echo 'PostgreSQL datasets preserve array bounds in keys, filters, transformed values, and transactional writes.'

database <<'SQL' >/dev/null
CREATE TABLE "DbAdmin fixture".amounts (code numeric PRIMARY KEY, label text NOT NULL);
INSERT INTO "DbAdmin fixture".amounts VALUES (1.00, 'old');
SQL
numeric_keys='{
  "schema": "DbAdmin fixture", "table": "amounts", "key": ["code"],
  "rows": [{"code": 1.0, "label": "updated"}], "removal": "delete"
}'
test "$(dbadmin dataset diff - <<<"$numeric_keys")" = '{"insert":0,"update":1,"delete":0,"archive":0,"restore":0}'
dbadmin dataset apply - <<<"$numeric_keys" >/dev/null
test "$(database -c 'SELECT code::text, label FROM "DbAdmin fixture".amounts')" = '1.00|updated'
duplicate_keys='{
  "schema": "DbAdmin fixture", "table": "amounts", "key": ["code"],
  "rows": [{"code": 1.0, "label": "same"}, {"code": 1.00, "label": "duplicate"}]
}'
if dbadmin dataset apply - <<<"$duplicate_keys"; then
    echo 'DbAdmin unexpectedly accepted duplicate PostgreSQL numeric keys with different scales.' >&2
    exit 1
fi
test "$(database -c 'SELECT label FROM "DbAdmin fixture".amounts')" = updated

database <<'SQL' >/dev/null
INSERT INTO "DbAdmin fixture".sensor (reading) VALUES (1234567890.123456789012345678901234567890);
SELECT nextval('"DbAdmin fixture".ticket');
SQL
backup_ddl=$(dbadmin ddl export 'DbAdmin fixture')
backup=$(dbadmin backup save 'DbAdmin fixture')
if dbadmin backup restore - <<<"$backup"; then
    echo 'DbAdmin unexpectedly accepted a restore over an occupied schema.' >&2
    exit 1
fi
database -c 'DROP SCHEMA "DbAdmin fixture" CASCADE' >/dev/null 2>&1
test "$(dbadmin backup restore - <<<"$backup")" = '{"verdict":"restored"}'
test "$(dbadmin ddl export 'DbAdmin fixture')" = "$backup_ddl"
test "$(database -c 'SELECT id, reading FROM "DbAdmin fixture".sensor')" = '13|1234567890.123456789012345678901234567890'
test "$(database -c "SELECT nextval('\"DbAdmin fixture\".sensor_counter'), nextval('\"DbAdmin fixture\".ticket')")" = '16|12'
test "$(database -c 'SELECT total FROM "DbAdmin fixture".a_total')" = 2
test "$(database -c 'SELECT count(*) FROM "DbAdmin fixture".inventory')" = 4
echo 'PostgreSQL JSON backup and restoration preserved rows, numeric precision, identities, and sequence state.'

database -c 'CREATE DATABASE rust_peer' >/dev/null
peer_dbadmin() {
    "${compose[@]}" exec -T -e POSTGRES_DB=rust_peer backend galaris-backend dbadmin "$@"
}
database -d rust_peer <<'SQL' >/dev/null
CREATE TABLE public.unported_resource (id integer PRIMARY KEY);
INSERT INTO public.unported_resource VALUES (17);
CREATE TABLE public.params (name varchar(100) PRIMARY KEY, value text);
INSERT INTO public.params VALUES ('SYNTHETIC_KEEP', 'existing');
SQL
test "$(peer_dbadmin ddl models)" = "$model_ddl"
[[ "$(peer_dbadmin ddl diff - <<<"$model_ddl")" == *'CREATE TABLE'* ]]
[[ "$(peer_dbadmin ddl apply - <<<"$model_ddl")" == *'ADD COLUMN'* ]]
[[ "$(peer_dbadmin ddl diff - <<<"$model_ddl")" == *'"steps": []'* ]]
test "$(database -d rust_peer -c 'SELECT id FROM public.unported_resource')" = 17
test "$(database -d rust_peer -c "SELECT value FROM public.params WHERE name = 'SYNTHETIC_KEEP'")" = existing
[[ "$(peer_dbadmin synchronize --mode test)" == *'"verdict":"converged"'*'"schema_changed":false'* ]]
echo 'Rust module schemas generated reusable JSON independently of live database drift.'

peer_database_url='postgres://rust_test:synthetic%40rust%3Atest%2Fonly@postgres:5432/rust_peer'
with_peer_database() {
    "${compose[@]}" exec -T -e "DBADMIN_PEER_DATABASE_URL=$peer_database_url" backend galaris-backend dbadmin "$@"
}
copy_dbadmin() {
    with_peer_database backup "$@"
}
test "$(copy_dbadmin copy-to 'DbAdmin fixture')" = '{"verdict":"copied"}'
test "$(database -d rust_peer -c 'SELECT count(*) FROM "DbAdmin fixture".inventory')" = 4
database -c 'DROP SCHEMA "DbAdmin fixture" CASCADE' >/dev/null 2>&1
test "$(copy_dbadmin copy-from 'DbAdmin fixture')" = '{"verdict":"copied"}'
test "$(dbadmin ddl export 'DbAdmin fixture')" = "$backup_ddl"

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_archive_filter;
SET search_path = protocol_archive_filter;
CREATE TABLE entries_kept (id serial PRIMARY KEY, label text NOT NULL);
CREATE INDEX kept_label ON entries_kept(label);
INSERT INTO entries_kept (label) VALUES ('selected');
SELECT nextval('entries_kept_id_seq');
CREATE TABLE entries_private (id serial PRIMARY KEY, label text NOT NULL);
CREATE INDEX private_label ON entries_private(label);
INSERT INTO entries_private (label) VALUES ('excluded row');
CREATE TYPE state AS ENUM ('ready');
CREATE TABLE lookup (status state NOT NULL);
CREATE FUNCTION keep() RETURNS integer LANGUAGE sql AS 'SELECT 19';
CREATE FUNCTION omit() RETURNS integer LANGUAGE sql AS 'SELECT -1';
SQL
archive_filter='{
  "table":{"includes":"entries_%","excludes":"entries_private"},
  "function":"keep",
  "table_dependencies":true
}'
archive_selection=$(dbadmin backup save protocol_archive_filter --filters - <<<"$archive_filter")
[[ "$archive_selection" == *'kept_label'* && "$archive_selection" == *'"selected"'* ]]
[[ "$archive_selection" != *'entries_private'* && "$archive_selection" != *'private_label'* &&
   "$archive_selection" != *'excluded row'* && "$archive_selection" != *'omit()'* ]]
if archive_error=$(dbadmin backup save protocol_archive_filter --filters - <<<'{"explicit":true,"table":"missing"}' 2>&1); then
    echo 'DbAdmin unexpectedly accepted an empty backup selection.' >&2
    exit 1
fi
[[ "$archive_error" == *'No PostgreSQL objects matched the backup filters'* ]]
if archive_error=$(copy_dbadmin copy-to protocol_archive_filter --filters - <<<'{"explicit":true,"table":"lookup"}' 2>&1); then
    echo 'DbAdmin unexpectedly copied a table whose required type was excluded.' >&2
    exit 1
fi
[[ "$archive_error" == *'SQLSTATE 42704'* ]]
test "$(database -d rust_peer -c "SELECT to_regnamespace('protocol_archive_filter') IS NULL")" = t
test "$(peer_dbadmin backup restore - <<<"$archive_selection")" = '{"verdict":"restored"}'
test "$(database -d rust_peer -c "SELECT label FROM protocol_archive_filter.entries_kept")" = selected
test "$(database -d rust_peer -c "SELECT to_regclass('protocol_archive_filter.entries_private') IS NULL")" = t
database -d rust_peer -c 'DROP SCHEMA protocol_archive_filter CASCADE' >/dev/null 2>&1
test "$(copy_dbadmin copy-to protocol_archive_filter --filters - <<<"$archive_filter")" = '{"verdict":"copied"}'
test "$(database -d rust_peer -c 'SELECT id, label, protocol_archive_filter.keep() FROM protocol_archive_filter.entries_kept')" = '1|selected|19'
test "$(database -d rust_peer -c "SELECT nextval('protocol_archive_filter.entries_kept_id_seq'),
    to_regclass('protocol_archive_filter.entries_private') IS NULL,
    to_regprocedure('protocol_archive_filter.omit()') IS NULL")" = '3|t|t'
test "$(database -c 'SELECT label FROM protocol_archive_filter.entries_private')" = 'excluded row'
database -d rust_peer -c 'DROP SCHEMA protocol_archive_filter CASCADE' >/dev/null 2>&1
peer_restore_with() {
    local archive=$1
    shift
    "${compose[@]}" exec -T -e POSTGRES_DB=rust_peer backend bash -ec '
        archive=$1
        shift
        exec galaris-backend dbadmin backup restore /dev/fd/3 "$@" 3< <(printf "%s" "$archive")
    ' _ "$archive" "$@"
}
archive_full=$(dbadmin backup save protocol_archive_filter)
if archive_error=$(peer_restore_with "$archive_full" --filters - <<<'{"explicit":true,"table":"lookup"}' 2>&1); then
    echo 'DbAdmin unexpectedly restored a table whose required type was excluded.' >&2
    exit 1
fi
[[ "$archive_error" == *'SQLSTATE 42704'* ]]
test "$(database -d rust_peer -c "SELECT to_regnamespace('protocol_archive_filter') IS NULL")" = t
test "$(peer_restore_with "$archive_full" --filters - <<<"$archive_filter")" = '{"verdict":"restored"}'
test "$(database -d rust_peer -c "SELECT label FROM protocol_archive_filter.entries_kept")" = selected
test "$(database -d rust_peer -c "SELECT nextval('protocol_archive_filter.entries_kept_id_seq'),
    to_regclass('protocol_archive_filter.entries_private') IS NULL,
    to_regclass('protocol_archive_filter.entries_private_id_seq') IS NULL")" = '3|t|t'
echo 'PostgreSQL backup, copy, and restore filters passed object, row, and sequence scope and dependency rollback.'

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_archive_transform;
SET search_path = protocol_archive_transform;
CREATE TABLE entries (
    id integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    label text NOT NULL,
    category integer NOT NULL DEFAULT 9,
    tags integer[] NOT NULL
);
INSERT INTO entries(label, category, tags) VALUES
    ('kept', 1, '[0:1]={1,2}'), ('skip', 2, '{3}'), ('next', 3, '[0:1]={4,5}');
CREATE TABLE unchanged (id serial PRIMARY KEY);
INSERT INTO unchanged VALUES (50);
CREATE TABLE transform_audit (value integer);
CREATE FUNCTION record_effect() RETURNS jsonb LANGUAGE plpgsql AS
    'BEGIN INSERT INTO protocol_archive_transform.transform_audit VALUES (1); RETURN NULL; END';
SQL
transform_manifest=$(cat <<'JSON'
{"protocol_archive_transform":{"entries":
  "SELECT CASE input.row->>'label' WHEN 'skip' THEN NULL WHEN 'next' THEN (input.row - 'id' - 'category') || jsonb_build_object('label', 'generated') ELSE input.row || jsonb_build_object('id', 40, 'label', 'converted') END"}}
JSON
)
if archive_error=$(dbadmin backup save protocol_archive_transform --transforms - <<<'{"protocol_archive_transform":{"entries":"SELECT record_effect()"}}' 2>&1); then
    echo 'DbAdmin unexpectedly let a backup transform write to the source.' >&2
    exit 1
fi
[[ "$archive_error" == *'SQLSTATE 25006'* ]]
test "$(database -c 'SELECT count(*) FROM protocol_archive_transform.transform_audit')" = 0
transform_full=$(dbadmin backup save protocol_archive_transform)
transform_saved=$(dbadmin backup save protocol_archive_transform --transforms - <<<"$transform_manifest")
[[ "$transform_saved" == *'"transformed_tables":{"protocol_archive_transform":["entries"]}'* &&
   "$transform_saved" != *'"label":"skip"'* ]]

if archive_error=$(peer_restore_with "$transform_full" --transforms - <<<'{"protocol_archive_transform":{"entries":"SELECT input.row FROM generate_series(1,2)"}}' 2>&1); then
    echo 'DbAdmin unexpectedly accepted more than one result per restored row.' >&2
    exit 1
fi
[[ "$archive_error" == *'SQLSTATE 21000'* ]]
test "$(database -d rust_peer -c "SELECT to_regnamespace('protocol_archive_transform') IS NULL")" = t
archive_transformed_rows="SELECT id, label, category, array_dims(tags) FROM protocol_archive_transform.entries ORDER BY id"
expected_transformed_rows=$'4|generated|9|[0:1]\n40|converted|1|[0:1]'
test "$(peer_restore_with "$transform_full" --transforms - <<<"$transform_manifest")" = '{"verdict":"restored"}'
test "$(database -d rust_peer -c "$archive_transformed_rows")" = "$expected_transformed_rows"
test "$(database -d rust_peer -c "SELECT nextval('protocol_archive_transform.entries_id_seq'),
    nextval('protocol_archive_transform.unchanged_id_seq')")" = '41|1'
database -d rust_peer -c 'DROP SCHEMA protocol_archive_transform CASCADE' >/dev/null 2>&1

test "$(peer_dbadmin backup restore - <<<"$transform_saved")" = '{"verdict":"restored"}'
test "$(database -d rust_peer -c "$archive_transformed_rows")" = "$expected_transformed_rows"
database -d rust_peer -c 'DROP SCHEMA protocol_archive_transform CASCADE' >/dev/null 2>&1
test "$(copy_dbadmin copy-to protocol_archive_transform --transforms - <<<"$transform_manifest")" = '{"verdict":"copied"}'
test "$(database -d rust_peer -c "$archive_transformed_rows")" = "$expected_transformed_rows"
test "$(database -c 'SELECT id, label FROM protocol_archive_transform.entries ORDER BY id')" = $'1|kept\n2|skip\n3|next'
echo 'PostgreSQL backup, copy, and restore transforms passed row changes and omission, defaults, typed arrays, sequence repair, and rollback.'

database <<'SQL' >/dev/null
CREATE SCHEMA "DbAdmin tables";
CREATE TABLE "DbAdmin tables"."order.items" (
    id integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    label text NOT NULL DEFAULT 'default' UNIQUE,
    note text,
    amount numeric(42,19) NOT NULL DEFAULT 0,
    flags integer[] NOT NULL DEFAULT '{}',
    doubled integer GENERATED ALWAYS AS (id * 2) STORED
);
CREATE TABLE "DbAdmin tables".notes (code text PRIMARY KEY, title text NOT NULL, removed timestamptz);
INSERT INTO "DbAdmin tables".notes VALUES ('keep','Reference',NULL), ('old','Archived',now());
CREATE ROLE protocol_table_reader LOGIN PASSWORD 'synthetic-only table reader';
GRANT USAGE ON SCHEMA "DbAdmin tables" TO protocol_table_reader;
GRANT SELECT ON "DbAdmin tables"."order.items" TO protocol_table_reader;
SQL
table_admin() {
    local operation=$1
    shift
    dbadmin table "$operation" 'DbAdmin tables' order.items "$@"
}
typed_insert=$(table_admin insert - <<<'{"label":"alpha","amount":1234567890123456789.1234567890123456789,"flags":"[0:1]={1,2}"}')
[[ "$typed_insert" == *'"id":1'* && "$typed_insert" == *'"doubled":2'* &&
   "$typed_insert" == *'"amount":1234567890123456789.1234567890123456789'* &&
   "$typed_insert" == *'"flags":"[0:1]={1,2}"'* ]]
[[ "$(table_admin insert - <<<'{"label":"beta","note":"retained"}')" == *'"id":2'* ]]
test "$(table_admin select - <<<'{"where":{"flags":"[0:1]={1,2}","note":null}}')" = "$typed_insert"
test "$(table_admin select - <<<'{"order_by":[{"column":"id","descending":true}],"offset":1,"limit":1}')" = "$typed_insert"
updated_item=$(table_admin update - <<<'{"where":{"id":1,"note":null},"values":{"note":"updated"}}')
[[ "$updated_item" == *'"id":1'* && "$updated_item" == *'"note":"updated"'* ]]
if table_failure=$(table_admin update - <<<'{"where":{},"values":{"label":"duplicate"}}' 2>&1); then
    echo 'DbAdmin unexpectedly committed a table update that violates uniqueness.' >&2
    exit 1
fi
[[ "$table_failure" == *'SQLSTATE 23505'* ]]
test "$(database -c 'SELECT label, note FROM "DbAdmin tables"."order.items" ORDER BY id')" = $'alpha|updated\nbeta|retained'
if table_failure=$("${compose[@]}" exec -T -e POSTGRES_USER=protocol_table_reader \
    -e 'POSTGRES_PASSWORD=synthetic-only table reader' backend galaris-backend dbadmin \
    table delete 'DbAdmin tables' order.items - <<<'{"where":{"id":1}}' 2>&1); then
    echo 'DbAdmin unexpectedly let a read-only role delete a table row.' >&2
    exit 1
fi
[[ "$table_failure" == *'SQLSTATE 42501'* ]]

transformed_export=$(dbadmin dataset export 'DbAdmin tables' order.items id --options - <<'JSON'
{"row_transform":"SELECT CASE WHEN input.row->>'label' = 'beta' THEN NULL ELSE input.row || jsonb_build_object('label', 'exported') END"}
JSON
)
[[ "$transformed_export" == *'"label": "exported"'* &&
   "$transformed_export" == *'[0:1]={1,2}'* && "$transformed_export" != *'"label": "beta"'* ]]
if export_error=$(dbadmin dataset export 'DbAdmin tables' order.items id --options - 2>&1 <<'JSON'
{"row_transform":"SELECT input.row || jsonb_build_object('id', CASE WHEN input.row->>'id' = '1' THEN '001' ELSE '1' END)"}
JSON
); then
    echo 'DbAdmin unexpectedly exported duplicate transformed PostgreSQL keys.' >&2
    exit 1
fi
[[ "$export_error" == *'Duplicate source key in dataset'* ]]

make_manifest=$(cat <<'JSON'
{"tables":[
  {"schema":"DbAdmin tables","table":"order.items","options":{"omit_columns":["note"]}},
  {"schema":"DbAdmin tables","table":"notes","options":{"archived_at":"removed","omit_columns":["removed"]}}
]}
JSON
)
make_source=$(dbadmin dataset make - <<<"$make_manifest")
[[ "$make_source" == *'"order.items"'* && "$make_source" == *'[0:1]={1,2}'* &&
   "$make_source" == *'"Reference"'* && "$make_source" != *'"Archived"'* &&
   "$make_source" != *'"doubled"'* && "$make_source" != *'"note"'* ]]
test "$(dbadmin dataset make - --output-dir /dataset-generated/reference <<<"$make_manifest")" = '{"verdict":"written"}'
if directory_error=$(dbadmin dataset make - --output-dir /dataset-generated/reference <<<"$make_manifest" 2>&1); then
    echo 'DbAdmin unexpectedly replaced an existing dataset directory.' >&2
    exit 1
fi
[[ "$directory_error" == *'Dataset export destination already exists'* ]]
[[ "$(table_admin delete - <<<'{"where":{"id":2}}')" == *'"id":2'* ]]
test "$(table_admin select - <<<'{"where":{"id":2}}')" = '[]'
make_targets='[{"dataset":{"schema":"DbAdmin tables","table":"order.items"}},
               {"dataset":{"schema":"DbAdmin tables","table":"notes"}}]'
make_import="{\"sources\":[{\"kind\":\"directory\",\"path\":\"/dataset-generated/reference\"}],
  \"tables\":$make_targets}"
dbadmin dataset run update - <<<"$make_import" >/dev/null
test "$(database -c 'SELECT id, label, note FROM "DbAdmin tables"."order.items" ORDER BY id')" = $'1|alpha|updated\n2|beta|'
make_inline="{\"sources\":[{\"kind\":\"inline\",\"tables\":$make_source}],\"tables\":$make_targets}"
[[ "$(dbadmin dataset plan update - <<<"$make_inline")" != *'"insert":1'* ]]

database -c 'CREATE TABLE "DbAdmin tables".ref_items(item integer REFERENCES "DbAdmin tables"."order.items"(id))' >/dev/null
if table_failure=$(table_admin truncate --restart-identity 2>&1); then
    echo 'DbAdmin unexpectedly truncated a table referenced by a foreign key.' >&2
    exit 1
fi
[[ "$table_failure" == *'SQLSTATE 0A000'* ]]
test "$(database -c 'SELECT count(*) FROM "DbAdmin tables"."order.items"')" = 2
database -c 'DROP TABLE "DbAdmin tables".ref_items' >/dev/null
test "$(table_admin truncate --restart-identity)" = '[]'
test "$(table_admin select)" = '[]'
[[ "$(table_admin insert - <<<'{}')" == *'"id":1'*'"label":"default"'* ]]
test "$(database -c 'SELECT count(*) FROM "DbAdmin tables".notes')" = 2
echo 'PostgreSQL table operations and multi-table dataset generation passed typed data, privileges, rollback, defaults and replay.'

source back/tests/dbadmin/table-query.sh
source back/tests/dbadmin/table-ndjson.sh
source back/tests/dbadmin/table-select-formats.sh
source back/tests/dbadmin/table-load.sh
table_peer_dbadmin() {
    with_peer_database table "$@"
}
source back/tests/dbadmin/table-copy.sh
table_transform_dbadmin() {
    local transform=$1
    shift
    "${compose[@]}" exec -T -e "DBADMIN_PEER_DATABASE_URL=$peer_database_url" backend bash -ec '
        transform=$1
        shift
        exec galaris-backend dbadmin table "$@" --row-transform /dev/fd/3 3< <(printf "%s" "$transform")
    ' _ "$transform" "$@"
}
source back/tests/dbadmin/table-row-transform.sh

source back/tests/dbadmin/table-audit.sh
source back/tests/dbadmin/table-legacy-id.sh
source back/tests/dbadmin/table-transfer-metadata.sh
source back/tests/dbadmin/sparse-domain.sh
source back/tests/dbadmin/large-objects.sh

database -c 'CREATE TABLE "DbAdmin fixture".release_fixture(id integer PRIMARY KEY, label text NOT NULL)' >/dev/null
release_ddl=$(dbadmin ddl export 'DbAdmin fixture')
database -c 'DROP TABLE "DbAdmin fixture".release_fixture' >/dev/null
release="${release_ddl%\}}, \"datasets\": [{
  \"schema\": \"DbAdmin fixture\", \"table\": \"release_fixture\", \"key\": [\"id\"],
  \"rows\": [{\"id\": 1, \"label\": \"seeded\"}]
}]}"
if dbadmin ddl apply - <<<"${release/\"id\": 1/\"id\": \"bad\"}"; then
    echo 'DbAdmin unexpectedly accepted a failed dataset in a release.' >&2
    exit 1
fi
test "$(database -c "SELECT to_regclass('\"DbAdmin fixture\".release_fixture') IS NULL")" = t
dbadmin ddl apply - <<<"$release" >/dev/null
dbadmin ddl apply - <<<"$release" >/dev/null
test "$(database -c 'SELECT id, label FROM "DbAdmin fixture".release_fixture')" = '1|seeded'
echo 'PostgreSQL database copy and atomic DDL with datasets passed.'

database <<'SQL' >/dev/null
CREATE TABLE unported_resource (id integer PRIMARY KEY);
INSERT INTO unported_resource VALUES (17);
CREATE TABLE params (name varchar(100) PRIMARY KEY, value text);
INSERT INTO params(name, value) VALUES ('PLATFORM_SMTP_USERNAME', 'synthetic-existing-user');
SQL
preview=$(dbadmin synchronize --mode test --dry-run)
[[ "$preview" == *'"schema_changed":true'* ]]
test "$(database -c "SELECT to_regclass('public.users') IS NULL")" = t
test "$(database -c "SELECT count(*) FROM information_schema.columns WHERE table_name = 'params' AND column_name = 'default_digest'")" = 0
first=$(dbadmin synchronize --mode test)
[[ "$first" == *'"verdict":"converged"'* && "$first" == *'"schema_changed":true'* ]]
database -c "INSERT INTO public.file_stores(id, code) VALUES ('71000000-0000-4000-8000-000000000001', 'disk') ON CONFLICT(code) DO NOTHING" >/dev/null
test "$(database -c "
    SELECT to_regclass('public.agent_groups') IS NOT NULL
       AND to_regclass('public.files') IS NOT NULL
       AND to_regclass('public.agents') IS NOT NULL
       AND to_regclass('public.process_definitions') IS NOT NULL
       AND to_regclass('public.hermes_agent_configs') IS NULL
       AND to_regclass('public.mail_inbound_receipts') IS NOT NULL")" = t
test "$(database -c "
    SELECT condeferrable AND condeferred
    FROM pg_constraint WHERE conrelid = 'public.documents'::regclass
      AND conname = 'fk_documents_share_kind'")" = t
test "$(database -c "
    SELECT attidentity FROM pg_attribute WHERE attrelid = 'public.messenger_messages'::regclass
      AND attname = 'journal_position'")" = d
test "$(database -c "
    SELECT attgenerated FROM pg_attribute WHERE attrelid = 'public.memory_items'::regclass
      AND attname = 'search_vector_folded'")" = s
test "$(database -c "
    SELECT indexdef LIKE '%USING gin%gin_trgm_ops%'
    FROM pg_indexes WHERE schemaname = 'public' AND indexname = 'ix_memory_items_title_trgm'")" = t
test "$(database -c "
    SELECT count(*) FROM privileges p
    JOIN role_privileges rp ON rp.privilege_id = p.id
    JOIN roles r ON r.id = rp.role_id
    WHERE r.code = 'admin' AND p.code IN ('TEAM_ACCESS', 'BROWSER_CONFIG_ACCESS', 'PROCESS_READ', 'MAIL_ACCESS')")" = 4
[[ "$(dbadmin ddl diff - <<<"$model_ddl")" == *'"steps": []'* ]]
test "$(database -c 'SELECT id FROM unported_resource')" = 17
test "$(database -c "SELECT value FROM params WHERE name = 'PLATFORM_SMTP_USERNAME'")" = synthetic-existing-user
source back/tests/dbadmin/serial-sequence-aliases.sh
source back/tests/dbadmin/final-convergence.sh
source back/tests/dbadmin/privilege-lists.sh
source back/tests/dbadmin/project.sh
source back/tests/dbadmin/module-actions.sh
source back/tests/dbadmin/document-capabilities.sh
source back/tests/dbadmin/mail-module-actions.sh
source back/tests/dbadmin/service-naming.sh
source back/tests/dbadmin/connection-singleton.sh
source back/tests/dbadmin/calendar-module-actions.sh
source back/tests/dbadmin/work-domain.sh
source back/tests/dbadmin/document-formats.sh
source back/tests/dbadmin/harness-retirement.sh
if [[ "$scope" == "--dbadmin" ]]; then
    source back/tests/dbadmin/interruption.sh
    dbadmin_interruption_test "$(docker inspect --format '{{.Image}}' "$("${compose[@]}" ps -q backend)")"
fi
previous_key=$(database -c "SELECT value FROM params WHERE name = 'AUTH_SECRET_KEY'")
[[ "$previous_key" == gAAAA* ]]
database -c 'ALTER TABLE public.users REPLICA IDENTITY FULL' >/dev/null
database -c 'CREATE STATISTICS public.external_user_statistics ON email, is_active FROM public.users' >/dev/null
database -c 'GRANT CREATE ON SCHEMA public TO protocol_namespace_reader' >/dev/null
[[ "$(dbadmin ddl diff - <<<"$model_ddl")" == *'"steps": []'* ]]
second=$(dbadmin synchronize --mode test)
[[ "$second" == *'"verdict":"converged"'* && "$second" == *'"schema_changed":false'* ]]
test "$(database -c "SELECT relreplident FROM pg_class WHERE oid = 'public.users'::regclass")" = f
test "$(database -c "SELECT count(*) FROM pg_statistic_ext WHERE stxname = 'external_user_statistics'")" = 1
test "$(database -c "SELECT has_schema_privilege('protocol_namespace_reader', 'public', 'CREATE')")" = t
test "$(database -c "SELECT value FROM params WHERE name = 'AUTH_SECRET_KEY'")" = "$previous_key"
dbadmin verify-online
if "${compose[@]}" exec -T -e ENCRYPTION_MASTER_KEY='a different synthetic master key for rejection' backend \
    galaris-backend dbadmin synchronize --mode test; then
    echo 'DbAdmin unexpectedly accepted a different master key.' >&2
    exit 1
fi
test "$(database -c "SELECT value FROM params WHERE name = 'AUTH_SECRET_KEY'")" = "$previous_key"

# Keep background workers offline until schema and data migration tests finish.
# The server's multimedia worker needs a managed FileStore for readiness.
compose+=(-f back/tests/compose/document.yaml)
disk_store=$(database -c "SELECT id FROM public.file_stores WHERE code='disk'")
"${compose[@]}" up --no-build --detach --wait --wait-timeout 60 backend
"${compose[@]}" exec -T backend sh -ec 'printf "%s\n" "$1" > "$GALARIS_FILE_ROOT/.store-uuid"' _ "$disk_store"
for ((attempt=0; attempt<30; attempt++)); do
    if request --fail "$base/ready" | jq -e '.status == "ready"' >/dev/null; then break; fi
    sleep 1
done
test "$(request --fail "$base")" = '{"status":"ok"}'
assert_readiness 200 ready ok
backend=$("${compose[@]}" ps -q backend)
"${compose[@]}" stop postgres
assert_readiness 503 not_ready error
test "$(request --fail "$base/live")" = '{"status":"ok"}'

"${compose[@]}" up --detach --wait --wait-timeout 60 postgres backend
assert_readiness 200 ready ok
test "$("${compose[@]}" ps -q backend)" = "$backend"
echo 'Rust HTTP probes passed with PostgreSQL available, unavailable, and restored.'
source back/tests/webhook-retired.sh
assert_legacy_webhook_retired http://127.0.0.1:8000
database <<'SQL' >/dev/null
-- The historical PyJWT below names user 2. Earlier fixtures consume sequence
-- values even when their transactions roll back.
INSERT INTO users (id, email, hashed_password, is_active)
VALUES (910000099, 'reader@example.invalid', 'synthetic', true), (2, 'operator@example.invalid', 'synthetic', true);
INSERT INTO user_tokens(user_id, token_encrypted, token_hash, enabled)
SELECT id, 'synthetic', encode(sha256(convert_to('ut_' || split_part(email, '@', 1), 'UTF8')), 'hex'), true
FROM users WHERE email IN ('reader@example.invalid', 'operator@example.invalid');
INSERT INTO assignments (user_id, role_id, is_default) SELECT users.id, roles.id, true FROM users CROSS JOIN roles
WHERE users.email = 'operator@example.invalid' AND roles.code = 'admin';
SQL
origin=http://127.0.0.1:8000
test "$(request -o /dev/null -w '%{http_code}' "$origin/api/auth/me")" = 401
[[ "$(request --fail -H 'Authorization: Bearer ut_reader' "$origin/api/auth/me")" == *'"email":"reader@example.invalid"'* ]]
test "$(request -o /dev/null -w '%{http_code}' -H 'Authorization: Bearer ut_reader' "$origin/api/authorize/roles")" = 403
[[ "$(request --fail -H 'Authorization: Bearer ut_operator' "$origin/api/authorize/roles")" == *'"code":"admin"'* ]]
secret_response=$(request --fail -X PUT -H 'Authorization: Bearer ut_operator' -H 'Content-Type: application/json' \
    -d '{"value":"synthetic SMTP credential"}' "$origin/api/params/PLATFORM_SMTP_PASSWORD")
[[ "$secret_response" == *'"value":null'* && "$secret_response" == *'"configured":true'* && "$secret_response" != *'synthetic SMTP credential'* ]]
stored_smtp=$(database -c "SELECT value FROM params WHERE name = 'PLATFORM_SMTP_PASSWORD'")
[[ "$stored_smtp" == gAAAA* && "$stored_smtp" != *'synthetic SMTP credential'* ]]
masked_parameters=$(request --fail -H 'Authorization: Bearer ut_operator' "$origin/api/params")
[[ "$masked_parameters" == *'"name":"PLATFORM_SMTP_PASSWORD","value":null,"secret":true,"configured":true'* && "$masked_parameters" != *'AUTH_SECRET_KEY'* ]]

# The signing key was encrypted by Python Fernet and the access JWT was signed by PyJWT.
database <<'SQL' >/dev/null
UPDATE params SET value = 'gAAAAABrFDXnUCCPTwvEAHSvFUTISFUoEyexAtLqD4TdxlFyg4m4iVEkLLhhl6MuZSge-rNAYPHs6Gcmdqm2BM0WE_H3hfoVubC4p3I2Eodr78Se-uNIviK_nsqzUjF4ALHVt1PZig2I'
WHERE name = 'AUTH_SECRET_KEY';
INSERT INTO user_refresh_sessions(user_id, family_id, token_hash, expires_at)
SELECT id, '00000000-0000-4000-8000-000000000001', encode(sha256(convert_to('previous-synthetic-cookie', 'UTF8')), 'hex'), now() + interval '1 day' FROM users WHERE email = 'operator@example.invalid';
SQL
py_jwt='eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiJvcGVyYXRvckBleGFtcGxlLmludmFsaWQiLCJ1c2VyX2lkIjoyLCJyb2xlX2lkIjoxLCJzZXNzaW9uX2ZhbWlseSI6IjAwMDAwMDAwLTAwMDAtNDAwMC04MDAwLTAwMDAwMDAwMDAwMSIsImV4cCI6NDA3MDkwODgwMH0.oJevkdFBpdf12CYkMHYevnKJ8dbPWlc0V6y9HAg4Q-w'
[[ "$(request --fail -H "Authorization: Bearer $py_jwt" "$origin/api/auth/me")" == *'"email":"operator@example.invalid"'* ]]
test "$(request -o /dev/null -w '%{http_code}' -H 'Authorization: Bearer ut_operator' "$origin/api/auth/me/tokens")" = 403
created=$(request --fail -X POST -H "Authorization: Bearer $py_jwt" -H 'Content-Type: application/json' \
    -d '{"label":"synthetic token"}' "$origin/api/auth/me/tokens")
created_token=$(printf '%s\n' "$created" | sed -n 's/.*"token":"\(ut_[A-Za-z0-9_-]*\)".*/\1/p')
created_id=$(printf '%s\n' "$created" | sed -n 's/.*"id":\([0-9]*\),.*/\1/p')
test -n "$created_token"
test -n "$created_id"
token_list=$(request --fail -H "Authorization: Bearer $py_jwt" "$origin/api/auth/me/tokens")
[[ "$token_list" == *'"label":"synthetic token"'* && "$token_list" != *"$created_token"* ]]
request --fail -H "Authorization: Bearer $created_token" "$origin/api/auth/me" >/dev/null
request --fail -X PUT -H "Authorization: Bearer $py_jwt" -H 'Content-Type: application/json' \
    -d '{"enabled":false}' "$origin/api/auth/me/tokens/$created_id" >/dev/null
test "$(request -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $created_token" "$origin/api/auth/me")" = 401
test "$(request -o /dev/null -w '%{http_code}' -X DELETE -H "Authorization: Bearer $py_jwt" "$origin/api/auth/me/tokens/$created_id")" = 204
test "$(request -o /dev/null -w '%{http_code}' -X POST -H 'Origin: https://unrelated.example.invalid' -b galaris_refresh=previous-synthetic-cookie "$origin/api/auth/logout")" = 403
for attempt in 1 2; do
    refreshed=$(request --fail -i -X POST -b galaris_refresh=previous-synthetic-cookie "$origin/api/auth/refresh")
    [[ "$refreshed" == *'"access_token"'* && "$refreshed" == *'HttpOnly; Max-Age=2592000; Path=/api/auth; SameSite=lax'* ]]
    cookie=$(printf '%s\n' "$refreshed" | sed -n 's/^set-cookie: galaris_refresh=\([^;]*\);.*/\1/p')
    test -n "$cookie"
    if [[ "$attempt" == 1 ]]; then previous_replacement=$cookie; else test "$cookie" = "$previous_replacement"; fi
done
test "$(database -c "SELECT count(*) FROM user_refresh_sessions WHERE revoked_at IS NULL")" = 1
request --fail -X POST -b "galaris_refresh=$previous_replacement" "$origin/api/auth/logout" >/dev/null
test "$(request -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $py_jwt" "$origin/api/auth/me")" = 401
database -c "UPDATE assignments SET deleted_at = now() WHERE user_id = (SELECT id FROM users WHERE email = 'operator@example.invalid')" >/dev/null
test "$(request -o /dev/null -w '%{http_code}' -H 'Authorization: Bearer ut_operator' "$origin/api/authorize/roles")" = 403
database <<'SQL' >/dev/null
ALTER TABLE public.users ALTER COLUMN hashed_password DROP NOT NULL;
UPDATE public.users SET hashed_password = NULL WHERE email = 'reader@example.invalid';
SQL
staged=$(dbadmin synchronize --mode test)
[[ "$staged" == *'"verdict":"converged"'* && "$staged" == *'"warnings":'*'users.hashed_password'* ]]
database -c "UPDATE public.users SET hashed_password = 'synthetic' WHERE email = 'reader@example.invalid'" >/dev/null
[[ "$(dbadmin synchronize --mode test)" == *'"verdict":"converged"'* ]]
test "$(database -c "SELECT attnotnull FROM pg_attribute WHERE attrelid = 'public.users'::regclass AND attname = 'hashed_password'")" = t
echo 'PostgreSQL convergence, parameter key preservation, and core access checks passed.'

prepare_dbadmin_databases
# The PostgreSQL suite owns its isolated databases and drives each queue itself.
"${compose[@]}" stop backend
agent_database_tests
exit 0
}
