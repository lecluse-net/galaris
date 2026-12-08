# Use a separate database on the disposable Rust test network. Send SIGKILL to
# the real image entrypoint, not to the client of `docker compose exec`.
dbadmin_interruption_test() (
    local image=$1 target=dbadmin_interruption_test
    local cli="${GALARIS_RUST_TEST_NETWORK}-interrupt-cli"
    local synchronization_lock=6749151842021806167 barrier_lock=7241836137
    local created=false started=false holder_pid= input= output= ready=
    local report baseline_status baseline_runs sentinel observed= second
    local -a runtime=(docker run --pull=never --read-only --network "$GALARIS_RUST_TEST_NETWORK"
        -e APP_ENV=test -e LOG_LEVEL=ERROR -e POSTGRES_HOST=postgres -e "POSTGRES_DB=$target"
        -e POSTGRES_USER=rust_test -e 'POSTGRES_PASSWORD=synthetic@rust:test/only'
        -e 'ENCRYPTION_MASTER_KEY=synthetic legacy master passphrase 01' -e DB_LOCK_TIMEOUT_MS=120000)

    interrupt_db() { database -d "$target" "$@"; }
    interrupt_cli() { "${runtime[@]}" --rm "$image" dbadmin "$@"; }
    independent_state() {
        interrupt_db -c "SELECT name, md5(value), xmin::text FROM public.params
          WHERE name IN ('AUTH_SECRET_KEY', 'DBADMIN_INTERRUPTION_SENTINEL') ORDER BY name"
    }
    release_barrier() {
        if [[ -n "$holder_pid" ]]; then
            printf '\\q\n' >&"$input" || return 1
            wait "$holder_pid" || return 1
            holder_pid=
        fi
    }
    clean_interruption_fixture() {
        local status=$?
        if [[ "$started" == true ]]; then
            if ((status != 0)); then docker logs --tail 12 "$cli" >&2 || true; fi
            if ! docker rm -f "$cli" >/dev/null; then
                echo 'Could not remove the isolated DbAdmin interruption process.' >&2
                if ((status == 0)); then status=1; fi
            fi
        fi
        if ! release_barrier; then
            echo 'Could not close the isolated DbAdmin interruption barrier.' >&2
            if ((status == 0)); then status=1; fi
        fi
        if [[ "$created" == true ]] && ! database -c "DROP DATABASE $target WITH (FORCE)" >/dev/null; then
            echo 'Could not remove the isolated DbAdmin interruption database.' >&2
            if ((status == 0)); then status=1; fi
        fi
        exit "$status"
    }
    trap clean_interruption_fixture EXIT

    database -c "CREATE DATABASE $target" >/dev/null
    created=true
    report=$(interrupt_cli synchronize --mode test)
    [[ "$report" == *'"verdict":"converged"'* ]]
    baseline_status=$(interrupt_cli status --latest)
    [[ "$baseline_status" == *'"verdict": "converged"'* ]]
    baseline_runs=$(interrupt_db -c 'SELECT count(*) FROM public.dbadmin_runs')
    [[ "$baseline_runs" == 1 ]]

    interrupt_db <<'SQL' >/dev/null
INSERT INTO public.users (email, hashed_password, is_active)
VALUES ('dbadmin-interrupt@example.invalid', 'synthetic', true);
INSERT INTO public.params (name, value) VALUES ('DBADMIN_INTERRUPTION_SENTINEL', 'preserve');
ALTER TABLE public.users DROP COLUMN document_library_mode;
CREATE SCHEMA protocol_dbadmin_interrupt;
CREATE TABLE protocol_dbadmin_interrupt.marker (observed boolean NOT NULL);
DO $$ BEGIN
  DELETE FROM public.params WHERE name = 'PLATFORM_SMTP_USERNAME';
  IF NOT FOUND THEN RAISE EXCEPTION 'Missing fixture catalogue entry'; END IF;
END $$;
SQL
    interrupt_db -v barrier_lock="$barrier_lock" <<'SQL' >/dev/null
CREATE FUNCTION protocol_dbadmin_interrupt.after_dataset_insert() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  IF NOT EXISTS (
    SELECT 1 FROM public.users WHERE email = 'dbadmin-interrupt@example.invalid'
    AND document_library_mode = 'folders'
  ) THEN RAISE EXCEPTION 'Fixture did not observe the expanded and populated column'; END IF;
  INSERT INTO protocol_dbadmin_interrupt.marker VALUES (true);
  PERFORM pg_advisory_xact_lock(TG_ARGV[0]::bigint);
  RETURN NEW;
END $$;
CREATE TRIGGER dbadmin_interrupt_fixture AFTER INSERT ON public.params FOR EACH ROW
WHEN (NEW.name = 'PLATFORM_SMTP_USERNAME')
EXECUTE FUNCTION protocol_dbadmin_interrupt.after_dataset_insert(:'barrier_lock');
SQL
    sentinel=$(independent_state)

    coproc DBADMIN_INTERRUPT_BARRIER { interrupt_db -q; }
    holder_pid=$DBADMIN_INTERRUPT_BARRIER_PID
    input=${DBADMIN_INTERRUPT_BARRIER[1]}
    output=${DBADMIN_INTERRUPT_BARRIER[0]}
    printf "SELECT 'held' FROM pg_advisory_lock(%s);\n" "$barrier_lock" >&"$input"
    IFS= read -r -t 10 ready <&"$output"
    [[ "$ready" == held ]]

    "${runtime[@]}" --detach --name "$cli" "$image" dbadmin synchronize --mode test >/dev/null
    started=true
    local deadline=$((SECONDS + 30))
    while ((SECONDS < deadline)); do
        observed=$(interrupt_db -c "SELECT EXISTS (
          SELECT 1 FROM pg_stat_activity activity JOIN pg_locks locks USING (pid)
          WHERE activity.datname = current_database()
            AND activity.application_name = 'galaris-backend-rust'
            AND activity.wait_event_type = 'Lock' AND activity.wait_event = 'advisory'
            AND locks.relation = 'public.users'::regclass
            AND locks.mode = 'AccessExclusiveLock' AND locks.granted)")
        [[ "$observed" == t ]] && break
        if [[ "$(docker inspect --format '{{.State.Running}}' "$cli")" != true ]]; then break; fi
        sleep .2
    done
    if [[ "$observed" != t ]]; then
        echo 'DbAdmin never reached the dataset barrier while holding the schema DDL lock.' >&2
        exit 1
    fi
    [[ "$(interrupt_db -c "SELECT NOT pg_try_advisory_lock($synchronization_lock)")" == t ]]
    docker kill --signal=KILL "$cli" >/dev/null
    [[ "$(docker wait "$cli")" == 137 ]]
    report=$(docker logs "$cli")
    [[ "$report" != *'"verdict":"converged"'* ]]

    # PostgreSQL may not observe the dead socket until the blocked statement
    # returns. Release our barrier only after confirming the executable died.
    release_barrier
    deadline=$((SECONDS + 15))
    observed=
    while ((SECONDS < deadline)); do
        observed=$(interrupt_db -c "SELECT pg_try_advisory_lock($synchronization_lock)")
        [[ "$observed" == t ]] && break
        sleep .2
    done
    [[ "$observed" == t ]]
    [[ "$(interrupt_cli status --latest)" == "$baseline_status" ]]
    [[ "$(interrupt_db -c 'SELECT count(*) FROM public.dbadmin_runs')" == "$baseline_runs" ]]
    observed=$(interrupt_db -c "SELECT
      NOT EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = 'public.users'::regclass
         AND attname = 'document_library_mode' AND NOT attisdropped)
      AND NOT EXISTS (SELECT 1 FROM public.params WHERE name = 'PLATFORM_SMTP_USERNAME')
      AND NOT EXISTS (SELECT 1 FROM protocol_dbadmin_interrupt.marker)
      AND EXISTS (SELECT 1 FROM public.users WHERE email = 'dbadmin-interrupt@example.invalid')")
    [[ "$observed" == t && "$(independent_state)" == "$sentinel" ]]

    interrupt_db -c 'DROP TRIGGER dbadmin_interrupt_fixture ON public.params' >/dev/null
    report=$(interrupt_cli synchronize --mode test)
    [[ "$report" == *'"verdict":"converged"'* && "$report" == *'"schema_changed":true'* ]]
    observed=$(interrupt_db -c "SELECT
      EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = 'public.users'::regclass
         AND attname = 'document_library_mode' AND attnotnull AND atthasdef)
      AND EXISTS (SELECT 1 FROM public.users WHERE email = 'dbadmin-interrupt@example.invalid'
         AND document_library_mode = 'folders')
      AND EXISTS (SELECT 1 FROM public.params WHERE name = 'PLATFORM_SMTP_USERNAME')")
    [[ "$observed" == t && "$(independent_state)" == "$sentinel" ]]
    second=$(interrupt_cli synchronize --mode test)
    [[ "$second" == *'"verdict":"converged"'* && "$second" == *'"schema_changed":false'* ]]
    [[ "$(independent_state)" == "$sentinel" ]]
    [[ "$(interrupt_db -c 'SELECT count(*) FROM public.dbadmin_runs')" == "$((baseline_runs + 2))" ]]
    echo 'PostgreSQL DbAdmin SIGKILL (137) rolled back schema and datasets, released the lock, kept the last valid receipt and replayed without rewriting independent data.'
)
