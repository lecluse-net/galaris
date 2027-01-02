#!/usr/bin/env bash
# Negative controls for the libtest adapter. Never run a real database test here.
set -euo pipefail
# Exercise both runners even when the image itself collects coverage.
unset RUST_TEST_COVERAGE
source "$(dirname "$0")/rust-suites.sh"

reject() {
    local message
    if message=$("$@" 2>&1); then
        printf 'The Rust test runner accepted an invalid result from %s\n%s\n' "$*" "$message" >&2
        exit 1
    fi
}

test "$(regression_selectors <<< '[{"test":"core::first","additional_tests":["app::second"]}]')" = $'core::first\napp::second'
reject regression_selectors <<< '[]'
reject regression_selectors <<< '[{"test":"old/test.py::test_case"}]'
reject regression_selectors <<< '[{"test":"app::case","additional_tests":"core::other"}]'
reject regression_selectors <<< '[{"test":"app::case","additional_tests":["app::case"]}]'

inventory=("$media_test" "$account_test" "$console_test" "$benchmark_test" "$live_image_test")
while read -r name; do inventory+=("$name"); done < <(dbadmin_tests echo)
inventory+=(fixture::postgres_read fixture::official_cli_turn fixture::official_ssh_read
            fixture::work_console_with_ssh_action fixture::claude_checkout_with_ssh_action)
rust_tests() {
    printf '%s: test\n' "${inventory[@]}"
    printf '\n%s tests, 0 benchmarks\n' "${#inventory[@]}"
}
check_ignored_inventory >/dev/null
(inventory+=(fixture::unassigned_postgres_read); reject check_ignored_inventory)
(unset 'inventory[0]'; reject check_ignored_inventory)
(unset 'inventory[-1]'; reject check_ignored_inventory)

rust_tests() {
    printf 'test result: ok. %s passed; 0 failed; %s ignored; 0 measured; 0 filtered out; finished in 0.01s\n' \
        "$passed" "${ignored:-0}"
    return "${status:-0}"
}
passed=1 required_test fixture >/dev/null
passed=0 reject required_test fixture
passed=0 ignored=1 reject test_batch fixture
passed=2 reject required_test fixture
passed=2 ignored=1 test_batch fixture >/dev/null
code=0
passed=1 status=101 required_test fixture >/dev/null || code=$?
test "$code" = 101

# A filter for an isolated test must not execute it against the default database
# or try to run a second, empty batch. A mixed filter still runs its ordinary cases.
rust_tests() {
    if [[ "$1" == --list ]]; then
        local names=()
        if [[ "$*" != *"--skip $recovery_test"* ]]; then names+=("$recovery_test"); fi
        if [[ "$2" == recovery_tests:: ]]; then names+=(fixture::recovery_tests::ordinary); fi
        printf '%s: test\n' "${names[@]}"
        printf '%s tests, 0 benchmarks\n' "${#names[@]}"
        return 0
    fi
    case "$*" in
        "--ignored --exact $recovery_test")
            [[ "$POSTGRES_DB" == dbadmin_dataset_recovery_test ]] || return 1
            ;;
        "recovery_tests:: --include-ignored --test-threads=1 --skip $recovery_test")
            [[ "$POSTGRES_DB" == rust_test ]] || return 1
            ;;
        *) return 1 ;;
    esac
    echo "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"
}
POSTGRES_DB=rust_test filtered_tests "$recovery_test" >/dev/null
mixed=$(POSTGRES_DB=rust_test filtered_tests recovery_tests::)
test "$(grep -c '^test result: ok' <<< "$mixed")" = 2

# A filter that only matches a dedicated environment cannot pass on zero
# tests. A broader filter must still exercise the supported cases.
rust_tests() {
    if [[ "$1" == --list ]]; then
        if [[ "$*" != *"--skip $account_test"* ]]; then
            echo "$account_test: test"
            if [[ "$2" == core::user:: ]]; then
                echo "core::user::ordinary: test"
                echo "2 tests, 0 benchmarks"
            else
                echo "1 test, 0 benchmarks"
            fi
        elif [[ "$2" == core::user:: ]]; then
            echo "core::user::ordinary: test"
            echo "1 test, 0 benchmarks"
        else
            echo "0 tests, 0 benchmarks"
        fi
    elif [[ "$1" == core::user:: && "$*" == *"--skip $account_test"* ]]; then
        echo "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"
    else
        echo "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out"
    fi
}
reject filtered_tests "$account_test"
RUST_TEST_COVERAGE=1 reject filtered_tests core::user::
mixed=$(filtered_tests core::user:: 2>&1)
grep -q 'make tests-rust-auth' <<< "$mixed"
grep -q '^test result: ok. 1 passed' <<< "$mixed"

