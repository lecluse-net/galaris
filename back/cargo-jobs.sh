#!/usr/bin/env bash
# Bound concurrent rustc processes. A single large crate can exceed this budget.
set -euo pipefail

build_jobs() {
    local cpus=$1 available=$2 group=$3 quota period limit current file
    if [[ -r $group/cpu.max ]]; then
        read -r quota period < "$group/cpu.max"
        if [[ $quota != max && $((quota / period)) -lt $cpus ]]; then
            cpus=$((quota / period))
        fi
    fi
    if [[ -r $group/memory.current ]]; then
        read -r current < "$group/memory.current"
        for file in memory.max memory.high; do
            [[ -r $group/$file ]] || continue
            read -r limit < "$group/$file"
            if [[ $limit != max && $((limit - current)) -lt $available ]]; then
                available=$((limit - current))
            fi
        done
    fi
    # Reserve 1 GiB and allow 2 GiB per job, with a minimum of one.
    local jobs=$(( (available / 1073741824 - 1) / 2 ))
    if (( jobs > cpus )); then jobs=$cpus; fi
    if (( jobs < 1 )); then jobs=1; fi
    printf '%s\n' "$jobs"
}

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
    if [[ -n ${CARGO_BUILD_JOBS:-} ]]; then
        [[ $CARGO_BUILD_JOBS =~ ^[1-9][0-9]*$ ]] || {
            echo 'CARGO_BUILD_JOBS must be a positive integer' >&2
            exit 2
        }
        echo "$CARGO_BUILD_JOBS"
    else
        available=$(awk '/^MemAvailable:/ {print $2}' /proc/meminfo)
        build_jobs "$(nproc)" "$((available * 1024))" /sys/fs/cgroup
    fi
fi
