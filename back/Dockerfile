FROM rust:1.100.1-slim-trixie@sha256:bdf548b9314415469f081d13981d641e7720fb716ca288af2006993cdf8fd819 AS rust-dependencies
WORKDIR /build
ENV TMPDIR=/build/scratch
RUN mkdir -p "$TMPDIR" \
    && apt-get update \
    && apt-get install -y --no-install-recommends libclang-dev libkrb5-dev libssl-dev pkg-config \
    && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock cargo-progress.sh ./
COPY --parents */*/Cargo.toml ./
# Cargo resolves even optional path dependencies before build.rs runs.
# In a distribution without a discovered adapter, omit only that local
# package and its root edge. Keep every registry version and checksum locked.
RUN <<'SH'
set -eu
while read -r package path; do
    if [ ! -f "$path/Cargo.toml" ]; then
        sed -i "/^$package = /d" Cargo.toml
        awk -v package="$package" 'BEGIN { RS=""; ORS="\n\n" }
            $2 != "name" || $4 != "\"" package "\"" { print }
        ' Cargo.lock | sed "/^ \"$package\",$/d" > Cargo.lock.installed
        mv Cargo.lock.installed Cargo.lock
    fi
done <<EOF
$(awk -F '"' '/^galaris-bridge-[a-z0-9_-]+ = .* # discovered$/ { split($1, fields, " "); print fields[1], $2 }' Cargo.toml)
EOF
bash cargo-progress.sh fetch --locked
SH

FROM rust-dependencies AS builder
COPY cargo-jobs.sh cargo-sources.sh ./
COPY build.rs main.rs modules.rs execution_ports.rs voice_bindings.rs work_bindings.rs mcp_bindings.rs messaging_test_bindings.rs file_bindings.rs service_bindings.rs orchestration_bindings.rs inference_bindings.rs conversation_bindings.rs installation_assistant.rs ./
COPY migrations ./migrations
COPY tests/backend ./tests/backend
COPY app ./app
COPY bridge ./bridge
COPY core ./core
COPY assets/agent/galaris.jpg ./assets/agent/galaris.jpg

FROM rust-dependencies AS instance-tools
WORKDIR /instance
COPY --from=instance_source . ./
RUN --network=none cargo test --locked --offline && cargo build --locked --offline --release

FROM builder AS check
ARG CARGO_BUILD_JOBS
ARG TARGETARCH
# Compile dependencies in parallel, then check the large test harness separately.
RUN --network=none --mount=type=cache,id=galaris-check-${TARGETARCH},target=/build/target,sharing=locked \
    set -eu; CARGO_BUILD_JOBS=$(bash cargo-jobs.sh); export CARGO_BUILD_JOBS; \
    bash cargo-sources.sh; \
    cargo check --locked --offline --bin galaris-backend; \
    cargo check --locked --offline --workspace --all-targets --jobs 1

FROM builder AS release
ARG CARGO_BUILD_JOBS
ARG CARGO_INCREMENTAL=1
ARG SERVER_PROFILE=release
ARG TARGETARCH
ENV CARGO_TARGET_DIR=/build/local-cache
# Cargo uses mtimes. Recheck the root even when switching to older sources.
RUN --network=none --mount=type=cache,id=galaris-${SERVER_PROFILE}-${TARGETARCH},target=/build/local-cache,sharing=locked \
    set -eu; CARGO_BUILD_JOBS=$(bash cargo-jobs.sh); export CARGO_BUILD_JOBS; \
    echo "Building server (profile=$SERVER_PROFILE, jobs=$CARGO_BUILD_JOBS)"; \
    case "$SERVER_PROFILE" in local|release) ;; *) echo "Invalid server profile" >&2; exit 2 ;; esac; \
    bash cargo-sources.sh; \
    bash cargo-progress.sh build --profile "$SERVER_PROFILE" --locked --offline; \
    cp "$CARGO_TARGET_DIR/$SERVER_PROFILE/galaris-backend" /build/galaris-backend; \
    if [ -r /sys/fs/cgroup/memory.peak ]; then echo "Build memory peak (bytes): $(cat /sys/fs/cgroup/memory.peak)"; fi

FROM pgvector/pgvector:1.0.0-pg17@sha256:5b07d56d9dff59b4dcfa6bb385f1870c9c4a2f30389bab4444e8d361e0739061 AS dbadmin-reference
COPY --from=release /build/galaris-backend /usr/local/bin/
RUN mkdir /build-dbadmin && chown postgres /build-dbadmin
USER postgres
WORKDIR /build-dbadmin
RUN --network=none set -eu; \
    initdb -D cluster --no-sync --encoding=UTF8 --locale=C.UTF-8; \
    pg_ctl -D cluster -o "-k /build-dbadmin -h '' -F" -w start; \
    galaris-backend build-dbadmin-reference > reference.json; \
    pg_ctl -D cluster -m fast -w stop; \
    sha256sum reference.json > reference.sum; \
    cut -d ' ' -f 1 reference.sum > reference.sha256

FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 AS claude-package
ARG TARGETARCH
WORKDIR /package
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl unzip \
    && rm -rf /var/lib/apt/lists/*
# The wheel is pinned per architecture. Only the native
# executable is copied to runtime.
RUN set -eu; \
    case "$TARGETARCH" in \
        amd64) wheel=https://files.pythonhosted.org/packages/51/39/f6ae2c79c7ff2bc57b5885ba90a60d3acd1f6270a988d27d4ae9c878fc76/claude_agent_sdk-0.2.200-py3-none-manylinux_2_17_x86_64.whl; \
            digest=344b9033b3568ca50ba00b19dea6ed6fbb59dedc8dc3a6c47ab5697d978af210 ;; \
        arm64) wheel=https://files.pythonhosted.org/packages/2e/fa/38f60347b0846fcfd478a97b375bf1515b52d66842a8aaffeff34065fe77/claude_agent_sdk-0.2.200-py3-none-manylinux_2_17_aarch64.whl; \
            digest=d286b63b54dc1325d0e6741f72a4375af0b4d8784d19b6301881fb3ce7deb87b ;; \
        *) echo "Unsupported Claude Agent architecture: $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    curl --fail --silent --show-error --location "$wheel" -o claude.whl; \
    printf '%s  claude.whl\n' "$digest" | sha256sum --check -; \
    unzip -p claude.whl claude_agent_sdk/_bundled/claude > claude; \
    chmod 0755 claude; \
    rm claude.whl

FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 AS bpmn-schemas
WORKDIR /opt/galaris-bpmn
COPY bpmn-schemas/ ./
COPY bpmn-schemas.sha256 ./
RUN --network=none sha256sum --check --strict bpmn-schemas.sha256

# Keep test utilities independent of application sources and the server binary.
FROM rust-dependencies AS quick-tools
RUN apt-get update \
    && apt-get install -y --no-install-recommends ffmpeg poppler-utils jq libxml2-utils postgresql-client \
    && rm -rf /var/lib/apt/lists/*
COPY --from=bpmn-schemas /opt/galaris-bpmn/ /opt/galaris-bpmn/

# Module tests mount the selected libtest executable and the schema CLI.
FROM quick-tools AS module-tests
COPY --from=dbadmin-reference /build-dbadmin/reference.json /opt/galaris-dbadmin.json
COPY --from=dbadmin-reference /build-dbadmin/reference.sha256 /opt/galaris-dbadmin.sha256
COPY --from=skills_source . /opt/galaris/skills
COPY --from=service_catalog_source . /opt/galaris/service-catalog
COPY tests/rust-suites.sh ./

FROM quick-tools AS quick-unit
ARG RUST_TEST_COVERAGE=0
RUN if [ "$RUST_TEST_COVERAGE" = 1 ]; then rustup component add llvm-tools-preview; fi
COPY --from=builder /build/ ./
COPY tests/build-rust-tests.sh ./
ARG SERVER_PROFILE=local
ARG CARGO_INCREMENTAL=1
ARG CARGO_BUILD_JOBS
ARG TARGETARCH
ENV CARGO_TARGET_DIR=/build/local-cache
ARG RUST_TEST_BUILD_JOBS
RUN --network=none --mount=type=cache,id=galaris-${SERVER_PROFILE}-${TARGETARCH},target=/build/local-cache,sharing=locked \
    test "$SERVER_PROFILE" = local && \
    CARGO_BUILD_JOBS=${RUST_TEST_BUILD_JOBS:-${CARGO_BUILD_JOBS:-}} bash ./build-rust-tests.sh local

# PostgreSQL tests also need the server CLI and its synchronized reference.
FROM quick-unit AS quick-tests
COPY --from=release /build/galaris-backend /build/galaris-backend
COPY --from=dbadmin-reference /build-dbadmin/reference.json /opt/galaris-dbadmin.json
COPY --from=dbadmin-reference /build-dbadmin/reference.sha256 /opt/galaris-dbadmin.sha256
COPY --from=skills_source . /opt/galaris/skills
COPY --from=service_catalog_source . /opt/galaris/service-catalog
COPY tests/rust-suites.sh tests/coverage.sh tests/coverage-lines.awk ./
COPY tests/check-rust-suites.sh ./
RUN --network=none bash ./check-rust-suites.sh
# Keep the selectors with the source snapshot even during a long local build.
COPY --from=bmad_docs regressions.json /regressions.json
# The terminal Goal scenario delegates Work to the actual CLI and a loopback model.
COPY --from=claude-package /package/claude /usr/local/bin/claude
ENV GALARIS_TEST_CLAUDE_CLI=/usr/local/bin/claude

FROM release AS tests
COPY --from=dbadmin-reference /build-dbadmin/reference.json /opt/galaris-dbadmin.json
COPY --from=dbadmin-reference /build-dbadmin/reference.sha256 /opt/galaris-dbadmin.sha256
RUN apt-get update \
    && apt-get install -y --no-install-recommends ffmpeg poppler-utils smbclient libxml2-utils jq postgresql-client \
        libreoffice-writer libreoffice-calc libreoffice-impress libreoffice-draw fonts-liberation fonts-dejavu-core \
    && rm -rf /var/lib/apt/lists/*
COPY --from=claude-package /package/claude /usr/local/bin/claude
ENV GALARIS_TEST_CLAUDE_CLI=/usr/local/bin/claude
COPY --from=skills_source . /opt/galaris/skills
COPY --from=service_catalog_source . /opt/galaris/service-catalog
COPY --from=bpmn-schemas /opt/galaris-bpmn/ /opt/galaris-bpmn/
# Share the incremental test harness with quick-tests. The server CLI keeps its own profile.
COPY --from=quick-unit /build/rust-tests /build/rust-tests
COPY tests/rust-suites.sh ./
CMD ["bash", "-eo", "pipefail", "-c", "source ./rust-suites.sh; check_ignored_inventory; test_batch; test_batch ::official_cli_ --ignored --test-threads=1"]

# Pin the remote packages for both supported architectures. No need to
# execute code-server or the remote helper inside its own runtime image.
FROM rust:1.100.1-slim-trixie@sha256:bdf548b9314415469f081d13981d641e7720fb716ca288af2006993cdf8fd819 AS console-bundle
RUN mkdir -p /work
WORKDIR /work
ENV TMPDIR=/work/scratch
RUN mkdir -p "$TMPDIR" && rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
COPY --from=galaris_exec_source Cargo.toml Cargo.lock build-linux.sh ./
COPY --from=galaris_exec_source src/ src/
COPY bridge/vscode/native/ /back/bridge/vscode/native/
RUN sh build-linux.sh /bundle

FROM tests AS console-tests
RUN apt-get update \
    && apt-get install -y --no-install-recommends git openssh-server \
    && rm -rf /var/lib/apt/lists/*
COPY --from=console-bundle /bundle/ /opt/galaris-exec/
COPY tests/console-sftp-fixture.sh /build/console-sftp-fixture.sh
RUN --network=none bash /build/console-sftp-fixture.sh --disposable-docker-build

FROM --platform=linux/amd64 ghcr.io/coder/code-server:4.151.0@sha256:b38b1610d4571f3d63ef45ee6382ec5737fc333224f3e2e5a10e53bcead028ea AS console-editor-amd64
FROM --platform=linux/arm64 ghcr.io/coder/code-server:4.151.0@sha256:b38b1610d4571f3d63ef45ee6382ec5737fc333224f3e2e5a10e53bcead028ea AS console-editor-arm64
FROM --platform=linux/amd64 node:24-bookworm-slim@sha256:57701ab7c5e907b8a28c043c4ae5dad66156fc2016bc05602f07d688cf2c0202 AS console-node-amd64
FROM --platform=linux/arm64 node:24-bookworm-slim@sha256:57701ab7c5e907b8a28c043c4ae5dad66156fc2016bc05602f07d688cf2c0202 AS console-node-arm64
FROM node:24-bookworm-slim@sha256:57701ab7c5e907b8a28c043c4ae5dad66156fc2016bc05602f07d688cf2c0202 AS console-editor-deps
WORKDIR /deps
COPY bridge/vscode/runtime/security-deps/package*.json ./
RUN npm ci --ignore-scripts --no-audit --no-fund

FROM ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd AS console-editor-pack
COPY --from=console-editor-amd64 /usr/lib/code-server/ /vscode/amd64/
COPY --from=console-editor-arm64 /usr/lib/code-server/ /vscode/arm64/
COPY --from=console-node-amd64 /usr/local/bin/node /vscode/amd64/lib/node
COPY --from=console-node-arm64 /usr/local/bin/node /vscode/arm64/lib/node
RUN rm -rf /vscode/*/lib/vscode/node_modules/tar
COPY --from=console-editor-deps /deps/node_modules/tar /vscode/amd64/lib/vscode/node_modules/tar
COPY --from=console-editor-deps /deps/node_modules/tar /vscode/arm64/lib/vscode/node_modules/tar
COPY --from=console-editor-deps /deps/node_modules/undici /vscode/amd64/lib/vscode/node_modules/undici
COPY --from=console-editor-deps /deps/node_modules/undici /vscode/arm64/lib/vscode/node_modules/undici
COPY bridge/vscode/runtime/extension/ /vscode/amd64/lib/vscode/extensions/galaris.galaris-repository/
COPY bridge/vscode/runtime/extension/ /vscode/arm64/lib/vscode/extensions/galaris.galaris-repository/
RUN mkdir /vscode-archives && for architecture in amd64 arm64; do \
      tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -czf "/vscode-archives/$architecture.tar.gz" -C "/vscode/$architecture" . || exit; \
    done

