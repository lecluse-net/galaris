#!/usr/bin/env bash
# Exercise the real Make recipes with Docker replaced at the process boundary.
set -euo pipefail
repo_dir=$(cd "$(dirname "$0")/.." && pwd)
export TEST_ONLINE_DOCKER="$repo_dir/bin/test-online-docker.sh"
case_dir=$(mktemp -d)
trap 'status=$?; if [[ "$status" -ne 0 && -f "$case_dir/output.log" ]]; then tail -n 25 "$case_dir/output.log" >&2; fi; rm -rf "$case_dir"' EXIT
cp "$repo_dir/Makefile" "$case_dir/Makefile"
cp "$repo_dir/compose.tools.yaml" "$case_dir/"
mkdir -p "$case_dir/bin"
cp "$repo_dir/bin/"{start,start-rust-only,init-rust-runtime,update-source,update-journal,init-data-volume,uninstall,refresh-documentation,documentation,backup,generate-accessors}.sh "$case_dir/bin/"
cp "$repo_dir/bin/redact-update-log.awk" "$case_dir/bin/"
cp "$repo_dir/bin/"{online-update,maintenance-json,health,maintenance}.sh "$case_dir/bin/"
cp -R "$repo_dir/tooling" "$case_dir/tooling"
for script in update-secrets init-search-config update-release finalize-internal-secrets; do
    printf '#!/usr/bin/env bash\nexit 0\n' > "$case_dir/bin/$script.sh"
done
cat > "$case_dir/bin/docker" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "$*" >> "$UPDATE_TEST_LOG"
printf '%s\n' "${APP_ENV-unset}" >> "$UPDATE_TEST_LOG.env"
if [[ -n "${TEST_STALE_OWNER:-}" ]]; then
    case " $* " in
        *" ps -aq --no-trunc --filter id="*)
            if [[ "$TEST_STALE_OWNER" == present ]]; then echo abcdefabcdef; fi
            exit 0 ;;
        *" ps -aq --no-trunc --filter volume="*) printf '%064d\n' 3; exit 0 ;;
        *" printenv APP_ENV "*) echo dev; exit 0 ;;
        *" exec 00000000"*"api/health/ready "*)
            if [[ $(<artifacts/online/control/owner) == abcdefabcdef ]]; then
                echo '{"status":"ready","rollout":"standby"}'; exit 0
            fi ;;
    esac
fi
source "$TEST_ONLINE_DOCKER"
# Offline documentation commands must never run the application entrypoint.
if [[ " $* " == *" run "* ]] && [[ "$*" == *project_context.py* || "$*" == *architecture_check.py* || "$*" == *"corpus "* ]]; then
    [[ " $* " == *" --entrypoint python "* ]] || { echo 'Documentation would start the application entrypoint' >&2; exit 1; }
fi
# Generated files belong to the operator, not the image's runtime user.
if [[ "$*" == *project_context.py* || "$*" == *navigation-context.mjs* ]] && [[ " $* " != *" --check "* ]]; then
    [[ " $* " == *" --user $(id -u):$(id -g) "* ]] || { echo 'Generated documentation would use the image user' >&2; exit 1; }
fi
case " $* " in
    *" exec -T ssh-executor tar -czf - /data/ssh-executor "*)
        printf 'synthetic archive'
        [[ "${UPDATE_TEST_FAILURE:-}" != executor_backup ]] ;;
    *" exec -T "*" wget -T 5 -t 1 -qO- http://127.0.0.1:8484/api/health/ready "*)
        case "${TEST_READINESS:-ready}" in
            offline) exit 1 ;;
            invalid) echo '<html>Unavailable</html>' ;;
            degraded) echo '{"status":"degraded","checks":{"database":{"status":"ok"},"mail":{"status":"error"}}}' ;;
            ready) echo '{"status":"ready","checks":{"database":{"status":"ok"}}}' ;;
        esac ;;
    *" back generate-accessors "*)
        case "${!#}" in
            privileges-ts|parameters-ts) echo "${UPDATE_TEST_ACCESSORS:-initial} ${!#}" ;;
            *) exit 2 ;;
        esac
        [[ "${UPDATE_TEST_FAILURE:-}" != "${!#}" ]] ;;
    *" cp container-backend:/etc/passwd - "*)
        printf 'app:x:102:103:Application:/home/app:/bin/false\n' > "$UPDATE_TEST_LOG.passwd"
        tar -c -C "$(dirname "$UPDATE_TEST_LOG")" "$(basename "$UPDATE_TEST_LOG").passwd" ;;
    *" image inspect "*"com.docker.compose.project"*)
        image=${!#}
        printf 'sha256:%064d %s/%s\n' 1 "$APP_NAME" "${image#"$APP_NAME"-}" ;;
    *" dbadmin fresh-layout "*)
        cat >/dev/null
        printf "database external\nidentity 102:103\n" ;;
    *" dbadmin empty-database "*)
        if [[ "${!#}" == --compose ]]; then cat >/dev/null; fi ;;
    *" --entrypoint /usr/local/bin/galaris-backend sha256:"*" storage-compose"*)
        cat >/dev/null; echo '{"services":{"back":{"user":"102:103"}}}' ;;
    *" --entrypoint /usr/local/bin/galaris-backend sha256:"*" validate-standalone-compose "*)
        cat >/dev/null ;;
    *" logs "*)
        if [[ "${UPDATE_TEST_DIAGNOSTICS:-}" == 1 ]]; then
            echo 'Synthetic DbAdmin first error: original conversion cause'
            echo 'Synthetic DbAdmin stderr: chained database cause' >&2
            echo '  at core/dbadmin/module_actions.rs:227 in run_actions'
            for ((line=1; line<=350; line++)); do echo "Synthetic startup detail $line"; done
            echo 'Synthetic DbAdmin final error: second independent action'
            echo 'password="synthetic-generated-password" Authorization: Bearer synthetic-generated-bearer'
            echo 'DSN postgresql://synthetic:encoded%40password@db.invalid/test'
            echo 'Known host credential: synthetic-host-[secret]&value'
            echo '{"api_key":"synthetic-escaped-\"quoted-secret", "cause":"Synthetic retained exception cause"}'
            printf '%s\n' '-----BEGIN PRIVATE KEY-----' 'synthetic-private-material' '-----END PRIVATE KEY-----'
        fi
        exit "${UPDATE_TEST_LOGS_EXIT:-0}"
        ;;
    *"project_context.py --root /repo"*|*"navigation-context.mjs --root /repo"*)
        if [[ " $* " == *" --output /output "* ]]; then
            for arg in "$@"; do
                if [[ "$arg" == type=bind,src=*,dst=/output ]]; then output=${arg#type=bind,src=}; output=${output%,dst=/output}; fi
            done
            if [[ "$*" == *project_context.py* ]]; then name=project-map; else name=navigation; fi
            for locale in fr en; do
                mkdir -p "$output/docs/$locale/architecture/generated"
                for extension in json md; do printf 'synthetic output\n' > "$output/docs/$locale/architecture/generated/$name.$extension"; done
            done
        fi
        if [[ "${UPDATE_TEST_STALE_DOCS:-}" == 1 ]]; then
            if [[ "$*" == *project_context.py* ]]; then map=project; else map=navigation; fi
            if [[ " $* " == *" --check "* ]]; then
                test -f "$UPDATE_TEST_LOG.$map" || { echo "Stale $map documentation" >&2; exit 1; }
            else
                touch "$UPDATE_TEST_LOG.$map"
            fi
        fi
        ;;
    *" documentation revision "*|*" corpus revision "*)
        [[ "${UPDATE_TEST_FAILURE:-}" != documentation_revision ]] || exit 1
        printf '%064d\n' 1 ;;
    *" galaris-backend documentation refresh --expected-revision "*)
        if [[ "${UPDATE_TEST_FAILURE:-}" == revision_mismatch ]]; then
            echo 'The running documentation differs from the prepared sources.' >&2
            exit 27
        fi
        [[ "${UPDATE_TEST_FAILURE:-}" != documentation ]]
        ;;
    *" corpus check "*) [[ "${UPDATE_TEST_FAILURE:-}" != documentation_sources ]] ;;
    *" code-editor update "*) [[ "${UPDATE_TEST_FAILURE:-}" != editors ]] ;;
    *" config --services "*)
        [[ "${UPDATE_TEST_FAILURE:-}" != config ]] || exit 1
        [[ "$*" == *compose.rust-only.yaml* && "${UPDATE_TEST_FAILURE:-}" != wrong_overlay ]] || echo backend
        printf '%s\n' back frontend browser-secrets browser-executor search ssh-executor
        [[ " $* " != *compose.postgres.yaml* ]] || echo postgres
        [[ " $* " != *compose.turn.yaml* ]] || echo turn
        ;;
    *" ps --all --quiet "*)
        [[ "${UPDATE_TEST_FAILURE:-}" != query ]] || exit 1
        service=${@: -1}
        if [[ "${UPDATE_TEST_DEPLOYMENT:-}" == rust-only-v1 && "$service" == backend && "${UPDATE_TEST_FAILURE:-}" != mixed ]]; then
            exit 0
        fi
        if [[ -n "${UPDATE_TEST_CONTAINER_STATE:-}" ]]; then
            if [[ "$(cat "$UPDATE_TEST_CONTAINER_STATE")" != removed ]]; then echo "container-$service"; fi
            exit 0
        fi
        if [[ "${UPDATE_TEST_STACK:-missing}" != missing ]] && \
            [[ "${UPDATE_TEST_STACK:-}" != partial || "$service" != frontend ]]; then
            echo "container-$service"
        fi
        ;;
    *" ps --quiet "*)
        [[ "${UPDATE_TEST_FAILURE:-}" != port_query ]] || exit 1
        if [[ -n "${INSTALL_TEST_DOCKER_PORTS:-}" ]]; then echo port-container; fi
        ;;
    *" ps -q "*) echo "container-${@: -1}" ;;
    *" config --format json "*)
        printf '{"services":{"backend":{"image":"%s"},"back":{"image":"%s"}}}\n' "$legacy_image" "$rust_image" ;;
    *" back storage-compose "*|*" back storage-compose-standalone "*)
        cat >/dev/null
        [[ "${UPDATE_TEST_FAILURE:-}" != storage_mounts ]] || exit 1
        case "${!#}" in 417:418|102:103|1000:1000) ;; *) exit 2 ;; esac
        printf '{"services":{"back":{"user":"%s"}}}\n' "${!#}" ;;
    *validate_backend_environment*|*" back validate-standalone-compose "*)
        cat >/dev/null
        [[ "${UPDATE_TEST_FAILURE:-}" != database_target ]] ;;
    *" --entrypoint sh back -ec "*)
        [[ "${UPDATE_TEST_FAILURE:-}" != storage_access ]] || exit 23 ;;
    *" --compose-config "*)
        # Consume the exact Compose JSON instead of opening any real images.
        read -r config
        [[ " $* " == *" $rust_image release promote /evidence --installed-rust "* ]] || exit 2
        [[ "$config" == *"\"$rust_image\""* ]] && [[ "${UPDATE_TEST_FAILURE:-}" != release_config ]] ;;
    *" inspect --format "*)
        [[ "${UPDATE_TEST_FAILURE:-}" != inspect ]] || exit 1
        if [[ "$*" == *com.docker.compose.project.config_files* ]]; then
            echo "$PWD/compose.yaml,$PWD/compose.${UPDATE_TEST_FAILURE:-override}.yaml"
            exit 0
        fi
        if [[ "$*" == *'{{.Config.User}}'* ]]; then
            [[ "${@: -1}" == container-back ]] || exit 2
            case "${UPDATE_TEST_FAILURE:-}" in
                root_identity) echo '0:0' ;;
                named_identity) echo 'app' ;;
                *) echo '417:418' ;;
            esac
            exit 0
        fi
        if [[ "$*" == *NetworkSettings.Ports* ]]; then
            printf '%s\n' "${INSTALL_TEST_DOCKER_PORTS:-}"
            exit 0
        fi
        service=${@: -1}
        if [[ "$*" == *io.galaris.deployment* && "$*" != *State.Status* ]]; then
            if [[ "$*" == *project.working_dir* ]]; then
                origin=$PWD
                oneoff=False
                if [[ "${UPDATE_TEST_FAILURE:-}" == unrelated ]]; then origin=$PWD/..; fi
                if [[ "${UPDATE_TEST_STACK:-}" == oneoff ]]; then oneoff=True; fi
                printf '%s|%s|' "$origin" "$oneoff"
            fi
            echo "${UPDATE_TEST_DEPLOYMENT-rust-only-v1}"
            exit 0
        fi
        if [[ "$*" == *'{{range .Mounts}}{{if .RW}}'* ]]; then
            if [[ "${UPDATE_TEST_STACK:-}" != old_storage ]]; then
                printf '%s\n' /data/files /data/memory /data/skills /data/thumbnails /data/service-catalog /data/plugins/catalog /data/runs
                if [[ "${UPDATE_TEST_DEPLOYMENT:-}" == rust-only-v1 && "${UPDATE_TEST_FAILURE:-}" != readonly ]]; then
                    echo /data/chat
                else
                    echo 'ro: /data/chat'
                fi
            fi
            exit 0
        fi
        if [[ "$*" == *'{{.Image}}'* ]]; then
            if [[ "$service" == container-backend && -n "${UPDATE_TEST_PREVIOUS_BACKEND:-}" ]]; then
                printf '%s\n' "$UPDATE_TEST_PREVIOUS_BACKEND"
                exit 0
            fi
            case "$service" in
                container-backend) echo "$legacy_image" ;;
                container-code-executor) echo "$executor_image" ;;
                container-back) echo "$rust_image" ;;
                *) echo "$frontend_image" ;;
            esac
            exit 0
        fi
        if [[ "$*" == *'.Destination "/data"'* ]]; then
            echo "$UPDATE_TEST_DATA_MOUNT"
            exit 0
        fi
        if [[ "$*" == *'{{json .Config.Env}}'* ]]; then
            echo '["APP_ENV=prod"]'
            exit 0
        fi
        if [[ "$service" == container-browser-secrets ]]; then
            echo 'exited|0|false||False'
        elif [[ "$service" != container-backend && "$service" != container-back && "$service" != container-frontend ]]; then
            echo 'running|0|false|healthy|False|obsolete-layout'
        else
            case "${UPDATE_TEST_STACK:-}" in
                stopped) echo 'exited|0|false|unhealthy|False|'"${UPDATE_TEST_DEPLOYMENT-rust-only-v1}" ;;
                sigterm) echo 'exited|143|false||False|'"${UPDATE_TEST_DEPLOYMENT-rust-only-v1}" ;;
                killed) echo 'exited|137|false||False|'"${UPDATE_TEST_DEPLOYMENT-rust-only-v1}" ;;
                oom) echo 'exited|137|true||False|'"${UPDATE_TEST_DEPLOYMENT-rust-only-v1}" ;;
                failed) echo 'exited|1|false||False|'"${UPDATE_TEST_DEPLOYMENT-rust-only-v1}" ;;
                unhealthy) echo 'running|0|false|unhealthy|False|'"${UPDATE_TEST_DEPLOYMENT-rust-only-v1}" ;;
                restarting) echo 'restarting|1|false||False|'"${UPDATE_TEST_DEPLOYMENT-rust-only-v1}" ;;
                created) echo 'created|0|false||False|'"${UPDATE_TEST_DEPLOYMENT-rust-only-v1}" ;;
                starting) echo 'running|0|false|starting|False|'"${UPDATE_TEST_DEPLOYMENT-rust-only-v1}" ;;
                oneoff) echo 'running|0|false|healthy|True' ;;
                *) echo "running|0|false|healthy|False|${UPDATE_TEST_DEPLOYMENT-rust-only-v1}" ;;
            esac
        fi
        ;;
    *" ps -aq "*"service=postgres"*) printf '%s' "${UPDATE_TEST_POSTGRES_CONTAINER:-}" ;;
    *" ps -aq "*"service=turn"*) printf '%s' "${UPDATE_TEST_TURN_CONTAINER:-}" ;;
    *" compose version "*) [[ "${UPDATE_TEST_FAILURE:-}" != compose ]] ;;
    *" info "*) [[ "${UPDATE_TEST_FAILURE:-}" != daemon ]] ;;
    *" pull "*) [[ "${UPDATE_TEST_FAILURE:-}" != pull ]] ;;
    *" build "*)
        if [[ "$1" == build ]]; then
            [[ "${UPDATE_TEST_FAILURE:-}" != tooling_build ]]
        else
            [[ "${UPDATE_TEST_FAILURE:-}" != build ]]
        fi ;;
    *" down "*) [[ "${UPDATE_TEST_FAILURE:-}" != down ]] ;;
    *" dbadmin volume-overlay "*) cat >/dev/null; echo "{}" ;;
    *" back dbadmin init-data-volume "*) [[ "${UPDATE_TEST_FAILURE:-}" != data_permissions ]] ;;
    *" stop frontend back "*)
        [[ "${UPDATE_TEST_FAILURE:-}" != quiescence ]] || exit 1
        if [[ -n "${UPDATE_TEST_CONTAINER_STATE:-}" ]]; then echo stopped > "$UPDATE_TEST_CONTAINER_STATE"; fi
        ;;
    *" rm --force frontend back "*|*" rm --stop --force frontend back "*)
        [[ "${UPDATE_TEST_FAILURE:-}" != reset ]] || exit 1
        if [[ -n "${UPDATE_TEST_CONTAINER_STATE:-}" ]]; then echo removed > "$UPDATE_TEST_CONTAINER_STATE"; fi
        ;;
    *" back dbadmin synchronize "*)
        [[ "$*" == *" -f artifacts/updates/compose.storage.json "* ]]
        [[ -z "${UPDATE_TEST_CONTAINER_STATE:-}" || "$(cat "$UPDATE_TEST_CONTAINER_STATE")" == stopped ]]
        if [[ "${UPDATE_TEST_FAILURE:-}" == rust_schema ]]; then
            echo 'Synthetic Rust DbAdmin stderr: PostgreSQL conversion refused (SQLSTATE XX000)' >&2
            echo '  at core/dbadmin/mod.rs:345 token=synthetic-rust-secret' >&2
            exit 19
        fi
        ;;
    *"/api/health/ready "*) [[ "${UPDATE_TEST_FAILURE:-}" != routed_readiness ]] ;;
    *" --wait "*)
        [[ "${UPDATE_TEST_FAILURE:-}" != start ]] || exit 1
        if [[ "${UPDATE_TEST_FAILURE:-}" == readiness ]]; then
            echo 'Synthetic Compose readiness failure' >&2
            exit "${UPDATE_TEST_READINESS_EXIT:-1}"
        fi
        if [[ -n "${UPDATE_TEST_CONTAINER_STATE:-}" && " $* " == *" up -d "* ]]; then echo running > "$UPDATE_TEST_CONTAINER_STATE"; fi
        ;;
    *" dbadmin verify-internal-secrets "*) [[ "${UPDATE_TEST_FAILURE:-}" != secrets ]] ;;