# Failed cases still release their clone. Never treat a missing database, an
# incomplete inventory or a later successful case as a passing batch.
rust_tests() {
    if [[ "$1" == --list ]]; then
        printf '%s: test\n' fixture::ordinary fixture::postgres_first fixture::postgres_second
        printf '%s tests, 0 benchmarks\n' "${reported_count:-3}"
        return
    fi
    case "$*" in
        "fixture --include-ignored --skip fixture::postgres_first --skip fixture::postgres_second") ;;
        "--include-ignored --exact fixture::postgres_first") if [[ "${fail_first:-}" ]]; then return 101; fi ;;
        "--include-ignored --exact fixture::postgres_second") ;;
        *) return 1 ;;
    esac
    echo "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"
}
seed_postgres_cases() { echo seeded; }
psql() {
    if [[ "${broken_clone:-}" && "$*" == *"CREATE DATABASE rust_test TEMPLATE rust_test_seed"* ]]; then return 1; fi
    printf '%s\n' "$*"
}
APP_ENV=test POSTGRES_HOST=postgres POSTGRES_USER=rust_test POSTGRES_DB=rust_test
POSTGRES_PASSWORD=synthetic@rust:test/only
GALARIS_INFERENCE_TEST_DATABASE_URL='postgres://rust_test:synthetic%40rust%3Atest%2Fonly@postgres:5432/rust_test'
mixed=$(test_batch fixture --include-ignored)
test "$(grep -c '^test result: ok' <<< "$mixed")" = 3
test "$(grep -c 'CREATE DATABASE rust_test TEMPLATE rust_test_seed' <<< "$mixed")" = 2
test "$(grep -c 'DROP DATABASE rust_test$' <<< "$mixed")" = 2
reject postgres_cases
reject postgres_cases fixture::postgres_first fixture::postgres_first
reject postgres_cases 'fixture::postgres_first --ignored'
POSTGRES_HOST=other reject test_batch fixture --include-ignored
GALARIS_INFERENCE_TEST_DATABASE_URL=other reject test_batch fixture --include-ignored
reported_count=4 reject test_batch fixture --include-ignored
broken_clone=1 reject test_batch fixture --include-ignored
if failed=$(fail_first=1 test_batch fixture --include-ignored 2>&1); then exit 1; fi
test "$(grep -c 'DROP DATABASE rust_test$' <<< "$failed")" = 2
grep -q '2 executed, 1 failed' <<< "$failed"
grep -q 'ALTER DATABASE rust_test_original RENAME TO rust_test' <<< "$failed"

# The checkout profile needs a live SSH fixture for every case and an
# independent database even though these tests have no postgres_ prefix.
rust_tests() {
    case "$*" in
        "--list claude_checkout_with_ssh --ignored --test-threads=1")
            printf 'fixture::claude_checkout_with_ssh_%s: test\n' first second
            echo '2 tests, 0 benchmarks'
            ;;
        "--ignored --exact fixture::claude_checkout_with_ssh_first"|\
        "--ignored --exact fixture::claude_checkout_with_ssh_second")
            echo "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"
            ;;
        *) return 1 ;;
    esac
}
checkout=$(test_batch claude_checkout_with_ssh --ignored --test-threads=1)
test "$(grep -c 'DROP DATABASE rust_test$' <<< "$checkout")" = 2
grep -q '2 executed, 0 failed' <<< "$checkout"

# A module binary can have shorter names and ignored tests requiring
# dedicated infrastructure. Only the PostgreSQL scenarios use the clones.
rust_tests() {
    case "$*" in
        "--ignored --list -- fixture")
            printf '%s: test\n' fixture::postgres_first fixture::postgres_second fixture::live
            echo '3 tests, 0 benchmarks'
            ;;
        "--ignored --exact fixture::postgres_first"|"--ignored --exact fixture::postgres_second")
            echo "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"
            ;;
        *) return 1 ;;
    esac
}
module=$(module_postgres_tests fixture)
test "$(grep -c 'DROP DATABASE rust_test$' <<< "$module")" = 2
grep -q '2 executed, 0 failed' <<< "$module"

rust_tests() {
    case "$*" in
        "--list app::example::")
            printf '%s: test\n' app::example::nested::needle app::example::nested::need
            echo '2 tests, 0 benchmarks'
            ;;
        "--list app::example::nested::needle --include-ignored --test-threads=1")
            printf 'app::example::nested::needle: test\n1 test, 0 benchmarks\n'
            ;;
        "app::example::nested::needle --include-ignored --test-threads=1")
            echo "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out"
            ;;
        *) return 1 ;;
    esac
}
filtered_tests app::example:: needle >/dev/null
if filtered_tests app::example:: absent 2>/dev/null; then exit 1; fi

# LLVM can count a closure and its containing function separately in LF.
# Use each executable server line once and discard test-only source lines.
coverage_map() {
    awk -f "$(dirname "$0")/coverage-lines.awk" \
        <(printf '%s\n' SF:/build/app/example.rs DA:2,3 DA:99,1 LF:2 LH:2 end_of_record) \
        <(printf '%s\n' SF:/build/app/example.rs "$@")
}
map=$(coverage_map DA:2,0 DA:7,0 LF:3 LH:0 end_of_record)
test "$map" = $'SF:back/app/example.rs\nDA:2,3\nDA:7,0\nLF:2\nLH:1\nend_of_record'
reject coverage_map DA:2,0 DA:2,0 LF:2 LH:0 end_of_record
reject coverage_map DA:2,0 LF:1 LH:0
reject coverage_map DA:2,0 end_of_record
echo "Verified Rust runner selection, isolation and rejection of missing or failing tests."
