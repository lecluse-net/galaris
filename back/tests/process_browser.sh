# The test peer never receives a Docker socket. Relay only synthetic frames
# from this private project to the same disposable sandboxes as process_python.
source bin/process-sandbox-fixture.sh
compose+=(-f back/tests/compose/process.yaml)
export PROCESS_BROWSER_FIXTURE=1
docker build --target sandbox --tag "$project-sandbox" process-runner
docker build --target calculation --tag "$project-calculation" process-runner
"${compose[@]}" build python-peer
"${compose[@]}" up --no-build --detach --wait --wait-timeout 60 python-peer
runner_peer=$("${compose[@]}" ps -q python-peer)

# The peer is removed by the test project's cleanup, closing the stream.
relay_process_frames() {
    trap - ERR EXIT INT TERM
    set -eo pipefail
    docker exec "$runner_peer" sh -ec '
        cd "$TMPDIR"
        while :; do
            for file in *.request; do
                test -f "$file" || continue
                id=${file%.request}
                test ! -f "$id.queued" || continue
                touch "$id.queued"
                echo "$id"
            done
            sleep 0.2
        done' | while read -r frame; do
            [[ "$frame" =~ ^[0-9a-f-]{36}$ ]] || exit 1
            payload=$(docker exec "$runner_peer" sh -ec 'cat "$TMPDIR/$1.request"' sh "$frame")
            case "$(jq -er .phase <<< "$payload")" in
                calculation) target=calculation ;;
                activity) target=sandbox ;;
                *) exit 1 ;;
            esac
            # A calculation error terminates that sandbox only. With pipefail,
            # piping it directly into docker exec also killed the relay and
            # left every subsequent request waiting for a non-existent result.
            if result=$(run_process_sandbox "$project-$target" <<< "$payload"); then
                jq -e 'type == "object"' <<< "$result" >/dev/null
            else
                status=$?
                case "$status" in
                    125|126|127) exit "$status" ;;
                esac
                result='{"status":"error","stopped":true}'
            fi
            printf '%s\n' "$result" |
                docker exec -i "$runner_peer" sh -ec '
                    cd "$TMPDIR"
                    cat > "$1.frame"
                    mv "$1.frame" "$1.result"
                ' sh "$frame"
        done
}
relay_process_frames &
