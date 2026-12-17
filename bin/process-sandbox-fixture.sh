# Only for the synthetic test suite. No supervisor socket or application mounts.
run_process_sandbox() {
    local image=$1
    docker run --rm --pull=never --network=none --read-only --user=65532:65532 \
        --cap-drop=ALL --security-opt=no-new-privileges --memory=128m --memory-swap=128m \
        --cpus=0.5 --pids-limit=128 --ulimit=nproc=16:16 -i "$image"
}
