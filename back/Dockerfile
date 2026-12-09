FROM rust:1.100.1-slim-trixie@sha256:391b75c3f92c9be38199a8c5b93a4e05394f1b33e288aac99f327706f918a578 AS console-helper
WORKDIR /work
RUN rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
COPY --from=galaris_exec_source Cargo.toml Cargo.lock build-linux.sh ./
COPY --from=galaris_exec_source src/ src/
RUN sh build-linux.sh /bundle

FROM --platform=linux/amd64 ghcr.io/coder/code-server:4.144.0@sha256:b9e8056bb74bd0c4f90284c7559eddeccd38400cfedc28e64c9d3ca50fef1f83 AS vscode-amd64
FROM --platform=linux/arm64 ghcr.io/coder/code-server:4.144.0@sha256:b9e8056bb74bd0c4f90284c7559eddeccd38400cfedc28e64c9d3ca50fef1f83 AS vscode-arm64
FROM --platform=linux/amd64 node:24-bookworm-slim@sha256:c86ecead9e55a5210ac1727de38a4ca840bf03dcaf34dc9749addbf383b1920c AS vscode-node-amd64
FROM --platform=linux/arm64 node:24-bookworm-slim@sha256:c86ecead9e55a5210ac1727de38a4ca840bf03dcaf34dc9749addbf383b1920c AS vscode-node-arm64
FROM node:24-bookworm-slim@sha256:c86ecead9e55a5210ac1727de38a4ca840bf03dcaf34dc9749addbf383b1920c AS vscode-deps
WORKDIR /deps
COPY --from=code_executor security-deps/package*.json ./
RUN npm ci --ignore-scripts --no-audit --no-fund

FROM ubuntu:26.04@sha256:6a06111c3b0a8600feadb270aec771dc239bf407b25625f93f44ab00e11f4d3c AS vscode-pack
COPY --from=vscode-amd64 /usr/lib/code-server/ /vscode/amd64/
COPY --from=vscode-arm64 /usr/lib/code-server/ /vscode/arm64/
COPY --from=vscode-node-amd64 /usr/local/bin/node /vscode/amd64/lib/node
COPY --from=vscode-node-arm64 /usr/local/bin/node /vscode/arm64/lib/node
COPY --from=vscode-deps /deps/node_modules/undici /vscode/amd64/lib/vscode/node_modules/undici
COPY --from=vscode-deps /deps/node_modules/undici /vscode/arm64/lib/vscode/node_modules/undici
COPY --from=code_executor extension/ /vscode/amd64/lib/vscode/extensions/galaris.galaris-repository/
COPY --from=code_executor extension/ /vscode/arm64/lib/vscode/extensions/galaris.galaris-repository/
RUN mkdir /vscode-archives && for architecture in amd64 arm64; do \
      tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -czf "/vscode-archives/$architecture.tar.gz" -C "/vscode/$architecture" . || exit; \
    done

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
RUN install -d /usr/share/keyrings \
    && curl --fail --silent --show-error https://www.postgresql.org/media/keys/ACCC4CF8.asc -o /usr/share/keyrings/pgdg.asc \
    && echo '0144068502a1eddd2a0280ede10ef607d1ec592ce819940991203941564e8e76  /usr/share/keyrings/pgdg.asc' | sha256sum -c - \
    && printf '%s\n' 'deb [signed-by=/usr/share/keyrings/pgdg.asc] https://apt.postgresql.org/pub/repos/apt resolute-pgdg main' > /etc/apt/sources.list.d/pgdg.list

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

FROM base AS editor-python
COPY uv.lock /lock/uv.lock
COPY scripts/package_editor_python.py /lock/package_editor_python.py
RUN python /lock/package_editor_python.py /lock/uv.lock /editor-python.zip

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

# Copy source and install project
COPY . .
RUN uv sync --frozen --no-cache

# Keep manager-only changes outside the dependency installation layers.
COPY --from=harness_manager main.py update.py Makefile pyproject.toml uv.lock README.md .env.example /opt/galaris-harness-manager/
COPY --from=code_executor runtime.py profiles.py editor_native.py editor_support.py /opt/galaris-code-deployment/
COPY --from=vscode-pack /vscode-archives/ /opt/galaris-editor-runtime/
COPY --from=console-helper /bundle/ /opt/galaris-exec/
COPY --from=editor-python /editor-python.zip /opt/galaris-editor-runtime/python.zip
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
COPY --chown=app:app . /app/
# Only distributable files, never host .env, instances or local environments.
COPY --from=harness_manager main.py update.py Makefile pyproject.toml uv.lock README.md .env.example /opt/galaris-harness-manager/
COPY --from=code_executor runtime.py profiles.py editor_native.py editor_support.py /opt/galaris-code-deployment/
COPY --from=vscode-pack /vscode-archives/ /opt/galaris-editor-runtime/
COPY --from=console-helper /bundle/ /opt/galaris-exec/
COPY --from=editor-python /editor-python.zip /opt/galaris-editor-runtime/python.zip
COPY --from=product_docs . /opt/galaris-documentation/docs/
COPY --from=project_docs decisions/ /opt/galaris-documentation/project/decisions/
COPY --from=project_docs plans/ /opt/galaris-documentation/project/plans/

# The distribution interpreter has no global pip; uv owns the application venv.
ARG GALARIS_BUILD_REVISION=unknown
RUN chmod +x /app/entrypoint.sh && printf '%s\n' "$GALARIS_BUILD_REVISION" > /opt/galaris-revision

USER app

ENTRYPOINT ["/app/entrypoint.sh"]
CMD ["uvicorn", "main:app", "--host", "0.0.0.0", "--port", "8000", "--proxy-headers", "--forwarded-allow-ips", "*"]