# Standalone cleanup utility for remote Console installations.
FROM ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd AS console-legacy-removal
RUN apt-get update \
    && apt-get install -y --no-install-recommends zip \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /legacy
COPY bridge/vscode/runtime/editor_native.py bridge/vscode/runtime/editor_support.py ./
COPY bridge/vscode/runtime/console-legacy-removal.py ./__main__.py
RUN zip -q -X /console-legacy-removal.pyz __main__.py editor_native.py editor_support.py

FROM pgvector/pgvector:pg19@sha256:982950097fbc56a7e66f3e2a064d767c7421bd58cf879d9ea1e4be403e2bb837 AS backup-clients
RUN mkdir /clients && cp /usr/lib/postgresql/19/bin/pg_dump /usr/lib/postgresql/19/bin/pg_restore /clients/ \
    && cp -L /usr/lib/*/libpq.so.5 /clients/

FROM ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd AS runtime
RUN export DEBIAN_FRONTEND=noninteractive \
    && apt-get update && apt-get upgrade -y \
    && apt-get install -y --no-install-recommends ca-certificates curl ffmpeg libgssapi-krb5-2 libssl3t64 poppler-utils smbclient libxml2-utils \
        libreoffice-writer libreoffice-calc libreoffice-impress libreoffice-draw fonts-liberation fonts-dejavu-core \
    && rm -f /usr/bin/pebble \
    && curl -fsSL https://www.postgresql.org/media/keys/ACCC4CF8.asc -o /usr/share/keyrings/pgdg.asc \
    && echo '0144068502a1eddd2a0280ede10ef607d1ec592ce819940991203941564e8e76  /usr/share/keyrings/pgdg.asc' | sha256sum -c - \
    && echo 'deb [signed-by=/usr/share/keyrings/pgdg.asc] https://apt.postgresql.org/pub/repos/apt resolute-pgdg main' > /etc/apt/sources.list.d/pgdg.list \
    && apt-get update && apt-get install -y --no-install-recommends postgresql-client-17 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=backup-clients /clients/ /opt/backup-clients/
RUN LD_LIBRARY_PATH=/opt/backup-clients /opt/backup-clients/pg_dump --version \
    && LD_LIBRARY_PATH=/opt/backup-clients /opt/backup-clients/pg_restore --version
COPY --from=release /build/galaris-backend /usr/local/bin/galaris-backend
COPY --from=instance-tools /instance/target/release/galaris-instance /usr/local/bin/galaris-instance
COPY --from=bpmn-schemas /opt/galaris-bpmn/ /opt/galaris-bpmn/
COPY --from=claude-package /package/claude /usr/local/bin/claude
COPY --from=skills_source . /opt/galaris/skills
COPY --from=service_catalog_source . /opt/galaris/service-catalog
COPY --from=product_docs . /opt/galaris-documentation/docs/
COPY --from=bmad_docs decisions/ /opt/galaris-documentation/_bmad-output/decisions/
# Keep private drafts and build plans out of every runtime image layer.
COPY --from=bmad_docs initiative-galaris/agent-execution-v1/schema.json initiative-galaris/agent-execution-v1/examples.json /opt/galaris-documentation/_bmad-output/initiative-galaris/agent-execution-v1/
RUN --network=none --mount=type=bind,from=bmad_docs,target=/bmad \
    set -eu; cd /bmad; \
    for file in initiative-galaris/initiative-galaris.md \
        initiative-galaris/tickets/epic-*/epic-*.md backlog/story-*.md backlog/spike-*.md; do \
        [ -f "$file" ] && [ ! -L "$file" ] || continue; \
        name=${file##*/}; \
        case "$file" in \
            initiative-galaris/tickets/*) [ "$file" = "initiative-galaris/tickets/${name%.md}/$name" ] || continue ;; \
        esac; \
        printf "%s\n" "$name" | LC_ALL=C grep -Eq "^(initiative-galaris|(epic|story|spike)-[a-z0-9-]+)\.md$" || continue; \
        published=$(awk '{sub(/\r$/, "")} NR==1 {if ($0!="---") exit; next} \
            $0=="---" {if (publish && valid) print "yes"; exit} \
            /^status: / && !seen {seen=1; valid=($0 ~ /^status: (draft|ready-for-dev|in-progress|in-review|built|done|blocked|dropped)$/)} \
            $0=="documentation: true" {publish=1}' "$file"); \
        if [ "$published" = yes ]; then cp --parents "$file" /opt/galaris-documentation/_bmad-output/; fi; \
    done
# A private source checkout can have root-only directories in the image.
# These distributed resources must be readable by the installed data owner.
RUN --network=none chmod -R go=rX /opt/galaris-documentation /opt/galaris/skills \
    /opt/galaris/service-catalog /opt/galaris-bpmn
COPY --from=console-bundle /bundle/ /opt/galaris-exec/
COPY --from=console-editor-pack /vscode-archives/ /opt/galaris-editor-runtime/
COPY --from=console-legacy-removal /console-legacy-removal.pyz /opt/galaris-exec/legacy-removal.pyz
COPY --from=dbadmin-reference /build-dbadmin/reference.json /opt/galaris-dbadmin.json
COPY --from=dbadmin-reference /build-dbadmin/reference.sha256 /opt/galaris-dbadmin.sha256
# A new revision alone should only invalidate the image metadata.
ARG GALARIS_BUILD_VERSION=unknown
ARG GALARIS_BUILD_REVISION=unknown
LABEL org.opencontainers.image.revision=$GALARIS_BUILD_REVISION
RUN --network=none printf '%s\n' "$GALARIS_BUILD_VERSION" > /opt/galaris-version \
    && printf '%s\n' "$GALARIS_BUILD_REVISION" > /opt/galaris-revision
USER 65534:65534
EXPOSE 8000
ENTRYPOINT ["/usr/local/bin/galaris-backend"]
