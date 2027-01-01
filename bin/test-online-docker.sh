# Sourced by the update tests' Docker CLI doubles. Exercise the real edge
# controller on an already stopped fixture. The isolated integration suite
# additionally uses Docker, nginx and PostgreSQL for real traffic.
case " $* " in
    *" ps --all --format json "*|*" ps --all --no-trunc --format json "*)
        if [[ -n "${TEST_PYTHON_SERVER:-}" ]]; then
            if [[ -n "${STANDALONE_TRACE:-}" ]] && grep -q '^compose .* stop$' "$STANDALONE_TRACE"; then
                TEST_FRONTEND_STATE=exited
                if grep -q '^stop 0*8 0*6$' "$STANDALONE_TRACE"; then
                    TEST_APPLICATION_STATE=exited
                    TEST_PYTHON_SERVER=yes
                fi
            fi
            printf '{"Service":"backend","State":"%s","ID":"%064d"}\n' "${TEST_APPLICATION_STATE:-exited}" 8
            case "$TEST_PYTHON_SERVER" in
                missing-front) exit 0 ;;
                duplicate) printf '{"Service":"backend","State":"exited","ID":"%064d"}\n' 7 ;;
                mixed) echo '{"Service":"back","State":"created"}' ;;
                active-worker) printf '{"Service":"code-executor","State":"running","ID":"%064d"}\n' 6 ;;
            esac
            printf '{"Service":"frontend","State":"%s"}\n' "${TEST_FRONTEND_STATE:-exited}"
            exit 0
        fi
        if [[ "${TEST_PREVIOUS_SERVER:-}" == yes ]]; then
            printf '{"Service":"rust-backend","State":"%s","ID":"%064d"}\n' "${TEST_APPLICATION_STATE:-exited}" 9
            exit 0
        fi
        case "${TEST_APPLICATION_STATE:-exited}" in
            unavailable) echo 'Synthetic application inventory failure' >&2; exit 32 ;;
            missing) echo '[]' ;;
            *) printf '{"Service":"back","State":"%s"}\n' "${TEST_APPLICATION_STATE:-exited}" ;;
        esac
        exit 0 ;;
    *"compose.storage.standalone.json config --format json "*)
        printf '{"name":"test","services":{"frontend":{"ports":[{"target":8484,"published":"8484","protocol":"tcp"}]},"back":{"image":"%s"}}}\n' "${rust_image:-test-back}"
        exit 0 ;;
    " image inspect --format {{.Id}} "*)
        [[ $# == 5 && $4 == '{{.Id}}' ]] || return 0
        if [[ -n "${rust_image:-}" && "${!#}" == "$rust_image" ]]; then echo "$rust_image"
        else printf 'sha256:%064d\n' 4; fi
        exit 0 ;;
    *" build --quiet --target edge-stage "*) printf 'sha256:%064d\n' 4; exit 0 ;;
    *" --entrypoint cat "*" /etc/nginx/conf.d/default.conf "*|*" exec "*" cat /etc/nginx/conf.d/default.conf "*)
        printf '%s\n' 'set $api_backend back:8000;' 'root /usr/share/nginx/html;'
        exit 0 ;;
    *"artifacts/online/compose.json ps -q "*)
        case "${!#}" in
            back) printf '%064d\n' 3; exit 0 ;;
            frontend) printf '%064d\n' 4; exit 0 ;;
            edge) printf '%064d\n' 5; exit 0 ;;
        esac ;;
    *" inspect --format {{.Name}} "*) echo '/synthetic-rust'; exit 0 ;;
    *" inspect --format {{.Image}} "*)
        case "${!#}" in
            *000005) printf 'sha256:%064d\n' 4; exit 0 ;;
            0000000000*) echo "sha256:${!#}"; exit 0 ;;
        esac ;;
    *" cp "*":/usr/share/nginx/html "*)
        mkdir -p "${!#}"
        echo Synthetic > "${!#}/index.html"
        exit 0 ;;
    *" exec 00000000"*" http://127.0.0.1:8485/ "*) echo synthetic-rust; exit 0 ;;
    *" exec 00000000"*"api/health/ready "*)
        echo '{"status":"ready","rollout":"active"}'; exit 0 ;;
esac
