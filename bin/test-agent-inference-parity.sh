#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

reference_only=false
if [[ "$#" == 1 && "$1" == --reference-only ]]; then
    reference_only=true
elif [[ "$#" != 0 ]]; then
    echo 'Usage: bin/test-agent-inference-parity.sh [--reference-only]' >&2
    exit 2
fi

project="galaris-agent-parity-$$"
database="$project-postgres"
provider="$project-provider"
reference="$project-reference"
candidate="$project-rust"
reference_files="$project-python-files"
candidate_files="$project-rust-files"
python_image="${GALARIS_AGENT_PARITY_PYTHON_IMAGE:-galaris-backend:latest}"
rust_image="${GALARIS_AGENT_PARITY_RUST_IMAGE:-$project:rust}"
owned_python_image=false
owned_rust_image=false

cleanup() {
    local status=$?
    for container in "$candidate" "$reference" "$provider" "$database"; do
        if docker container inspect "$container" >/dev/null 2>&1; then
            if ((status != 0)) && [[ "$container" != "$database" ]]; then
                docker logs "$container" --tail 35 >&2 || true
            fi
            docker rm --force --volumes "$container" >/dev/null || status=1
        fi
    done
    for volume in "$reference_files" "$candidate_files"; do
        if docker volume inspect "$volume" >/dev/null 2>&1; then
            docker volume rm "$volume" >/dev/null || status=1
        fi
    done
    if [[ "$owned_python_image" == true ]]; then
        docker image rm "$python_image" >/dev/null || status=1
    fi
    if [[ "$owned_rust_image" == true ]]; then
        docker image rm "$rust_image" >/dev/null || status=1
    fi
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

reference_source=(
    --mount "type=bind,source=$PWD/back,target=/reference/back,readonly"
    --mount "type=bind,source=$PWD/tooling/agent-inference-parity,target=/reference/tooling/agent-inference-parity,readonly"
)
if ! docker run --rm --network none "${reference_source[@]}" --entrypoint python "$python_image" \
    /reference/tooling/agent-inference-parity/parity.py version; then
    if [[ -n "${GALARIS_AGENT_PARITY_PYTHON_IMAGE:-}" ]]; then
        echo 'The selected Python test image must match the locked Pydantic AI version.' >&2
        exit 1
    fi
    python_image="$project:python"
    docker build --tag "$python_image" --target builder \
        --build-context harness_manager=./harness_manager \
        --build-context code_executor=./code-executor \
        --build-context galaris_exec_source=./galaris-exec \
        --build-context product_docs=./docs \
        --build-context project_docs=./project ./back
    owned_python_image=true
fi
if [[ "$reference_only" == false ]]; then
    if [[ -z "${GALARIS_AGENT_PARITY_RUST_IMAGE:-}" ]]; then
        docker build --target runtime --tag "$rust_image" \
            --build-context galaris_exec_source=./galaris-exec \
            --build-context skills_source=./back/app/skill/system_skills \
            --build-context product_docs=./docs \
            --build-context project_docs=./project \
            --build-context code_executor=./code-executor ./back-rust
        owned_rust_image=true
    else
        docker image inspect "$rust_image" >/dev/null
    fi
fi

postgres_user=parity
postgres_password=synthetic_parity_database_password
docker run --detach --name "$database" --network none \
    --tmpfs /var/lib/postgresql/data \
    -e "POSTGRES_USER=$postgres_user" -e "POSTGRES_PASSWORD=$postgres_password" \
    -e POSTGRES_DB=python_reference pgvector/pgvector:pg17 >/dev/null

for ((attempt=0; attempt<60; attempt++)); do
    if docker exec "$database" pg_isready -h 127.0.0.1 -U "$postgres_user" -d python_reference >/dev/null 2>&1; then
        break
    fi
    sleep 1
done
docker exec "$database" pg_isready -h 127.0.0.1 -U "$postgres_user" -d python_reference
if [[ "$reference_only" == false ]]; then
    docker exec "$database" createdb -U "$postgres_user" rust_candidate
fi

# These services share only the isolated PostgreSQL container's loopback interface.
network=(--network "container:$database")
environment=(
    -e APP_ENV=test -e AUTH_SECRET_KEY=synthetic-parity-auth-key-00000000001
    -e ENCRYPTION_MASTER_KEY=synthetic-parity-encryption-key-000001
    -e BROWSER_EXECUTOR_TOKEN=synthetic-parity-browser-key-0000001
    -e LOGFIRE_TOKEN= -e LOGFIRE_SEND_TO_LOGFIRE=false
    -e POSTGRES_HOST=127.0.0.1 -e "POSTGRES_USER=$postgres_user"
    -e "POSTGRES_PASSWORD=$postgres_password"
)
python_options=(
    "${network[@]}" "${reference_source[@]}" "${environment[@]}"
    --workdir /reference/back --tmpfs /scratch:mode=1777 -e TMPDIR=/scratch
    -e PYTHONDONTWRITEBYTECODE=1 -e PYTHONPATH=/reference/back -e LOGURU_LEVEL=INFO
)
python_test=/reference/tooling/agent-inference-parity/parity.py
docker run --rm --name "$project-python-dbadmin" "${python_options[@]}" \
    -e POSTGRES_DB=python_reference --entrypoint python "$python_image" \
    -m core.dbadmin synchronize --mode test
docker volume create "$reference_files" >/dev/null
docker run --rm "${python_options[@]}" -e POSTGRES_DB=python_reference --user 0:0 \
    --mount "type=volume,source=$reference_files,target=/data/files" \
    --entrypoint python "$python_image" "$python_test" seed python

if [[ "$reference_only" == false ]]; then
    docker run --rm "${network[@]}" "${environment[@]}" -e POSTGRES_DB=rust_candidate -e LOG_LEVEL=ERROR \
        "$rust_image" dbadmin synchronize --mode test
    docker volume create "$candidate_files" >/dev/null
    docker run --rm "${python_options[@]}" -e POSTGRES_DB=rust_candidate --user 0:0 \
        --mount "type=volume,source=$candidate_files,target=/data/files" \
        --entrypoint python "$python_image" "$python_test" seed rust
fi

docker run --detach --name "$provider" "${python_options[@]}" \
    --entrypoint python "$python_image" "$python_test" provider >/dev/null
docker run --detach --name "$reference" "${python_options[@]}" -e POSTGRES_DB=python_reference \
    --mount "type=volume,source=$reference_files,target=/data/files,readonly" \
    --entrypoint python "$python_image" \
    -m uvicorn main:app --host 127.0.0.1 --port 8001 >/dev/null
if [[ "$reference_only" == false ]]; then
    docker run --detach --name "$candidate" "${network[@]}" "${environment[@]}" \
        -e POSTGRES_DB=rust_candidate -e GALARIS_FILE_ROOT=/data/files \
        --mount "type=volume,source=$candidate_files,target=/data/files,readonly" \
        "$rust_image" >/dev/null
fi

docker run --rm "${python_options[@]}" --entrypoint python "$python_image" \
    "$python_test" verify "$reference_only"