esac
SH
chmod +x "$case_dir/bin/docker"
export PATH="$case_dir/bin:$PATH"
export UPDATE_TEST_DEPLOYMENT=rust-only-v1
export UPDATE_TEST_LOG="$case_dir/docker.log"
export legacy_image="sha256:$(printf '%064d' 1)" executor_image="sha256:$(printf '%064d' 2)"
export rust_image="sha256:$(printf '%064d' 3)" frontend_image="sha256:$(printf '%064d' 4)"

run_update() {
    : > "$UPDATE_TEST_LOG"
    : > "$UPDATE_TEST_LOG.env"
    rm -f "$UPDATE_TEST_LOG.project" "$UPDATE_TEST_LOG.navigation"
    UPDATE_TEST_STACK=healthy env -u APP_ENV -u RELEASE_DIR -u MAKEOVERRIDES MAKEFLAGS= make --no-print-directory -C "$case_dir" update \
        WEBRTC_TURN_MODE=disabled POSTGRES_MODE=embedded "$@" > "$case_dir/output.log" 2>&1
}

# Read APP_ENV from .env, just like `make update` in a dev checkout.
printf 'APP_ENV=dev\n' > "$case_dir/.env"
# The first gateway installation requires an already stopped site. A failed
# inventory, partial deployment or a running legacy site must stay untouched.
for deployment_state in running restarting unavailable missing; do
    if TEST_APPLICATION_STATE="$deployment_state" run_update APP_ENV=prod; then
        echo 'FAIL: interrupted a running or unverified deployment' >&2
        exit 1
    fi
    if grep -Eq ' (build|run|stop|up|rm|start) ' "$UPDATE_TEST_LOG"; then exit 1; fi
done
run_update
grep -q -- '-f compose.dev.yaml -f compose.rust-only.yaml build back frontend$' "$UPDATE_TEST_LOG"
# Stop the API and the proxy before native convergence.
grep -q ' stop frontend back$' "$UPDATE_TEST_LOG"
test "$(grep -c ' up ' "$UPDATE_TEST_LOG")" -eq 1
grep -q ' up -d --no-build --no-recreate --pull never --wait --wait-timeout 300$' "$UPDATE_TEST_LOG"
if grep -Eq ' (down|restart)( |$)' "$UPDATE_TEST_LOG"; then
    echo 'FAIL: update stopped unchanged infrastructure' >&2
    exit 1
fi

# A normal second invocation must select the live path, including in dev.
for app_mode in dev prod; do
    if [[ "$app_mode" == prod ]]; then run_update APP_ENV=prod; fi
    TEST_APPLICATION_STATE=running run_update APP_ENV="$app_mode"
    grep -q ' dbadmin verify-online$' "$UPDATE_TEST_LOG"
    grep -q ' documentation refresh --expected-revision ' "$UPDATE_TEST_LOG"
    if grep -Eq ' (stop|rm|up|start|down|restart|synchronize)( |$)' "$UPDATE_TEST_LOG"; then
        echo 'FAIL: interrupted an active installation with current images' >&2
        exit 1
    fi
done

# A slow owner can take time both to acknowledge the drain and to finish
# its jobs. Advance the controller clock without changing the system clock.
(
    cd "$case_dir"
    source bin/online-update.sh
    polls=0
    sleep() { SECONDS=$((SECONDS + 301)); (( ++polls )); }
    online_proxy() { [[ "$1" == standby ]]; }
    online_role() {
        case "$polls" in
            0|1) echo active ;;
            2|3) echo draining ;;
            *) echo drained ;;
        esac
    }
    online_drain previous
    [[ $polls == 4 ]]

    # Never close old connections until the candidate answers through ingress.
    gateway=synthetic
    docker() { touch unexpected-close; }
    online_proxy() { return 42; }
    if online_close_retired_connections standby; then exit 1; else [[ $? == 42 ]]; fi
    [[ ! -e unexpected-close ]]

    # A failed health or Docker command is not a busy server.
    online_role() { return 36; }
    docker() { [[ "$1" == logs ]] && echo 'Synthetic health failure'; }
    if online_drain previous >drain.log 2>&1; then exit 1; else [[ $? == 36 ]]; fi
    grep -q 'Synthetic health failure' drain.log
    online_proxy() { return 0; }
    docker() { return 37; }
    if online_close_retired_connections standby; then exit 1; else [[ $? == 37 ]]; fi
)

