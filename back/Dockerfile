ARG GALARIS_QUALIFICATION_CARGO_MODE=stock
FROM rust:1.97.1-slim-trixie@sha256:8e8cf8f7fd54a2d23d5a743b3a03f56e26b6c774276c33fa0595111704ebb15c AS native-runtime-source
WORKDIR /src
COPY Cargo.toml Cargo.lock *.rs ./
COPY core/Cargo.toml core/*.rs core/
COPY core/authorize/Cargo.toml core/authorize/*.rs core/authorize/
COPY core/authorize/privileges.catalog core/authorize/
COPY core/backup/ core/backup/
COPY core/database/Cargo.toml core/database/*.rs core/database/
COPY core/dbadmin/Cargo.toml core/dbadmin/*.rs core/dbadmin/schema_catalog.sql core/dbadmin/
COPY core/dbadmin/release_obligations.json core/dbadmin/
COPY core/dbadmin/schema/ core/dbadmin/schema/
COPY core/dbadmin/tests/probes/ core/dbadmin/tests/probes/
COPY core/editorial/ core/editorial/
COPY core/util/tests/editorial_runtime_parity.json core/util/tests/
COPY core/http/ core/http/
COPY core/i18n/Cargo.toml core/i18n/*.rs core/i18n/native_catalog.json core/i18n/
COPY core/params/Cargo.toml core/params/*.rs core/params/*.json core/params/
COPY core/params/prompt_defaults/ core/params/prompt_defaults/
COPY core/socket/ core/socket/
COPY core/storage/Cargo.toml core/storage/*.rs core/storage/
COPY core/team/Cargo.toml core/team/*.rs core/team/
COPY core/user/Cargo.toml core/user/*.rs core/user/
COPY app/agent/Cargo.toml app/agent/*.rs app/agent/
COPY app/agent/default_seed.json app/agent/
COPY app/agent/assets/galaris-avatar.jpg app/agent/assets/
COPY app/calendar/Cargo.toml app/calendar/*.rs app/calendar/
COPY app/chat/Cargo.toml app/chat/*.rs app/chat/
COPY app/connection/Cargo.toml app/connection/*.rs app/connection/
COPY app/contact/Cargo.toml app/contact/*.rs app/contact/
COPY app/conversation/Cargo.toml app/conversation/*.rs app/conversation/
COPY app/dashboard/Cargo.toml app/dashboard/*.rs app/dashboard/
COPY app/document/Cargo.toml app/document/*.rs app/document/
COPY app/document/data/legacy_transfer.rs app/document/data/
COPY app/document/effective_sharing.sql app/document/
COPY app/document/effective_sharing_user_policies.sql app/document/
COPY app/documentation/Cargo.toml app/documentation/*.rs app/documentation/
COPY app/dream/Cargo.toml app/dream/*.rs app/dream/
COPY app/file_share/Cargo.toml app/file_share/*.rs app/file_share/
COPY app/goal/Cargo.toml app/goal/*.rs app/goal/
COPY app/harness/Cargo.toml app/harness/*.rs app/harness/
COPY app/harness/checkpoint/ app/harness/checkpoint/
COPY app/harnesses/Cargo.toml app/harnesses/*.rs app/harnesses/runtime_catalogue.json app/harnesses/
COPY app/incident/Cargo.toml app/incident/*.rs app/incident/
COPY app/llm/Cargo.toml app/llm/*.rs app/llm/*.sql app/llm/bootstrap_catalogue.json app/llm/
COPY app/llm/provider_catalogue_builtins.json app/llm/
COPY app/mcp/Cargo.toml app/mcp/*.rs app/mcp/
COPY app/memory/Cargo.toml app/memory/*.rs app/memory/contact_email_profile.dat app/memory/context_policy.md app/memory/
COPY app/messenger/Cargo.toml app/messenger/*.rs app/messenger/
COPY app/plugin/Cargo.toml app/plugin/*.rs app/plugin/
COPY app/process/Cargo.toml app/process/*.rs app/process/
COPY app/services/Cargo.toml app/services/*.rs app/services/deferred_configuration.sql app/services/builtin_seed.json app/services/descriptions.catalog.json app/services/protocol_parameters.json app/services/file_indexing_modes.json app/services/native_permission_catalog.json app/services/
COPY app/services/file_share_function_catalogue.json app/services/
COPY app/services/service_catalog/ app/services/service_catalog/
COPY app/services/tool_rename_catalog.json app/services/
COPY app/services/conversation_tool_catalog.json app/services/
COPY app/services/policy_transfer_catalog.json app/services/policy_transfer_*.sql app/services/
COPY app/services/media_retirement_catalog.json app/services/
COPY app/share/Cargo.toml app/share/*.rs app/share/
COPY app/skill/Cargo.toml app/skill/*.rs app/skill/bootstrap_catalogue.json app/skill/
COPY app/task/Cargo.toml app/task/*.rs app/task/
COPY app/topic/*.rs app/topic/
COPY app/voice/Cargo.toml app/voice/*.rs app/voice/
COPY app/voice/assets/ app/voice/assets/
COPY bridge/code_server/Cargo.toml bridge/code_server/*.rs bridge/code_server/
COPY bridge/hermes/Cargo.toml bridge/hermes/*.rs bridge/hermes/
COPY bridge/mail/Cargo.toml bridge/mail/*.rs bridge/mail/

FROM native-runtime-source AS native-runtime-stock
RUN cargo fetch --locked
RUN --network=none cargo build --locked --offline --release -p galaris-runtime --bins

# Used only by the optional local qualification build. Cache mounts may be
# empty after BuildKit GC. The exported image carries everything Cargo and
# downstream stages need even on a different builder or without a cache mount.
FROM native-runtime-source AS native-runtime-local-cache-v1
ARG TARGETARCH
ARG TARGETVARIANT
RUN --mount=type=cache,id=galaris-qualification-cargo-registry-v1,target=/galaris-cache-registry,sharing=locked <<'FETCH'
set -eu
CARGO_HOME=/galaris-cache-registry cargo fetch --locked
install -d "$CARGO_HOME/registry"
for part in index cache; do
    if [ -d "/galaris-cache-registry/registry/$part" ]; then
        cp -a "/galaris-cache-registry/registry/$part" "$CARGO_HOME/registry/"
    fi
done
if [ -d /galaris-cache-registry/git ]; then
    cp -a /galaris-cache-registry/git "$CARGO_HOME/"
fi
FETCH

ARG GALARIS_QUALIFICATION_CARGO_GRAPH=unscoped
RUN --network=none --mount=type=cache,id=galaris-qualification-cargo-release-v2-${TARGETARCH}-${TARGETVARIANT}-${GALARIS_QUALIFICATION_CARGO_GRAPH},target=/galaris-cache-build,sharing=locked <<'BUILD'
#!/bin/bash
set -euo pipefail
test "$(pwd -P)" = /src
test ! -e /src/target
test ! -L /src/target
export CARGO_TARGET_DIR=/src/target
key=$({
    printf 'architecture=%s/%s\n' "$TARGETARCH" "${TARGETVARIANT:-}"
    rustc -vV
    find . -path ./target -prune -o -type f \( -name Cargo.toml -o -name Cargo.lock -o -path './.cargo/config*' \) -print0 \
        | LC_ALL=C sort -z | xargs -0 sha256sum
} | sha256sum)
members=$(cargo tree --locked --offline --workspace --depth 0 --prefix none --format '{p}')
packages=$(printf '%s\n' "$members" | awk '
    NF == 0 { next }
    NF != 3 || $1 !~ /^[A-Za-z0-9_-]+$/ || $3 !~ /^\(\/src(\/[^)]*)?\)$/ { exit 1 }
    { print $1; seen++ }
    END { if (!seen) exit 1 }
')
args=()
for package in $packages; do args+=(--package "$package"); done
test "${#args[@]}" -gt 0

if [ -f /galaris-cache-build/key ] && [ "$(cat /galaris-cache-build/key)" = "$key" ] && [ -d /galaris-cache-build/target ]; then
    cp -a --reflink=auto /galaris-cache-build/target /src/target
    # Archive mtimes need not grow between snapshots. Always rebuild workspace
    # packages instead of trusting their previous fingerprints.
    cargo clean --target-dir /src/target --release --locked --offline "${args[@]}"
    printf '%s\n' 'Seeded dependency artifacts from the local Cargo cache.'
else
    printf '%s\n' 'Cold local Cargo dependency cache.'
fi
cargo build --locked --offline --release -p galaris-runtime --bins

rm -f /galaris-cache-build/key
rm -rf /galaris-cache-build/target
cp -a --reflink=auto /src/target /galaris-cache-build/target
cargo clean --target-dir /galaris-cache-build/target --release --locked --offline "${args[@]}"
printf '%s\n' "$key" > /galaris-cache-build/key
BUILD

FROM native-runtime-${GALARIS_QUALIFICATION_CARGO_MODE} AS native-runtime

FROM native-runtime AS native-dbadmin-qualification
COPY --from=arigaio/atlas:1.3.10@sha256:971adc207bd2ac243b3152d8b99190d206aa8f1660b4228a1d889a262568d670 /atlas /bin/atlas
COPY core/dbadmin/_internal/expand.hcl /opt/galaris/dbadmin/expand.hcl
RUN install -d /data/files /data/skills /data/plugins/catalog \
    && install -d -m 0700 /data/update-diagnostics

# Share the distribution's media type catalogue without pulling the legacy
# application or its interpreter into the standalone image.
FROM ubuntu:26.04@sha256:6a06111c3b0a8600feadb270aec771dc239bf407b25625f93f44ab00e11f4d3c AS mime-data
RUN apt-get update && apt-get install -y --no-install-recommends media-types \
    && rm -rf /var/lib/apt/lists/*

# Both maintenance packages use the same verified repository for the major
# version that produced the server's physical PostgreSQL archives.
FROM ubuntu:26.04@sha256:6a06111c3b0a8600feadb270aec771dc239bf407b25625f93f44ab00e11f4d3c AS postgres-client-repository
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
RUN install -d /usr/share/keyrings \
    && curl --fail --silent --show-error https://www.postgresql.org/media/keys/ACCC4CF8.asc -o /usr/share/keyrings/pgdg.asc \
    && echo '0144068502a1eddd2a0280ede10ef607d1ec592ce819940991203941564e8e76  /usr/share/keyrings/pgdg.asc' | sha256sum -c - \
    && printf '%s\n' 'deb [signed-by=/usr/share/keyrings/pgdg.asc] https://apt.postgresql.org/pub/repos/apt resolute-pgdg main' > /etc/apt/sources.list.d/pgdg.list

# Qualification image for the standalone backend. An explicit command can
# still select fewer features for a deliberately scoped qualification.
# The current production target still starts the hybrid application below.
FROM ubuntu:26.04@sha256:6a06111c3b0a8600feadb270aec771dc239bf407b25625f93f44ab00e11f4d3c AS native-http-stage
RUN apt-get update -o APT::Update::Error-Mode=any \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=postgres-client-repository /usr/share/keyrings/pgdg.asc /usr/share/keyrings/pgdg.asc
COPY --from=postgres-client-repository /etc/apt/sources.list.d/pgdg.list /etc/apt/sources.list.d/pgdg.list
RUN apt-get update -o APT::Update::Error-Mode=any \
    && apt-get install -y --no-install-recommends postgresql-client-17 \
    && rm -rf /var/lib/apt/lists/*
ARG GALARIS_BUILD_VERSION=unknown
ARG GALARIS_BUILD_REVISION=unknown
COPY --from=native-runtime /src/target/release/galaris-runtime /usr/local/bin/galaris-runtime
COPY app/memory/contact_email_profile.LICENSE /usr/share/doc/galaris/IDNA-profile-LICENSE
COPY app/voice/assets/LICENSE-*.txt app/voice/assets/README.md /usr/share/doc/galaris/voice/
COPY --from=mime-data /etc/mime.types /etc/mime.types
COPY --from=arigaio/atlas:1.3.10@sha256:971adc207bd2ac243b3152d8b99190d206aa8f1660b4228a1d889a262568d670 /atlas /bin/atlas
COPY core/dbadmin/_internal/expand.hcl /opt/galaris/dbadmin/expand.hcl
COPY app/skill/system_skills/ /opt/galaris/system-skills/
COPY --from=product_docs . /opt/galaris-documentation/docs/
COPY --from=project_docs decisions/ /opt/galaris-documentation/project/decisions/
COPY --from=project_docs plans/ /opt/galaris-documentation/project/plans/
RUN printf '%s\n' "$GALARIS_BUILD_VERSION" > /opt/galaris-version \
    && printf '%s\n' "$GALARIS_BUILD_REVISION" > /opt/galaris-revision \
    && install -d -o 1000 -g 1000 /data/files /data/skills /data/plugins/catalog \
    && install -d -m 0700 -o 1000 -g 1000 /data/update-diagnostics
USER 1000:1000
ENTRYPOINT ["/usr/local/bin/galaris-runtime", "serve-native-http"]
CMD ["--bootstrap-compiled", "--task-scheduler", "--conversation-scheduler", "--socket-avatar", "--container-network"]

FROM native-runtime AS plugin-fixtures
RUN rustup target add wasm32v1-none
COPY app/plugin/tests/fixtures/*.rs ./
RUN --network=none rustc --edition 2024 --target wasm32v1-none --crate-type cdylib \
    -C opt-level=s -C panic=abort -C strip=symbols preview_note.rs -o /preview-note.wasm
RUN --network=none rustc --edition 2024 --target wasm32v1-none --crate-type cdylib \
    -C opt-level=s -C panic=abort -C strip=symbols document_note.rs -o /document-note.wasm

FROM ubuntu:26.04@sha256:6a06111c3b0a8600feadb270aec771dc239bf407b25625f93f44ab00e11f4d3c AS base

# Reserve the development UID for the existing app user contract.
RUN if id ubuntu >/dev/null 2>&1; then userdel -r ubuntu; fi

ARG GALARIS_BUILD_VERSION=unknown

ENV PYTHONUNBUFFERED=1 \
    PYTHONDONTWRITEBYTECODE=1 \
    PYTHONPYCACHEPREFIX=/tmp/pycache \
    UV_PROJECT_ENVIRONMENT=/app/.venv \
    PATH="/app/.venv/bin:$PATH" \
    TZ=UTC

RUN printf '%s\n' "$GALARIS_BUILD_VERSION" > /opt/galaris-version

# Apply available security updates to the pinned base before installing packages.
RUN apt-get update && apt-get upgrade -y && apt-get install -y --no-install-recommends \
    python3.14 python3.14-venv python-is-python3 ca-certificates curl libgssapi-krb5-2 \
    tzdata \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

# Install uv
COPY --from=ghcr.io/astral-sh/uv:0.11@sha256:77280f2f771df71f90786c314fe1bbc1e023feac652969bbf139c280babf2eb7 /uv /bin/uv

# Install Atlas
COPY --from=arigaio/atlas:1.3.10@sha256:971adc207bd2ac243b3152d8b99190d206aa8f1660b4228a1d889a262568d670 /atlas /bin/atlas

# Install system dependencies
# Keep dump/restore tools on the server's PostgreSQL major version.
COPY --from=postgres-client-repository /usr/share/keyrings/pgdg.asc /usr/share/keyrings/pgdg.asc
COPY --from=postgres-client-repository /etc/apt/sources.list.d/pgdg.list /etc/apt/sources.list.d/pgdg.list

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    ffmpeg \
    libasound2-plugins \
    libpq5 \
    pulseaudio \
    pulseaudio-utils \
    postgresql-client-17 \
    libreoffice-writer \
    libreoffice-calc \
    libreoffice-impress \
    libreoffice-draw \
    pandoc \
    fonts-liberation \
    fonts-dejavu-core \
    tesseract-ocr \
    tesseract-ocr-eng \
    tesseract-ocr-fra \
    && rm -rf /var/lib/apt/lists/*

FROM base AS bpmn-schemas
WORKDIR /opt/galaris-bpmn
COPY bpmn-schemas.sha256 ./
RUN set -eu; \
    while read -r checksum filename; do \
        curl --fail --silent --show-error --location --retry 3 --connect-timeout 10 --max-time 30 \
            "https://www.omg.org/spec/BPMN/20100501/${filename}" --output "${filename}"; \
    done < bpmn-schemas.sha256; \
    sha256sum --check bpmn-schemas.sha256

# Compilers stay in build stages, never in the production image.
FROM base AS build-tools

RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential \
    libpq-dev \
    libkrb5-dev \
    python3.14-dev \
    && rm -rf /var/lib/apt/lists/*

# -----------------------------
# Builder stage (for dev with build tools)
# -----------------------------
FROM build-tools AS builder

# Build argument for user ID (to match host user for dev volumes)
ARG USER_ID=1000

# Create app user with specified UID for dev
RUN addgroup --system app && \
    adduser --system --ingroup app --uid ${USER_ID} app && \
    chown -R app:app /app && install -d -m 0700 -o app -g app /run/galaris-claude

# Install dependencies only (without project) for layer caching
COPY pyproject.toml ./
COPY uv.lock ./
RUN uv sync --frozen --no-cache --no-install-project --group dev
COPY --from=bpmn-schemas /opt/galaris-bpmn /opt/galaris-bpmn
COPY core/dbadmin/_internal/expand.hcl /opt/galaris/dbadmin/expand.hcl
COPY app/skill/system_skills/ /opt/galaris/system-skills/
COPY --from=native-runtime /src/target/release/galaris-runtime /opt/galaris/runtime-v126/galaris-runtime
COPY app/memory/contact_email_profile.LICENSE /usr/share/doc/galaris/IDNA-profile-LICENSE
COPY app/voice/assets/LICENSE-*.txt app/voice/assets/README.md /usr/share/doc/galaris/voice/
COPY --from=native-runtime /src/target/release/galaris-claude-launch /opt/galaris/galaris-claude-launch
RUN ln -s /opt/galaris/runtime-v126/galaris-runtime /usr/local/bin/galaris-runtime \
    && ln -s galaris-claude-launch /opt/galaris/galaris-claude-task
COPY --from=plugin-fixtures /preview-note.wasm /document-note.wasm /opt/galaris/samples/

# Copy source and install project
COPY . .
RUN uv sync --frozen --no-cache

# Keep manager-only changes outside the dependency installation layers.
COPY --from=harness_manager main.py update.py Makefile pyproject.toml uv.lock README.md .env.example /opt/galaris-harness-manager/
COPY --from=code_executor Dockerfile runtime.py profiles.py provision-credential.py deploy.py /opt/galaris-code-deployment/
COPY --from=code_executor extension/ /opt/galaris-code-deployment/extension/
COPY --from=code_executor security-deps/ /opt/galaris-code-deployment/security-deps/
COPY --from=product_docs . /opt/galaris-documentation/docs/
COPY --from=project_docs decisions/ /opt/galaris-documentation/project/decisions/
COPY --from=project_docs plans/ /opt/galaris-documentation/project/plans/

ARG GALARIS_BUILD_REVISION=unknown
RUN printf '%s\n' "$GALARIS_BUILD_REVISION" > /opt/galaris-revision

# -----------------------------
# Production dependencies, cached independently of application source changes.
# -----------------------------
FROM build-tools AS prod-builder

ENV UV_PROJECT_ENVIRONMENT=/opt/venv

COPY pyproject.toml uv.lock ./
RUN uv sync --frozen --no-cache --no-dev --no-install-project
COPY . .
RUN uv sync --frozen --no-cache --no-dev

# -----------------------------
# Production stage
# -----------------------------
FROM base AS prod-stage

# Create the non-root production user and pre-own the persistent data mount.
# Docker preserves this ownership when it initializes an empty named volume.
RUN addgroup --system app && \
    adduser --system --ingroup app app && \
    mkdir -p /data /tmp/galaris-cache && \
    chown app:app /data /tmp/galaris-cache && install -d -m 0700 -o app -g app /run/galaris-claude

# Override venv location to be outside /app (avoid volume mount overwrite)
ENV UV_PROJECT_ENVIRONMENT=/opt/venv \
    PATH="/opt/venv/bin:$PATH" \
    XDG_CACHE_HOME=/tmp/galaris-cache

# Copy the completed environment; production never installs build dependencies.
COPY --from=prod-builder --chown=app:app /opt/venv /opt/venv
COPY --from=bpmn-schemas /opt/galaris-bpmn /opt/galaris-bpmn
COPY core/dbadmin/_internal/expand.hcl /opt/galaris/dbadmin/expand.hcl
COPY --from=native-runtime /src/target/release/galaris-runtime /opt/galaris/runtime-v126/galaris-runtime
COPY app/memory/contact_email_profile.LICENSE /usr/share/doc/galaris/IDNA-profile-LICENSE
COPY app/voice/assets/LICENSE-*.txt app/voice/assets/README.md /usr/share/doc/galaris/voice/
COPY --from=native-runtime /src/target/release/galaris-claude-launch /opt/galaris/galaris-claude-launch
RUN ln -s /opt/galaris/runtime-v126/galaris-runtime /usr/local/bin/galaris-runtime \
    && ln -s galaris-claude-launch /opt/galaris/galaris-claude-task
COPY --chown=app:app . /app/
# Only distributable files, never host .env, instances or local environments.
COPY --from=harness_manager main.py update.py Makefile pyproject.toml uv.lock README.md .env.example /opt/galaris-harness-manager/
COPY --from=code_executor Dockerfile runtime.py profiles.py provision-credential.py deploy.py /opt/galaris-code-deployment/
COPY --from=code_executor extension/ /opt/galaris-code-deployment/extension/
COPY --from=code_executor security-deps/ /opt/galaris-code-deployment/security-deps/
COPY --from=product_docs . /opt/galaris-documentation/docs/
COPY --from=project_docs decisions/ /opt/galaris-documentation/project/decisions/
COPY --from=project_docs plans/ /opt/galaris-documentation/project/plans/

# The distribution interpreter has no global pip; uv owns the application venv.
ARG GALARIS_BUILD_REVISION=unknown
RUN printf '%s\n' "$GALARIS_BUILD_REVISION" > /opt/galaris-revision

USER app

ENTRYPOINT ["/usr/local/bin/galaris-runtime", "serve"]
CMD ["uvicorn", "main:app", "--host", "0.0.0.0", "--port", "8000", "--proxy-headers", "--forwarded-allow-ips", "*"]
