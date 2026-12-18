#!/usr/bin/env bash
# A busy Docker host can run out of default subnets before it runs out of
# capacity. Allocate only the requested disposable test network. Keep every
# caller-supplied option (in particular --internal) on the bounded fallback.
create_test_network() {
    local name=$1 error status attempt slot subnet
    shift
    if error=$(docker network create "$@" "$name" 2>&1); then return 0; else status=$?; fi
    if [[ "$error" == *'address pools have been fully subnetted'* ]]; then
        for ((attempt=0; attempt<128; attempt++)); do
            slot=$((($$ + attempt) % 128))
            subnet="10.253.$((240 + slot / 16)).$((16 * (slot % 16)))/28"
            if error=$(docker network create "$@" --subnet "$subnet" "$name" 2>&1); then
                return 0
            else
                status=$?
            fi
            if [[ "$error" != *'Pool overlaps'* && "$error" != *'overlaps with other one'* ]]; then break; fi
        done
    fi
    echo "$error" >&2
    return "$status"
}