# The readiness probe must cross the actual ingress. A noncritical failed
# worker is reported in a successful HTTP response, so check the JSON too.
(
    cd "$case_dir"
    export MAKEFLAGS= MAKEOVERRIDES=
    for mode in dev prod; do
        : > "$UPDATE_TEST_LOG"
        make --no-print-directory health APP_ENV="$mode" >output.log 2>&1
        grep -q 'PostgreSQL ok' output.log
        ingress=edge
        if [[ "$mode" == dev ]]; then ingress=frontend; fi
        grep -q " exec -T $ingress wget .*api/health/ready$" "$UPDATE_TEST_LOG"
    done
    for failure in offline invalid degraded; do
        if TEST_READINESS="$failure" make --no-print-directory health >output.log 2>&1; then
            echo "FAIL: health accepted $failure" >&2
            exit 1
        fi
    done
    grep -q 'mail' output.log
    make --no-print-directory log >output.log 2>&1
    grep -q ' logs -f$' "$UPDATE_TEST_LOG"
    make --no-print-directory log SERVICE=backend >output.log 2>&1
    grep -q ' logs -f -- back$' "$UPDATE_TEST_LOG"
    make --no-print-directory log SERVICE=frontend >output.log 2>&1
    grep -q ' logs -f -- frontend$' "$UPDATE_TEST_LOG"
    : > "$UPDATE_TEST_LOG"
    make --no-print-directory logs-back >output.log 2>&1
    grep -q ' logs -f -- back$' "$UPDATE_TEST_LOG"

    # Exercise the installed SSH data path at the Docker boundary, including
    # failed exports. A partial archive must never be published as a backup.
    if UPDATE_TEST_FAILURE=executor_backup bash bin/maintenance.sh backup-executor; then exit 1; fi
    [[ -z $(find backups -type f -print -quit) ]]
    bash bin/maintenance.sh backup-executor
    [[ $(cat backups/*.tar.gz) == 'synthetic archive' ]]
    [[ $(stat -c %a backups/*.tar.gz) == 600 ]]
    make --no-print-directory rebuild-source-memory ARGS='--recreate --provider native'
    make --no-print-directory rebuild-memory-index ARGS='--all'
    make --no-print-directory rebuild-memory-links ARGS='--item-id 00000000-0000-4000-8000-000000000001 --without-suggestions'
    make --no-print-directory rebuild-messenger-contacts
    grep -q ' exec -T back galaris-backend memory rebuild-source-memory --recreate --provider native$' "$UPDATE_TEST_LOG"
    grep -q ' exec -T back galaris-backend memory rebuild-memory-index --all$' "$UPDATE_TEST_LOG"
    grep -q ' exec -T back galaris-backend memory rebuild-memory-links --item-id 00000000-0000-4000-8000-000000000001 --without-suggestions$' "$UPDATE_TEST_LOG"
    grep -q ' exec -T back galaris-backend rebuild-messenger-contacts$' "$UPDATE_TEST_LOG"
)

# A refused live update must leave the storage used for the next start intact.
storage="$case_dir/artifacts/updates/compose.storage.standalone.json"
echo '{"services":{"back":{"user":"700:701"}}}' > "$storage"
cp "$storage" "$case_dir/storage.before"
if TEST_APPLICATION_STATE=running run_update APP_ENV=prod; then
    echo 'FAIL: replaced live storage configuration' >&2
    exit 1
fi
cmp "$storage" "$case_dir/storage.before"
grep -q 'Installed storage configuration differs' "$case_dir/output.log"
if grep -Eq ' (stop|rm|up|start|down|restart|synchronize)( |$)' "$UPDATE_TEST_LOG"; then exit 1; fi

for app_mode in prod preprod pp test demo custom DEV ''; do
    run_update APP_ENV="$app_mode"
    grep -q ' build back frontend$' "$UPDATE_TEST_LOG"
    test "$(sort -u "$UPDATE_TEST_LOG.env")" = "$app_mode"
    ! grep -q 'compose.dev.yaml' "$UPDATE_TEST_LOG"
    run_update APP_ENV="$app_mode" RELEASE_DIR=/synthetic-qualified-release
    test ! -s "$UPDATE_TEST_LOG" # The release launcher is substituted in this fixture.
done
if run_update APP_ENV=prod RELEASE_DIR=/synthetic-qualified-release VERSION=synthetic-tag; then
    echo 'FAIL: production accepted VERSION together with RELEASE_DIR' >&2
    exit 1
fi
test ! -s "$UPDATE_TEST_LOG"

# Updates consume prepared documentation in every environment, even if maps are stale.
# Freshness and corpus validation belong to development and release qualification.
# Docker is the only substituted boundary; the real Make targets orchestrate the update.
map_files=()
for locale in fr en; do
    mkdir -p "$case_dir/docs/$locale/architecture/generated"
    for name in project-map navigation; do
        for extension in json md; do
            map_file="$case_dir/docs/$locale/architecture/generated/$name.$extension"
            printf 'synthetic committed %s %s %s\n' "$locale" "$name" "$extension" > "$map_file"
            map_files+=("$map_file")
        done
    done
done
sha256sum "${map_files[@]}" > "$case_dir/maps.before"
for app_mode in dev prod demo pp test custom DEV ''; do
    UPDATE_TEST_STALE_DOCS=1 UPDATE_TEST_FAILURE=documentation_sources run_update APP_ENV="$app_mode"
    sha256sum --status --check "$case_dir/maps.before"
    if grep -Eq 'project_context.py|navigation-context.mjs|architecture_check.py|corpus check' "$UPDATE_TEST_LOG"; then
        echo 'FAIL: update reran development documentation generation or checks' >&2
        exit 1
    fi
    awk '
        / build back frontend$/ { build = NR }
        / up -d --no-build --no-recreate --pull never --wait / { ready = NR }
        /galaris-backend documentation refresh --expected-revision/ { refresh = NR }
        END { exit !(build && ready > build && refresh > ready) }
    ' "$UPDATE_TEST_LOG"
done

for app_mode in dev prod; do
    for failure in build database_target storage_mounts storage_access quiescence reset readiness routed_readiness documentation documentation_revision; do
        export UPDATE_TEST_FAILURE="$failure"
        if run_update APP_ENV="$app_mode"; then
            echo "FAIL: $app_mode update hid a $failure failure" >&2
            exit 1
        fi
        grep -q 'Update failed: stage=' "$case_dir/output.log"
        journal=$(sed -n 's/^Update journal: //p' "$case_dir/output.log")
        test -f "$case_dir/$journal"
        status=1
        case "$failure" in
            database_target) phase=database-target ;;
            storage_mounts) phase=storage-mounts ;;
            storage_access) phase=data-volume; status=23 ;;
            quiescence) phase=backend-stop ;;
            reset) phase=backend-reset ;;
            routed_readiness) phase=readiness ;;
            documentation_revision) phase=documentation ;;
            *) phase=$failure ;;
        esac
        grep -q "stage=$phase status=failed exit_code=$status$" "$case_dir/$journal"
        test "$(stat -c %a "$case_dir/$journal")" = 600
        if [[ "$failure" == build || "$failure" == database_target || "$failure" == storage_mounts || "$failure" == storage_access ]]; then
            # Failed image preparation must leave the running application alone.
            if grep -Eq ' (down|up|rm|stop)( |$)' "$UPDATE_TEST_LOG"; then
                echo "FAIL: $app_mode update restarted after a $failure failure" >&2
                exit 1
            fi
        elif [[ "$failure" == quiescence ]]; then
            ! grep -Eq ' dbadmin synchronize| (up|rm) ' "$UPDATE_TEST_LOG"
        elif [[ "$failure" == reset ]]; then
            if grep -q ' up ' "$UPDATE_TEST_LOG"; then
                echo 'FAIL: update started services after a failed backend reset' >&2
                exit 1
            fi
        elif [[ "$failure" == readiness ]]; then
            grep -Eq ' logs --no-color --timestamps --since [^ ]+ back$' "$UPDATE_TEST_LOG"
        elif grep -q 'Update complete' "$case_dir/output.log"; then
            echo 'FAIL: update reported success with unavailable documentation' >&2
            exit 1
        fi
        if [[ "$failure" == quiescence || "$failure" == reset ]]; then
            rmdir "$case_dir/artifacts/.dbadmin-pending"
        fi
    done
done
unset UPDATE_TEST_FAILURE

# Every source update migrates once using the built Rust candidate, with both
# runtimes stopped.
for app_mode in dev prod; do
    run_update APP_ENV="$app_mode"
    awk '
        / build back frontend$/ { build = NR }
        / stop frontend back$/ { stop = NR }
        / run .* back dbadmin synchronize$/ { schema = NR; count++ }
        / rm --force frontend back$/ { reset = NR }
        / up -d .*--wait / { ready = NR }
        /exec -T frontend wget .*\/api\/health\/ready/ { routed = NR }
        /exec -T back galaris-backend documentation refresh --expected-revision/ { refresh = NR }
        END { exit !(build && stop > build && schema > stop && reset > schema && ready > reset && count == 1 && routed > ready && refresh > routed) }
    ' "$UPDATE_TEST_LOG"
    expected=$(printf '%064d\n' 1)
    grep -q "exec -T back galaris-backend documentation refresh --expected-revision $expected$" "$UPDATE_TEST_LOG"
    ! grep -Eq '(run|exec) .* backend |compose\.rust(-dev)?\.yaml' "$UPDATE_TEST_LOG"
    if UPDATE_TEST_FAILURE=rust_schema run_update APP_ENV="$app_mode"; then
        echo 'FAIL: Rust update proceeded without schema convergence' >&2
        exit 1
    fi
    journal=$(sed -n 's/^Update journal: //p' "$case_dir/output.log")
    grep -q 'stage=rust-schema status=command-completed exit_code=19 command=rust-dbadmin-synchronize$' "$case_dir/$journal"
    grep -q 'stage=rust-schema status=failed exit_code=19$' "$case_dir/$journal"
    grep -q 'PostgreSQL conversion refused (SQLSTATE XX000)' "$case_dir/$journal"
    grep -q 'at core/dbadmin/mod.rs:345 token=\*\*\*' "$case_dir/$journal"
    if grep -Eq ' rm | up -d .*--wait|documentation refresh|(run|exec) .* backend ' "$UPDATE_TEST_LOG" ||
        grep -Eq 'Update complete|synthetic-rust-secret' "$case_dir/output.log" "$case_dir/$journal"; then
        echo 'FAIL: Rust readiness ran before schema convergence, or diagnostics leaked a secret' >&2
        exit 1
    fi
    rmdir "$case_dir/artifacts/.dbadmin-pending"
    if UPDATE_TEST_FAILURE=revision_mismatch run_update APP_ENV="$app_mode"; then
        echo 'FAIL: update ignored a mismatched documentation revision' >&2
        exit 1
    fi
    journal=$(sed -n 's/^Update journal: //p' "$case_dir/output.log")
    grep -q 'stage=documentation status=command-completed exit_code=27 command=documentation-refresh$' "$case_dir/$journal"
    grep -q 'stage=documentation status=failed exit_code=27$' "$case_dir/$journal"
    grep -q 'The running documentation differs from the prepared sources.' "$case_dir/$journal"
    ! grep -q 'Update complete' "$case_dir/output.log"
    if UPDATE_TEST_FAILURE=documentation_revision run_update APP_ENV="$app_mode"; then
        echo 'FAIL: update ignored a failed prepared revision check' >&2
        exit 1
    fi
    ! grep -q 'galaris-backend documentation refresh' "$UPDATE_TEST_LOG"
done
echo 'PASS: update orders Rust convergence, readiness and documentation and retains failures'

# Model an already installed stack. A failed migration must leave enough
# metadata for the real restore launcher, and normal start may not reuse it.
export UPDATE_TEST_CONTAINER_STATE="$case_dir/application.state"
export UPDATE_TEST_PREVIOUS_BACKEND="sha256:$(printf '%064d' 7)"
export UPDATE_TEST_DATA_MOUNT="$case_dir/installed-data"
printf 'running\n' > "$UPDATE_TEST_CONTAINER_STATE"
if UPDATE_TEST_FAILURE=rust_schema run_update APP_ENV=dev; then
    echo 'FAIL: migration failure restarted the installed stack' >&2
    exit 1
fi
test "$(cat "$UPDATE_TEST_CONTAINER_STATE")" = stopped
: > "$UPDATE_TEST_LOG"
if env -u MAKEOVERRIDES MAKEFLAGS= make --no-print-directory -C "$case_dir" start APP_ENV=dev > "$case_dir/output.log" 2>&1; then
    echo 'FAIL: start bypassed the failed migration' >&2
    exit 1
fi
test -d "$case_dir/artifacts/.dbadmin-pending"
grep -q "make update" "$case_dir/output.log"
if grep -Eq " (up|rm|build|run|dbadmin) " "$UPDATE_TEST_LOG"; then exit 1; fi
: > "$UPDATE_TEST_LOG"

# Actual offline restore, drift and archive rejection run in tests-backup.
run_update APP_ENV=dev
test ! -e "$case_dir/artifacts/.dbadmin-pending"
grep -q ' back dbadmin synchronize$' "$UPDATE_TEST_LOG"
test "$(cat "$UPDATE_TEST_CONTAINER_STATE")" = running
unset UPDATE_TEST_CONTAINER_STATE UPDATE_TEST_PREVIOUS_BACKEND UPDATE_TEST_DATA_MOUNT
: > "$UPDATE_TEST_LOG"
UPDATE_TEST_STACK=stopped env -u MAKEOVERRIDES MAKEFLAGS= make --no-print-directory -C "$case_dir" start APP_ENV=dev > "$case_dir/output.log" 2>&1
grep -q ' up -d --no-build --no-recreate ' "$UPDATE_TEST_LOG"
if grep -q 'dbadmin synchronize' "$UPDATE_TEST_LOG"; then exit 1; fi
echo 'PASS: failed migration preserves restore metadata, blocks plain start, and requires convergence on retry'

(
    cd "$case_dir"
    export MAKEFLAGS= MAKEOVERRIDES= UPDATE_TEST_STACK=stopped
    echo abcdefabcdef > artifacts/online/control/owner
    if TEST_STALE_OWNER=present make --no-print-directory start APP_ENV=dev >output.log 2>&1; then
        echo 'FAIL: start accepted a standby server with a competing owner' >&2
        exit 1
    fi
    grep -q 'Ambiguous development worker ownership' output.log
    [[ $(<artifacts/online/control/owner) == abcdefabcdef ]]
    TEST_STALE_OWNER=missing make --no-print-directory start APP_ENV=dev >output.log 2>&1
    [[ $(<artifacts/online/control/owner) == 000000000000 ]]
)
echo 'PASS: development startup recovers a missing worker owner and rejects a competing owner'

# Preserve the first error, every later error and stderr, even beyond the old
# 200-line tail. A secondary collection failure must retain the readiness exit.
printf 'POSTGRES_PASSWORD=synthetic-host-[secret]&value\n' >> "$case_dir/.env"
for app_mode in dev prod; do
    for collection_exit in 0 23; do
        if UPDATE_TEST_DIAGNOSTICS=1 UPDATE_TEST_FAILURE=readiness UPDATE_TEST_READINESS_EXIT=17 \
            UPDATE_TEST_LOGS_EXIT="$collection_exit" run_update APP_ENV="$app_mode"; then
            echo 'FAIL: DbAdmin startup failure was hidden' >&2
            exit 1
        fi
        journal=$(sed -n 's/^Update journal: //p' "$case_dir/output.log")
        for evidence in 'first error: original conversion cause' 'stderr: chained database cause' \
            'final error: second independent action' 'in run_actions' 'Synthetic retained exception cause'; do
            grep -q "$evidence" "$case_dir/$journal"
        done
        grep -q 'stage=readiness status=failed exit_code=17$' "$case_dir/$journal"
        grep -q "exit_code=$collection_exit command=backend-startup-logs$" "$case_dir/$journal"
        if grep -Eq 'synthetic-generated-password|synthetic-generated-bearer|encoded%40password|synthetic-host-|synthetic-escaped|synthetic-private-material' \
            "$case_dir/$journal" "$case_dir/output.log"; then
            echo 'FAIL: update diagnostic leaked a credential' >&2
            exit 1
        fi
        if [[ "$collection_exit" -ne 0 ]]; then
            grep -q 'Unable to collect complete backend startup logs' "$case_dir/output.log"
        fi
    done
done
# Historical DbAdmin causes are retained even when the final readiness succeeds.
UPDATE_TEST_DIAGNOSTICS=1 run_update APP_ENV=dev
journal=$(sed -n 's/^Update journal: //p' "$case_dir/output.log")
grep -q 'first error: original conversion cause' "$case_dir/$journal"
grep -q 'status=completed exit_code=0$' "$case_dir/$journal"
if UPDATE_TEST_LOGS_EXIT=23 run_update APP_ENV=dev; then
    echo 'FAIL: update claimed success without complete startup evidence' >&2
    exit 1
fi
journal=$(sed -n 's/^Update journal: //p' "$case_dir/output.log")
grep -q 'stage=readiness status=failed exit_code=23$' "$case_dir/$journal"
if grep -q 'galaris-backend documentation refresh' "$UPDATE_TEST_LOG"; then
    echo 'FAIL: update continued after diagnostic collection failed' >&2
    exit 1
fi
echo 'PASS: complete redacted DbAdmin startup evidence survives readiness and collection failures'

# Disk/filter failures cannot expose raw output, hide the primary exit, or claim
# a successful update. Consume stdin fully to exercise status handling, not SIGPIPE.
export UPDATE_TEST_REAL_TEE
UPDATE_TEST_REAL_TEE=$(command -v tee)
export UPDATE_TEST_REAL_AWK
UPDATE_TEST_REAL_AWK=$(command -v awk)
cat > "$case_dir/bin/tee" <<'SH'
#!/usr/bin/env bash
if [[ "${UPDATE_TEST_WRITE_FAILURE:-}" == 1 ]]; then
    # Fail collection only, after Compose has actually attempted readiness.
    output=$(cat)
    if [[ "$output" == *'Synthetic DbAdmin first error'* ]]; then
        printf '%s\n' "$output"
        echo 'Synthetic diagnostic storage failure' >&2
        exit 28
    fi
    printf '%s\n' "$output" | "$UPDATE_TEST_REAL_TEE" "$@"
    exit $?
fi
exec "$UPDATE_TEST_REAL_TEE" "$@"
SH
cat > "$case_dir/bin/awk" <<'SH'
#!/usr/bin/env bash
if [[ "${UPDATE_TEST_FILTER_FAILURE:-}" == 1 && "$*" == *'-f bin/redact-update-log.awk' ]]; then
    output=$(cat)
    if [[ "$output" == *'Synthetic DbAdmin first error'* ]]; then
        echo 'Synthetic diagnostic redaction failure' >&2
        exit 39
    fi
    printf '%s\n' "$output" | "$UPDATE_TEST_REAL_AWK" "$@"
    exit $?
fi
exec "$UPDATE_TEST_REAL_AWK" "$@"
SH
chmod +x "$case_dir/bin/tee" "$case_dir/bin/awk"
for failure_kind in WRITE FILTER; do
    for readiness_failure in none readiness; do
        if env -u APP_ENV -u RELEASE_DIR -u MAKEOVERRIDES MAKEFLAGS= \
            "UPDATE_TEST_${failure_kind}_FAILURE=1" UPDATE_TEST_DIAGNOSTICS=1 \
            UPDATE_TEST_FAILURE="$readiness_failure" UPDATE_TEST_READINESS_EXIT=17 \
            make --no-print-directory -C "$case_dir" UPDATE_TEST_STACK=healthy update APP_ENV=dev \
            WEBRTC_TURN_MODE=disabled POSTGRES_MODE=embedded > "$case_dir/output.log" 2>&1; then
            echo 'FAIL: update succeeded without persisted redacted evidence' >&2
            exit 1
        fi
        expected_exit=74
        [[ "$readiness_failure" != readiness ]] || expected_exit=17
        journal=$(sed -n 's/^Update journal: //p' "$case_dir/output.log")
        grep -q "stage=readiness status=failed exit_code=$expected_exit" "$case_dir/$journal"
        grep -q 'status=diagnostics-incomplete' "$case_dir/$journal"
        grep -q 'Unable to redact or persist update diagnostics' "$case_dir/output.log"
        if grep -Eq 'synthetic-generated-password|synthetic-generated-bearer|encoded%40password|synthetic-host-|synthetic-escaped|synthetic-private-material' \
            "$case_dir/$journal" "$case_dir/output.log"; then
            echo 'FAIL: diagnostic storage failure exposed raw credentials' >&2
            exit 1
        fi
    done
done
echo 'PASS: diagnostic storage and redaction failures retain the primary failure without raw fallback'

# If evidence cannot be created, stop before running any deployment command.
mv "$case_dir/artifacts" "$case_dir/saved-artifacts"
printf 'Synthetic non-directory\n' > "$case_dir/artifacts"
if run_update APP_ENV=dev; then
    echo 'FAIL: update proceeded without a writable journal' >&2
    exit 1
fi
test ! -s "$UPDATE_TEST_LOG"
grep -qE 'Not a directory|not a directory|Permission denied|File exists' "$case_dir/output.log"
rm "$case_dir/artifacts"
mv "$case_dir/saved-artifacts" "$case_dir/artifacts"

# Prepared releases must maintain editors using the deployed release's backend too.
release_case="$case_dir/release-case"
release_fixture="$release_case/prepared"
mkdir -p "$release_case/bin" "$release_fixture"
cp "$repo_dir/bin/"{update-release,update-journal,init-rust-runtime}.sh "$release_case/bin/"
cp "$repo_dir/bin/redact-update-log.awk" "$release_case/bin/"
cp "$repo_dir/bin/"{online-update,maintenance-json}.sh "$release_case/bin/"
: > "$release_case/.env"
for script in load-release init-data-volume finalize-internal-secrets; do
    printf '#!/usr/bin/env bash\nexit 0\n' > "$release_case/bin/$script.sh"
done
printf '%s\n' "$executor_image galaris-release-code-executor:synthetic" \
    "$frontend_image galaris-release-front:synthetic" \
    "$rust_image galaris-release-rust-back:synthetic" > "$release_fixture/IMAGE_IDS"
cp "$release_fixture/IMAGE_IDS" "$release_fixture/TESTED_IMAGE_IDS"
# The real Make target only accepts prepared releases outside development.
release_update=(env APP_ENV=prod bash "$release_case/bin/update-release.sh" "$release_fixture" -f compose.yaml)
export UPDATE_TEST_CONTAINER_STATE="$release_case/application.state"
printf 'running\n' > "$UPDATE_TEST_CONTAINER_STATE"
for failure in none release_config rust_schema readiness editors; do
    : > "$UPDATE_TEST_LOG"
    if UPDATE_TEST_DIAGNOSTICS=1 UPDATE_TEST_FAILURE="$failure" "${release_update[@]}" \
        > "$case_dir/output.log" 2>&1; then
        test "$failure" = none
    else
        test "$failure" != none
    fi
    if grep -Eq '(^| )(build|--build)( |$)' "$UPDATE_TEST_LOG"; then
        echo 'A qualified release attempted to rebuild an image.' >&2
        exit 1
    fi
    journal=$(sed -n 's/^Update journal: //p' "$case_dir/output.log")
    if [[ "$failure" == release_config ]]; then
        grep -q 'stage=release-qualification status=failed' "$release_case/$journal"
        ! grep -Eq ' (rm --force|stop frontend|up -d)' "$UPDATE_TEST_LOG"
        continue
    fi
    if [[ "$failure" == rust_schema ]]; then
        grep -q 'stage=rust-schema status=failed exit_code=19$' "$release_case/$journal"
        ! grep -Eq ' (rm |up -d)' "$UPDATE_TEST_LOG"
        test "$(cat "$UPDATE_TEST_CONTAINER_STATE")" = stopped
        continue
    fi
    grep -q 'first error: original conversion cause' "$release_case/$journal"
    grep -q 'final error: second independent action' "$release_case/$journal"
    grep -q -- "-f $release_fixture/compose.release.yaml -f artifacts/updates/compose.storage.json logs --no-color --timestamps --since " "$UPDATE_TEST_LOG"
    if [[ "$failure" == readiness ]]; then
        # This retry must still be treated as an upgrade of the installed image.
        grep -Fq -- "release promote /evidence --installed-rust $rust_image --compose-config" "$UPDATE_TEST_LOG"
        grep -q 'stage=readiness status=failed exit_code=1$' "$release_case/$journal"
        continue
    fi
    grep -q -- "-f $release_fixture/compose.release.yaml -f artifacts/updates/compose.storage.standalone.json .*compose.rust-only.yaml exec -T back galaris-backend code-editor update" "$UPDATE_TEST_LOG"
    grep -q "compose.rust-only.yaml up -d --no-build --pull never" "$UPDATE_TEST_LOG"
    awk '
        / stop frontend back$/ { stop = NR }
        / run .*back dbadmin synchronize$/ { schema = NR }
        / rm --force frontend back$/ { reset = NR }
        / up -d --no-build --pull never --wait / { ready = NR }
        /galaris-backend documentation refresh --expected-revision/ { refresh = NR }
        /galaris-backend code-editor update/ { editors = NR }
        END { exit !(stop && schema > stop && reset > schema && ready > reset && refresh > ready && editors > refresh) }
    ' "$UPDATE_TEST_LOG"
done
unset UPDATE_TEST_CONTAINER_STATE
# A subsequent release takes its provenance from the installed Rust image.
# There is no second API container to inspect or recreate.
: > "$UPDATE_TEST_LOG"
UPDATE_TEST_STACK=healthy UPDATE_TEST_DEPLOYMENT=rust-only-v1 "${release_update[@]}" > "$case_dir/output.log" 2>&1
grep -Fq -- "$rust_image release promote /evidence --installed-rust $rust_image --compose-config" "$UPDATE_TEST_LOG"
grep -q 'compose.rust-only.yaml up -d --no-build --pull never' "$UPDATE_TEST_LOG"
if grep -Eq ' (ps -q|exec -T) backend( |$)' "$UPDATE_TEST_LOG"; then
    echo 'FAIL: release depended on a second API' >&2
    exit 1
fi
# No image may run until one immutable Rust verifier has been identified.
for invalid in missing truncated ambiguous; do
    sed -i '/galaris-release-rust-back:/d' "$release_fixture/IMAGE_IDS"
    case "$invalid" in
        truncated) echo "${rust_image%?} galaris-release-rust-back:synthetic" >> "$release_fixture/IMAGE_IDS" ;;
        ambiguous) printf '%s\n' "$rust_image galaris-release-rust-back:one" \
            "$legacy_image galaris-release-rust-back:two" >> "$release_fixture/IMAGE_IDS" ;;
    esac
    cp "$release_fixture/IMAGE_IDS" "$release_fixture/TESTED_IMAGE_IDS"
    : > "$UPDATE_TEST_LOG"
    if "${release_update[@]}" > "$case_dir/output.log" 2>&1; then
        echo "FAIL: release accepted a $invalid Rust image identity" >&2
        exit 1
    fi
    grep -q 'qualified Rust server' "$case_dir/output.log"
    test ! -s "$UPDATE_TEST_LOG"
done
echo 'PASS: prepared releases require Rust convergence before readiness and maintain external editors'

# The documentation-only workflow never recreates services or grants new capabilities.
: > "$UPDATE_TEST_LOG"
UPDATE_TEST_DEPLOYMENT=rust-only-v1 UPDATE_TEST_STACK=healthy env -u MAKEOVERRIDES MAKEFLAGS= make --no-print-directory -C "$case_dir" docs-update APP_ENV=dev \
    WEBRTC_TURN_MODE=disabled POSTGRES_MODE=embedded > "$case_dir/output.log" 2>&1
grep -q 'exec -T back galaris-backend documentation refresh --expected-revision' "$UPDATE_TEST_LOG"
if grep -Eq ' (up|stop|rm|restart)( |$)' "$UPDATE_TEST_LOG"; then
    echo 'FAIL: documentation refresh disrupted application services' >&2
    exit 1
fi
for app_mode in prod test ''; do
    : > "$UPDATE_TEST_LOG"
    if env -u MAKEOVERRIDES MAKEFLAGS= make --no-print-directory -C "$case_dir" docs-update APP_ENV="$app_mode" \
        > "$case_dir/output.log" 2>&1; then
        echo 'FAIL: documentation-only update bypassed the production release path' >&2
        exit 1
    fi
    test ! -s "$UPDATE_TEST_LOG"
done

for args in RELEASE_DIR=/unused-release; do
    if run_update "$args"; then
        echo "FAIL: update accepted $args in development" >&2
        exit 1
    fi
    test ! -s "$UPDATE_TEST_LOG"
done
# Missing APP_ENV defaults to production, including in child Make invocations.
: > "$case_dir/.env"
run_update
grep -q ' build back frontend$' "$UPDATE_TEST_LOG"
test "$(sort -u "$UPDATE_TEST_LOG.env")" = prod

# An explicit shell environment wins over .env and reaches Docker.
printf 'APP_ENV=prod\n' > "$case_dir/.env"
: > "$UPDATE_TEST_LOG"
UPDATE_TEST_STACK=healthy env -u MAKEOVERRIDES MAKEFLAGS= APP_ENV=dev make --no-print-directory -C "$case_dir" update \
    WEBRTC_TURN_MODE=disabled POSTGRES_MODE=embedded > "$case_dir/output.log" 2>&1
grep -q -- '-f compose.dev.yaml -f compose.rust-only.yaml build back frontend$' "$UPDATE_TEST_LOG"

# An explicitly empty label also overrides .env and never enables development.
: > "$UPDATE_TEST_LOG"
UPDATE_TEST_STACK=healthy env -u MAKEOVERRIDES MAKEFLAGS= APP_ENV= make --no-print-directory -C "$case_dir" update \
    WEBRTC_TURN_MODE=disabled POSTGRES_MODE=embedded > "$case_dir/output.log" 2>&1
grep -q ' build back frontend$' "$UPDATE_TEST_LOG"
! grep -q 'compose.dev.yaml' "$UPDATE_TEST_LOG"
echo 'PASS: dev/prod updates, build/readiness failures and environment guards'

# Unknown and mixed installations require explicit migration before startup.
for action in start update; do
    : > "$UPDATE_TEST_LOG"
    if UPDATE_TEST_STACK=healthy UPDATE_TEST_FAILURE=mixed env -u MAKEOVERRIDES MAKEFLAGS= \
        make --no-print-directory -C "$case_dir" "$action" APP_ENV=dev > "$case_dir/output.log" 2>&1; then
        echo "FAIL: $action accepted a mixed installation" >&2
        exit 1
    fi
    if grep -Eq ' (build|up|stop|rm|run) ' "$UPDATE_TEST_LOG"; then exit 1; fi
done

# Healthy or intentionally stopped containers are reused, including a completed initializer.
for stack in healthy stopped sigterm killed starting; do
    : > "$UPDATE_TEST_LOG"
    UPDATE_TEST_STACK="$stack" UPDATE_TEST_DEPLOYMENT=rust-only-v1 env -u APP_ENV -u MAKEOVERRIDES MAKEFLAGS= \
        make --no-print-directory -C "$case_dir" start > "$case_dir/output.log" 2>&1
    grep -q ' up -d --no-build --no-recreate --pull never --wait --wait-timeout 300$' "$UPDATE_TEST_LOG"
    if grep -Eq ' (build|pull|rm|down)( |$)| up -d --no-build --pull never --wait' "$UPDATE_TEST_LOG"; then
        echo "FAIL: start rebuilt or recreated an existing $stack stack" >&2
        exit 1
    fi
done
for stack in partial unhealthy restarting failed oom created oneoff; do
    : > "$UPDATE_TEST_LOG"
    if UPDATE_TEST_STACK="$stack" UPDATE_TEST_DEPLOYMENT=rust-only-v1 env -u APP_ENV -u MAKEOVERRIDES MAKEFLAGS= \
        make --no-print-directory -C "$case_dir" start > "$case_dir/output.log" 2>&1; then
        echo "FAIL: startup accepted an invalid standalone stack ($stack)" >&2; exit 1
    fi
    if grep -Eq ' (up|build|pull|rm|down) ' "$UPDATE_TEST_LOG"; then exit 1; fi
done
# A failed startup cannot fall back to an update or another deployment.
for failure in start readiness; do
    : > "$UPDATE_TEST_LOG"
    if UPDATE_TEST_STACK=healthy UPDATE_TEST_DEPLOYMENT=rust-only-v1 UPDATE_TEST_FAILURE="$failure" env -u APP_ENV -u MAKEOVERRIDES MAKEFLAGS= \
        make --no-print-directory -C "$case_dir" start > "$case_dir/output.log" 2>&1; then
        echo "FAIL: startup ignored $failure" >&2; exit 1
    fi
    test "$(grep -c ' up ' "$UPDATE_TEST_LOG")" -eq 1
    if grep -Eq ' (build|pull|rm|down) ' "$UPDATE_TEST_LOG"; then exit 1; fi
done
# Docker/configuration query errors must not be mistaken for absent containers.
for failure in config query inspect unrelated; do
    : > "$UPDATE_TEST_LOG"
    if UPDATE_TEST_STACK=healthy UPDATE_TEST_FAILURE="$failure" env -u APP_ENV -u MAKEOVERRIDES MAKEFLAGS= \
        make --no-print-directory -C "$case_dir" start > "$case_dir/output.log" 2>&1; then
        echo "FAIL: start ignored $failure failure" >&2
        exit 1
    fi
    if grep -Eq ' (build|pull|up|start|rm|down)( |$)' "$UPDATE_TEST_LOG"; then
        echo 'FAIL: start mutated containers after a failed inspection' >&2
        exit 1
    fi
done
: > "$UPDATE_TEST_LOG"
UPDATE_TEST_STACK=stopped UPDATE_TEST_DEPLOYMENT=rust-only-v1 env -u APP_ENV -u MAKEOVERRIDES MAKEFLAGS= \
    make --no-print-directory -C "$case_dir" restart > "$case_dir/output.log" 2>&1
grep -q ' stop$' "$UPDATE_TEST_LOG"
grep -q ' up -d --no-build --no-recreate --pull never --wait --wait-timeout 300$' "$UPDATE_TEST_LOG"
if grep -Eq ' (build|pull|rm|down)( |$)| up -d --no-build --pull never --wait' "$UPDATE_TEST_LOG"; then
    echo 'FAIL: restart rebuilt or removed existing containers' >&2
    exit 1
fi
: > "$UPDATE_TEST_LOG"
env -u APP_ENV -u MAKEOVERRIDES MAKEFLAGS= \
    make --no-print-directory -C "$case_dir" build > "$case_dir/output.log" 2>&1
grep -q ' build$' "$UPDATE_TEST_LOG"
if grep -Eq ' (up|start|stop|rm|down)( |$)' "$UPDATE_TEST_LOG"; then
    echo 'FAIL: build changed containers' >&2
    exit 1
fi
echo 'PASS: simple stop/start, standalone build and inspection failures'

# The standalone switch shares the update fence and must never start the old
# API.
printf 'APP_ENV=dev\n' > "$case_dir/.env"
rust_only() {
    : > "$UPDATE_TEST_LOG"
    UPDATE_TEST_STACK=healthy UPDATE_TEST_FAILURE="$1" env -u APP_ENV -u MAKEOVERRIDES MAKEFLAGS= \
        make --no-print-directory -C "$case_dir" update > "$case_dir/output.log" 2>&1
}
for failure in release inspect build root_identity named_identity database_target storage_mounts storage_access; do
    if rust_only "$failure"; then echo "Standalone ignored $failure" >&2; exit 1; fi
    if grep -Eq ' (stop|down|up|rm|restart) ' "$UPDATE_TEST_LOG"; then exit 1; fi
done
if rust_only rust_schema; then exit 1; fi
test -d "$case_dir/artifacts/.dbadmin-pending"
if grep -Eq ' (up|rm) ' "$UPDATE_TEST_LOG"; then exit 1; fi
: > "$UPDATE_TEST_LOG"
if UPDATE_TEST_STACK=healthy UPDATE_TEST_DEPLOYMENT=rust-only-v1 \
    env -u APP_ENV -u MAKEOVERRIDES MAKEFLAGS= \
    make --no-print-directory -C "$case_dir" restart > "$case_dir/output.log" 2>&1; then
    echo "FAIL: restart bypassed pending database migration" >&2; exit 1
fi
test -d "$case_dir/artifacts/.dbadmin-pending"
if grep -Eq " (up|build|run|dbadmin) " "$UPDATE_TEST_LOG"; then exit 1; fi
rust_only none
awk '/ dbadmin synchronize$/ { sync_count++ } / up / { if (sync_count != 1) exit 1; ready++ }
    END { if (ready != 1) exit 1 }' "$UPDATE_TEST_LOG"
test ! -e "$case_dir/artifacts/.dbadmin-pending"
for failure in readiness routed_readiness documentation; do
    if rust_only "$failure"; then echo "Standalone ignored $failure" >&2; exit 1; fi
    grep -Eq ' logs --no-color --timestamps --since [^ ]+ back$' "$UPDATE_TEST_LOG"
done
rust_only none
if grep -Eq ' (run|build|exec) (.* )?backend( |$)' "$UPDATE_TEST_LOG"; then
    echo 'Standalone required an extra API image' >&2
    exit 1
fi
grep -q ' back storage-compose 417:418$' "$UPDATE_TEST_LOG"
grep -q ' back storage-compose-standalone 417:418$' "$UPDATE_TEST_LOG"
grep -q ' back validate-standalone-compose$' "$UPDATE_TEST_LOG"
grep -q 'compose.rust-only.yaml run .* --entrypoint sh back -ec ' "$UPDATE_TEST_LOG"
grep -q 'compose.dev.yaml -f compose.rust-only.yaml build back frontend$' "$UPDATE_TEST_LOG"
grep -q ' stop frontend back$' "$UPDATE_TEST_LOG"
grep -q ' back dbadmin synchronize$' "$UPDATE_TEST_LOG"
grep -q ' rm --force frontend back$' "$UPDATE_TEST_LOG"
test "$(grep -c ' up ' "$UPDATE_TEST_LOG")" -eq 1
grep -q 'compose.storage.standalone.json .*compose.rust-only.yaml up -d --no-build --no-recreate --pull never --wait' "$UPDATE_TEST_LOG"
grep -q 'frontend wget .*api/health/ready$' "$UPDATE_TEST_LOG"
grep -q 'back galaris-backend documentation refresh --expected-revision ' "$UPDATE_TEST_LOG"
# Standalone survives stop/start and restart.
for action in start restart; do
    : > "$UPDATE_TEST_LOG"
    UPDATE_TEST_STACK=healthy UPDATE_TEST_DEPLOYMENT=rust-only-v1 \
        env -u APP_ENV -u MAKEOVERRIDES MAKEFLAGS= \
        make --no-print-directory -C "$case_dir" "$action" > "$case_dir/output.log" 2>&1
    grep -q 'compose.rust-only.yaml up -d --no-build --no-recreate' "$UPDATE_TEST_LOG"
    grep -q 'frontend wget .*api/health/ready$' "$UPDATE_TEST_LOG"
    if grep -Eq ' (build|rm|pull|down) |dbadmin synchronize' "$UPDATE_TEST_LOG"; then exit 1; fi
done
for failure in mixed readonly start routed_readiness wrong_overlay missing_frontend missing_all; do
    : > "$UPDATE_TEST_LOG"
    stack=healthy
    if [[ "$failure" == missing_frontend ]]; then stack=partial; fi
    if [[ "$failure" == missing_all ]]; then stack=missing; fi
    if UPDATE_TEST_STACK="$stack" UPDATE_TEST_DEPLOYMENT=rust-only-v1 UPDATE_TEST_FAILURE="$failure" \
        env -u APP_ENV -u MAKEOVERRIDES MAKEFLAGS= \
        make --no-print-directory -C "$case_dir" start > "$case_dir/output.log" 2>&1; then
        echo "Standalone startup ignored $failure" >&2
        exit 1
    fi
    if grep -Eq ' (build|rm|pull|down) |dbadmin synchronize' "$UPDATE_TEST_LOG"; then exit 1; fi
done
# The current update command must preserve the standalone deployment.
: > "$UPDATE_TEST_LOG"
UPDATE_TEST_STACK=healthy UPDATE_TEST_DEPLOYMENT=rust-only-v1 \
    env -u APP_ENV -u MAKEOVERRIDES MAKEFLAGS= \
    make --no-print-directory -C "$case_dir" update GIT_UPDATE=0 > "$case_dir/output.log" 2>&1
grep -q 'compose.rust-only.yaml up -d --no-build --no-recreate' "$UPDATE_TEST_LOG"
if grep -Eq ' (build|run|exec) (.* )?backend( |$)' "$UPDATE_TEST_LOG"; then exit 1; fi
echo "PASS: standalone Rust update and interrupted convergence"

# An unknown deployment must not switch or reuse its containers automatically.
printf 'APP_ENV=dev\n' > "$case_dir/.env"
: > "$UPDATE_TEST_LOG"
if UPDATE_TEST_STACK=healthy UPDATE_TEST_DEPLOYMENT= \
    env -u APP_ENV -u MAKEOVERRIDES MAKEFLAGS= \
    make --no-print-directory -C "$case_dir" start > "$case_dir/output.log" 2>&1; then
    echo 'FAIL: unknown deployment accepted' >&2; exit 1
fi
if grep -Eq ' (build|run|up|rm|stop) ' "$UPDATE_TEST_LOG"; then exit 1; fi
: > "$UPDATE_TEST_LOG"
if UPDATE_TEST_STACK=old_storage env -u MAKEOVERRIDES MAKEFLAGS= \
    make --no-print-directory -C "$case_dir" start APP_ENV=dev > "$case_dir/output.log" 2>&1; then
    echo 'FAIL: start accepted missing storage mounts' >&2
    exit 1
fi
grep -q 'missing its required storage mounts' "$case_dir/output.log"
if grep -Eq ' (build|run|up|rm|stop) ' "$UPDATE_TEST_LOG"; then exit 1; fi
: > "$UPDATE_TEST_LOG"
env -u MAKEOVERRIDES MAKEFLAGS= make --no-print-directory -C "$case_dir" sync-db APP_ENV=dev \
    WEBRTC_TURN_MODE=disabled POSTGRES_MODE=embedded > "$case_dir/output.log" 2>&1
grep -q 'exec -T back galaris-backend dbadmin synchronize --mode development$' "$UPDATE_TEST_LOG"
test "$(wc -l < "$UPDATE_TEST_LOG")" -eq 1
: > "$UPDATE_TEST_LOG"
generate=(env -u MAKEOVERRIDES MAKEFLAGS= make --no-print-directory -C "$case_dir" generate-accessors
    WEBRTC_TURN_MODE=disabled POSTGRES_MODE=embedded)
if "${generate[@]}" APP_ENV=prod > "$case_dir/output.log" 2>&1; then
    echo 'FAIL: generated accessors outside development' >&2
    exit 1
fi
test ! -s "$UPDATE_TEST_LOG"
"${generate[@]}" APP_ENV=dev > "$case_dir/output.log" 2>&1
test ! -e "$case_dir/back"
test "$(<"$case_dir/front/core/authorize/definitions.ts")" = 'initial privileges-ts'
test "$(<"$case_dir/front/core/params/generatedAccess.ts")" = 'initial parameters-ts'
if UPDATE_TEST_FAILURE=parameters-ts UPDATE_TEST_ACCESSORS=partial "${generate[@]}" APP_ENV=dev > "$case_dir/output.log" 2>&1; then
    echo 'FAIL: incomplete parameter accessors were published' >&2
    exit 1
fi
test "$(<"$case_dir/front/core/authorize/definitions.ts")" = 'initial privileges-ts'
test "$(<"$case_dir/front/core/params/generatedAccess.ts")" = 'initial parameters-ts'
UPDATE_TEST_ACCESSORS=updated "${generate[@]}" APP_ENV=dev > "$case_dir/output.log" 2>&1
test ! -e "$case_dir/back"
test "$(<"$case_dir/front/core/authorize/definitions.ts")" = 'updated privileges-ts'
test "$(<"$case_dir/front/core/params/generatedAccess.ts")" = 'updated parameters-ts'
if grep -Eq 'dbadmin synchronize| (run|build|exec) (.* )?backend( |$)' "$UPDATE_TEST_LOG"; then exit 1; fi
echo 'PASS: Rust publishes both UI accessors without partial writes'
printf 'APP_ENV=prod\n' > "$case_dir/.env"
echo 'PASS: obsolete containers require Rust convergence'

: > "$UPDATE_TEST_LOG"
env -u APP_ENV -u MAKEOVERRIDES MAKEFLAGS= \
    make --no-print-directory -C "$case_dir" uninstall </dev/null > "$case_dir/output.log" 2>&1
grep -q ' down$' "$UPDATE_TEST_LOG"
test -f "$case_dir/.env"
if grep -Eq ' --volumes| -v( |$)|volume rm' "$UPDATE_TEST_LOG"; then
    echo 'FAIL: uninstall deleted persistent volumes' >&2
    exit 1
fi
# Volume deletion requires an explicit answer; defaults and invalid/partial input
# must never turn an unattended uninstall into a purge.
printf '# Preserve operator configuration\n' > "$case_dir/compose.override.yaml"
cp "$case_dir/.env" "$case_dir/env.before"
cp "$case_dir/compose.override.yaml" "$case_dir/override.before"
for answer in '' no non n yes oui y o YES OUI 'invalid\nnon' 'invalid\noui'; do
    : > "$UPDATE_TEST_LOG"
    printf '%b\n' "$answer" | env -u APP_ENV -u MAKEOVERRIDES MAKEFLAGS= \
        make --no-print-directory -C "$case_dir" uninstall > "$case_dir/output.log" 2>&1
    case "$answer" in
        yes|oui|y|o|YES|OUI|'invalid\noui') grep -q ' down --volumes$' "$UPDATE_TEST_LOG" ;;
        *)
            grep -q ' down$' "$UPDATE_TEST_LOG"
            ! grep -Eq ' --volumes| -v( |$)|volume rm' "$UPDATE_TEST_LOG"
            ;;
    esac
    test "$(grep -c ' down' "$UPDATE_TEST_LOG")" -eq 1
    cmp "$case_dir/env.before" "$case_dir/.env"
    cmp "$case_dir/override.before" "$case_dir/compose.override.yaml"
done
for volumes in no yes; do
    for images in no yes; do
        for orphans in no yes; do
            : > "$UPDATE_TEST_LOG"
            printf '%s\n' "$volumes" "$images" "$orphans" | env -u APP_ENV -u MAKEOVERRIDES MAKEFLAGS= \
                make --no-print-directory -C "$case_dir" uninstall > "$case_dir/output.log" 2>&1
            expected=' down'
            [[ "$volumes" != yes ]] || expected+=' --volumes'
            [[ "$images" != yes ]] || expected+=' --rmi local'
            [[ "$orphans" != yes ]] || expected+=' --remove-orphans'
            grep -q "$expected$" "$UPDATE_TEST_LOG"
            test "$(grep -c ' down' "$UPDATE_TEST_LOG")" -eq 1
            # No machine-wide purge or forced image deletion may escape the project.
            ! grep -Eq 'prune|image rm|volume rm|--force|--rmi all' "$UPDATE_TEST_LOG"
            cmp "$case_dir/env.before" "$case_dir/.env"
            cmp "$case_dir/override.before" "$case_dir/compose.override.yaml"
        done
    done
done
for answer in invalid yes; do
    : > "$UPDATE_TEST_LOG"
    # Unterminated input is not confirmation, including a partial affirmative.
    printf '%s' "$answer" | env -u APP_ENV -u MAKEOVERRIDES MAKEFLAGS= \
        make --no-print-directory -C "$case_dir" uninstall > "$case_dir/output.log" 2>&1
    grep -q ' down$' "$UPDATE_TEST_LOG"
    ! grep -Eq ' --volumes| -v( |$)|volume rm' "$UPDATE_TEST_LOG"
done
for answer in 'no\nno\nno' 'yes\nyes\nyes'; do
    : > "$UPDATE_TEST_LOG"
    if printf '%b\n' "$answer" | UPDATE_TEST_FAILURE=down env -u APP_ENV -u MAKEOVERRIDES MAKEFLAGS= \
        make --no-print-directory -C "$case_dir" uninstall > "$case_dir/output.log" 2>&1; then
        echo 'FAIL: uninstall hid a Docker removal failure' >&2
        exit 1
    fi
done
# FORCE accepts all three cleanup choices without reading stdin, in both modes.
# Docker is replaced by the test executable; no running stack is removed.
for app_mode in dev prod; do
    : > "$UPDATE_TEST_LOG"
    env -u MAKEOVERRIDES MAKEFLAGS= APP_ENV="$app_mode" \
        make --no-print-directory -C "$case_dir" uninstall FORCE </dev/null > "$case_dir/output.log" 2>&1
    grep -q ' down --volumes --rmi local --remove-orphans$' "$UPDATE_TEST_LOG"
    test "$(grep -c ' down' "$UPDATE_TEST_LOG")" -eq 1
    ! grep -Eq 'prune|image rm|volume rm|--force|--rmi all' "$UPDATE_TEST_LOG"
    cmp "$case_dir/env.before" "$case_dir/.env"
    cmp "$case_dir/override.before" "$case_dir/compose.override.yaml"
done
: > "$UPDATE_TEST_LOG"
if UPDATE_TEST_FAILURE=down env -u APP_ENV -u MAKEOVERRIDES MAKEFLAGS= \
    make --no-print-directory -C "$case_dir" uninstall FORCE </dev/null > "$case_dir/output.log" 2>&1; then
    echo 'FAIL: forced uninstall hid a Docker removal failure' >&2
    exit 1
fi
grep -q ' down --volumes --rmi local --remove-orphans$' "$UPDATE_TEST_LOG"
rm "$case_dir/compose.override.yaml"
echo 'PASS: uninstall confirms volumes, local Compose images and project orphans separately; preserves configuration and propagates failures'

# Every lifecycle command selects PostgreSQL from the same deployment switch.
for app_mode in dev prod; do
    for postgres_mode in embedded external default; do
        printf 'APP_ENV=%s\nWEBRTC_TURN_MODE=disabled\n' "$app_mode" > "$case_dir/.env"
        case "$postgres_mode" in
            default) ;;
            *) printf 'POSTGRES_MODE=%s\n' "$postgres_mode" >> "$case_dir/.env" ;;
        esac
        : > "$UPDATE_TEST_LOG"
        env -u APP_ENV -u POSTGRES_MODE -u RELEASE_DIR -u MAKEOVERRIDES MAKEFLAGS= \
            UPDATE_TEST_STACK=healthy make --no-print-directory -C "$case_dir" start stop update status uninstall </dev/null > "$case_dir/output.log" 2>&1
        if [[ "$postgres_mode" == external ]]; then
            if grep -q 'compose.postgres.yaml' "$UPDATE_TEST_LOG"; then
                echo 'FAIL: external PostgreSQL loaded the embedded Compose file' >&2
                exit 1
            fi
        # Documentation generation uses an independent frontend-only tooling project.
        # The application's lifecycle commands must still select the same database.
        elif grep '^compose ' "$UPDATE_TEST_LOG" | grep ' -f compose.yaml' | grep -v 'compose.postgres.yaml'; then
            echo 'FAIL: embedded PostgreSQL was omitted from a lifecycle command' >&2
            exit 1
        fi
    done
done
# Switching to an external database removes only its old container, never volumes.
printf 'APP_ENV=dev\nWEBRTC_TURN_MODE=disabled\n' > "$case_dir/.env"
: > "$UPDATE_TEST_LOG"
UPDATE_TEST_POSTGRES_CONTAINER=0123456789ab run_update POSTGRES_MODE=external
grep -q '^ps -aq --filter label=com.docker.compose.project=galaris --filter label=com.docker.compose.service=postgres$' "$UPDATE_TEST_LOG"
grep -q '^stop 0123456789ab$' "$UPDATE_TEST_LOG"
grep -q '^rm 0123456789ab$' "$UPDATE_TEST_LOG"
# Bind mounts used by documentation checks are not volume deletion flags.
if grep -Eq -- '--remove-orphans|compose.postgres.yaml| down .*--volumes| down .*-v( |$)|volume rm' "$UPDATE_TEST_LOG"; then
    echo 'FAIL: external update removed unrelated containers/volumes or loaded embedded PostgreSQL' >&2
    exit 1
fi
: > "$UPDATE_TEST_LOG"
for invalid_mode in invalid true false ''; do
    if run_update POSTGRES_MODE="$invalid_mode"; then
        echo 'FAIL: invalid PostgreSQL mode was accepted' >&2
        exit 1
    fi
    test ! -s "$UPDATE_TEST_LOG"
done
# A disabled TURN relay must not survive an update as an orphan container.
UPDATE_TEST_TURN_CONTAINER=abcdef012345 run_update WEBRTC_TURN_MODE=disabled
grep -q '^stop abcdef012345$' "$UPDATE_TEST_LOG"
grep -q '^rm abcdef012345$' "$UPDATE_TEST_LOG"
UPDATE_TEST_TURN_CONTAINER=abcdef012345 run_update WEBRTC_TURN_MODE=embedded
if grep -q '^stop abcdef012345$' "$UPDATE_TEST_LOG"; then
    echo 'FAIL: update stopped the configured TURN service' >&2
    exit 1
fi
echo 'PASS: optional PostgreSQL in dev/prod, default inclusion and invalid configuration'

# First installation prepares configuration. Only update can initialize it.
# Keep real initialization scripts and replace Docker/network discovery at their boundaries.
install_dir="$case_dir/install"
mkdir -p "$install_dir/bin" "$install_dir/resources"
cp "$repo_dir/Makefile" "$repo_dir/.env.example" "$repo_dir/compose.override.yaml.example" "$install_dir/"
cp "$repo_dir/compose.tools.yaml" "$install_dir/"
cp "$repo_dir/bin/"{install,start,start-rust-only,init-rust-*,update-source,update-journal,init-data-volume,update-secrets,init-search-config,finalize-internal-secrets,refresh-documentation,documentation}.sh "$install_dir/bin/"
cp "$repo_dir/bin/redact-update-log.awk" "$install_dir/bin/"
cp "$repo_dir/bin/"{online-update,maintenance-json}.sh "$install_dir/bin/"
cp -R "$repo_dir/tooling" "$install_dir/tooling"
cp -R "$repo_dir/resources/search" "$install_dir/resources/"
cat > "$case_dir/bin/ip" <<'SH'
#!/usr/bin/env bash
echo '1.1.1.1 via 192.0.2.1 dev eth0 src 192.0.2.2'
SH
chmod +x "$case_dir/bin/ip"
cat > "$case_dir/bin/ss" <<'SH'
#!/usr/bin/env bash
[[ "${UPDATE_TEST_FAILURE:-}" != sockets ]] || exit 1
for port in ${INSTALL_TEST_LISTEN_PORTS:-}; do
    if [[ "${@: -1}" == "sport = :$port" ]]; then
        printf 'LISTEN 0 128 [::]:%s [::]:*\n' "$port"
    fi
done
SH
chmod +x "$case_dir/bin/ss"
run_install_command() {
    env -u APP_ENV -u POSTGRES_MODE -u INSTALL_PORT -u RELEASE_DIR -u MAKEOVERRIDES MAKEFLAGS= \
        make --no-print-directory -C "$install_dir" "$@" > "$install_dir/output.log" 2>&1
}
for failure in compose daemon; do
    if UPDATE_TEST_FAILURE="$failure" run_install_command install; then
        echo "FAIL: install ignored an unavailable Docker prerequisite: $failure" >&2
        exit 1
    fi
    test ! -e "$install_dir/.env"
done
: > "$UPDATE_TEST_LOG"
run_install_command install </dev/null
test -f "$install_dir/.env"
grep -q '^POSTGRES_MODE=embedded$' "$install_dir/.env"
grep -q '^APP_HOST=http://localhost:8484$' "$install_dir/.env"
grep -q '"8484:8484"' "$install_dir/compose.override.yaml"
test -f "$install_dir/compose.override.yaml"
test -f "$install_dir/data/search/settings.yml"
for key in ENCRYPTION_MASTER_KEY POSTGRES_PASSWORD WEBRTC_TURN_SHARED_SECRET; do
    grep -qE "^${key}=.+" "$install_dir/.env"
done
for key in AUTH_SECRET_KEY AUTH_WEBHOOK_TOKEN BROWSER_EXECUTOR_TOKEN; do
    ! grep -qE "^${key}=" "$install_dir/.env"
done
if grep -Eq ' (build|pull|up|down)( |$)' "$UPDATE_TEST_LOG"; then
    echo 'FAIL: install built or changed services before .env configuration' >&2
    exit 1
fi

# Reinstalling preserves operator choices, secrets and custom Compose/search configuration.
sed -i -e 's|^APP_HOST=.*|APP_HOST=https://galaris.example.org|' \
    -e 's/^#\?TZ=.*/TZ=Europe\/Paris/' -e 's/^DEV_HOST_USER_ID=.*/DEV_HOST_USER_ID=4242/' "$install_dir/.env"
sed -i 's/"8484:8484"/"8585:8484"/' "$install_dir/compose.override.yaml"
printf '\n# Operator customization\n' >> "$install_dir/compose.override.yaml"
printf '\n# Operator customization\n' >> "$install_dir/data/search/settings.yml"
cp "$install_dir/.env" "$install_dir/env.before"
cp "$install_dir/compose.override.yaml" "$install_dir/override.before"
cp "$install_dir/data/search/settings.yml" "$install_dir/search.before"
run_install_command install
cmp "$install_dir/env.before" "$install_dir/.env"
cmp "$install_dir/override.before" "$install_dir/compose.override.yaml"
cmp "$install_dir/search.before" "$install_dir/data/search/settings.yml"
mv "$install_dir/compose.override.yaml" "$install_dir/docker-compose.override.yaml"
run_install_command install
cmp "$install_dir/override.before" "$install_dir/compose.override.yaml"
test ! -e "$install_dir/docker-compose.override.yaml"
if grep -Eq ' (build|pull|up|down)( |$)' "$UPDATE_TEST_LOG"; then
    echo 'FAIL: reinstall changed running services' >&2
    exit 1
fi

for app_mode in prod dev demo; do
    for command in initial update; do
        sed -i "s/^#\?APP_ENV=.*/APP_ENV=$app_mode/" "$install_dir/.env"
        cp "$install_dir/.env" "$install_dir/env.before"
        : > "$UPDATE_TEST_LOG"
        : > "$UPDATE_TEST_LOG.env"
        if [[ "$command" == initial ]]; then
            rm -f "$install_dir/artifacts/updates/compose.storage"{,.standalone}.json
            rm -rf "$install_dir/artifacts/online"
            if run_install_command start; then echo "FAIL: start initialized a new project" >&2; exit 1; fi
            if grep -Eq " (up|build|run|dbadmin|pull) " "$UPDATE_TEST_LOG"; then exit 1; fi
            grep -q "make update" "$install_dir/output.log"
            TEST_APPLICATION_STATE=missing run_install_command update
            grep -q " browser-secrets$" "$UPDATE_TEST_LOG"
            grep -q " dbadmin verify-internal-secrets$" "$UPDATE_TEST_LOG"
        else
            UPDATE_TEST_STACK=healthy UPDATE_TEST_DEPLOYMENT=rust-only-v1 run_install_command update
        fi
        cmp "$install_dir/env.before" "$install_dir/.env"
        cmp "$install_dir/override.before" "$install_dir/compose.override.yaml"
        grep -q 'Open https://galaris.example.org in your browser.' "$install_dir/output.log"
        grep -q 'compose.override.yaml' "$UPDATE_TEST_LOG"
        grep -q ' build' "$UPDATE_TEST_LOG"
        grep -q 'compose.rust-only.yaml up -d --no-build --no-recreate --pull never --wait --wait-timeout 300$' "$UPDATE_TEST_LOG"
        test "$(sort -u "$UPDATE_TEST_LOG.env")" = "$app_mode"
        if [[ "$app_mode" == dev ]]; then
            grep -q 'compose.dev.yaml' "$UPDATE_TEST_LOG"
        elif grep -q 'compose.dev.yaml' "$UPDATE_TEST_LOG"; then
            echo 'FAIL: installation ignored the configured production mode' >&2
            exit 1
        fi
    done
done
# Cleanup is gated by durable verification and preserves every unrelated byte,
# especially the encryption master key already generated for this isolated fixture.
cp "$install_dir/.env" "$install_dir/without-legacy.env"
printf '\nAUTH_SECRET_KEY=legacy-test-signing-secret\nBROWSER_EXECUTOR_TOKEN=legacy-test-browser-secret\nAUTH_WEBHOOK_TOKEN=obsolete-test-webhook-secret\n' >> "$install_dir/.env"
printf 'WEB_PUSH_VAPID_PUBLIC_KEY=legacy-public\nWEB_PUSH_VAPID_PRIVATE_KEY=legacy-private\nWEB_PUSH_VAPID_SUBJECT=mailto:admin@example.test\nWEB_PUSH_DELAY_SECONDS=4\n' >> "$install_dir/.env"
printf 'LOGFIRE_TOKEN=legacy-external-token\n' >> "$install_dir/.env"
printf 'BROWSER_SESSION_TTL_SECONDS=180\nBROWSER_MAX_SESSIONS=48\n' >> "$install_dir/.env"
printf 'MESSENGER_MAX_INLINE_MB=8\nPYDANTIC_AI_BINARY_INPUT_MAX_BYTES=41943040\nWEB_CONCURRENCY=4\n#HEALTHCHECK_URL=http://old.example.test/health\n' >> "$install_dir/.env"
cp "$install_dir/.env" "$install_dir/with-legacy.env"
if UPDATE_TEST_FAILURE=secrets bash "$install_dir/bin/finalize-internal-secrets.sh" -f compose.yaml; then
    echo 'FAIL: cleanup ignored failed secret verification' >&2
    exit 1
fi
cmp "$install_dir/with-legacy.env" "$install_dir/.env"
bash "$install_dir/bin/finalize-internal-secrets.sh" -f compose.yaml
printf '\n' >> "$install_dir/without-legacy.env"
cmp "$install_dir/without-legacy.env" "$install_dir/.env"
rm "$install_dir/.env"
for command in start update; do
    : > "$UPDATE_TEST_LOG"
    if run_install_command "$command"; then
        echo "FAIL: $command accepted missing installation configuration" >&2
        exit 1
    fi
    test ! -s "$UPDATE_TEST_LOG"
    grep -q 'make install' "$install_dir/output.log"
done
echo 'PASS: install, edit .env/ports, initialize with update; secrets, custom configuration and legacy override preserved'

# The prompt accepts the default, yes/no and retries invalid answers.
for answer in '' yes oui no non 'invalid\nn'; do
    rm -f "$install_dir/.env"
    printf '%b\n' "$answer" | run_install_command install
    case "$answer" in
        ''|yes|oui) expected=embedded ;;
        *) expected=external ;;
    esac
    grep -q "^POSTGRES_MODE=$expected$" "$install_dir/.env"
done

# Automation can make the same choice without answering a question.
for postgres_mode in embedded external; do
    rm "$install_dir/.env"
    run_install_command install POSTGRES_MODE="$postgres_mode" </dev/null
    grep -q "^POSTGRES_MODE=$postgres_mode$" "$install_dir/.env"
done
cp "$install_dir/.env" "$install_dir/env.before"
run_install_command install POSTGRES_MODE=embedded </dev/null
cmp "$install_dir/env.before" "$install_dir/.env"

# Preserve existing external/embedded deployments without changing anything else.
for mode in embedded external; do
    sed -i "s/^POSTGRES_MODE=.*/POSTGRES_MODE=$mode/" "$install_dir/.env"
    cp "$install_dir/.env" "$install_dir/env.before"
    run_install_command install </dev/null
    cmp "$install_dir/env.before" "$install_dir/.env"
done
rm "$install_dir/.env"
if run_install_command install POSTGRES_MODE=invalid </dev/null; then
    echo 'FAIL: installation accepted an invalid PostgreSQL switch' >&2
    exit 1
fi
test ! -e "$install_dir/.env"
echo 'PASS: PostgreSQL installation choice, automation and reinstallation'

# Fresh installations ask for PostgreSQL first, then retry invalid or busy ports.
rm -f "$install_dir/.env" "$install_dir/compose.override.yaml"
printf '\ninvalid\n0\n65536\n8484\n8585\n' | \
    INSTALL_TEST_LISTEN_PORTS=8484 run_install_command install
grep -q '^POSTGRES_MODE=embedded$' "$install_dir/.env"
grep -q '^APP_HOST=http://localhost:8585$' "$install_dir/.env"
grep -q '"8585:8484"' "$install_dir/compose.override.yaml"
grep -q '8484.*already in use' "$install_dir/output.log"

# Docker-published ports also count, even when ss has no listener (NAT only).
rm "$install_dir/.env" "$install_dir/compose.override.yaml"
printf 'no\n8484\n8686\n' | INSTALL_TEST_DOCKER_PORTS=8484 run_install_command install
grep -q '^POSTGRES_MODE=external$' "$install_dir/.env"
grep -q '^APP_HOST=http://localhost:8686$' "$install_dir/.env"
grep -q '"8686:8484"' "$install_dir/compose.override.yaml"

# Explicit ports support unattended installation; failure/EOF never loops or writes partial config.
rm "$install_dir/.env" "$install_dir/compose.override.yaml"
run_install_command install POSTGRES_MODE=embedded INSTALL_PORT=8787 </dev/null
grep -q '^APP_HOST=http://localhost:8787$' "$install_dir/.env"
grep -q '"8787:8484"' "$install_dir/compose.override.yaml"
cp "$install_dir/.env" "$install_dir/env.before"
cp "$install_dir/compose.override.yaml" "$install_dir/override.before"
INSTALL_TEST_LISTEN_PORTS=8787 run_install_command install INSTALL_PORT=8989 </dev/null
cmp "$install_dir/env.before" "$install_dir/.env"
cmp "$install_dir/override.before" "$install_dir/compose.override.yaml"
rm "$install_dir/.env" "$install_dir/compose.override.yaml"
if INSTALL_TEST_LISTEN_PORTS=8484 run_install_command install </dev/null; then
    echo 'FAIL: install accepted a busy port on EOF' >&2
    exit 1
fi
test ! -e "$install_dir/.env"
test ! -e "$install_dir/compose.override.yaml"
for port in invalid 0 65536 999999999999999999999999; do
    if run_install_command install INSTALL_PORT="$port" </dev/null; then
        echo 'FAIL: install accepted an invalid explicit port' >&2
        exit 1
    fi
    test ! -e "$install_dir/.env"
done
for failure in sockets port_query; do
    if UPDATE_TEST_FAILURE="$failure" run_install_command install </dev/null; then
        echo 'FAIL: install ignored a port inspection failure' >&2
        exit 1
    fi
    test ! -e "$install_dir/.env"
done
echo 'PASS: default/custom ports, retries, Docker publication, EOF and configuration preservation'
