# Keep the upstream MIT notices in the image. Upgrade tag and digest together.
FROM node:24-bookworm-slim@sha256:57701ab7c5e907b8a28c043c4ae5dad66156fc2016bc05602f07d688cf2c0202 AS node-runtime
WORKDIR /security-deps
COPY security-deps/package*.json ./
RUN npm ci --ignore-scripts --no-audit --no-fund

# Install wheels for Ubuntu's Python without shipping a package installer.
FROM python:3.15-slim-trixie@sha256:614f36057c9e5cc2d5e0f537d9e6986170e27bc010d05aefe969ab3e11da9f5f AS supervisor-deps
COPY requirements.txt /requirements.txt
RUN mkdir -p /root/.codex/tmp/assistant && TMPDIR=/root/.codex/tmp/assistant \
    pip install --no-cache-dir --disable-pip-version-check --require-hashes --only-binary=:all: \
        --python-version 3.14 --no-compile --target /packages -r /requirements.txt

FROM ghcr.io/coder/code-server:4.151.0@sha256:b38b1610d4571f3d63ef45ee6382ec5737fc333224f3e2e5a10e53bcead028ea AS editor
FROM ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd AS runtime

USER root
ENV DEBIAN_FRONTEND=noninteractive PYTHONDONTWRITEBYTECODE=1 PYTHONUNBUFFERED=1
RUN apt-get update \
    && apt-get upgrade -y \
    && apt-get install -y --no-install-recommends bubblewrap python3 git git-lfs openssh-client tini curl ca-certificates bash procps libstdc++6 \
    && rm -rf /var/lib/apt/lists/* && rm -f /usr/bin/pebble
COPY --from=supervisor-deps /packages/ /usr/local/lib/python3.14/dist-packages/
RUN --network=none python3 -c "from aiohttp import ClientSession, UnixConnector, web"

# Copy the editor with its notices. The supervisor owns identities and startup.
COPY --from=editor /usr/bin/code-server /usr/bin/code-server
COPY --from=editor /usr/lib/code-server/ /usr/lib/code-server/
COPY --from=node-runtime /usr/local/bin/node /usr/lib/code-server/lib/node
RUN rm -rf /usr/lib/code-server/lib/vscode/node_modules/tar
COPY --from=node-runtime /security-deps/node_modules/tar /usr/lib/code-server/lib/vscode/node_modules/tar
COPY --from=node-runtime /security-deps/node_modules/undici /usr/lib/code-server/lib/vscode/node_modules/undici
RUN --network=none --mount=type=tmpfs,target=/root /usr/bin/code-server --version

COPY runtime.py /opt/galaris-code/runtime.py
COPY profiles.py /opt/galaris-code/profiles.py
COPY provision-credential.py /opt/galaris-code/provision-credential.py
COPY extension /usr/lib/code-server/lib/vscode/extensions/galaris.galaris-repository
# Console uploads are private (0600/0700). Editor accounts must be able to load
# the immutable built-in extension after Docker copies that deployment bundle.
RUN chmod 755 /usr/lib/code-server/lib/vscode/extensions/galaris.galaris-repository \
    && chmod 644 /usr/lib/code-server/lib/vscode/extensions/galaris.galaris-repository/*
ENTRYPOINT ["/usr/bin/tini", "-g", "--"]
CMD ["python3", "/opt/galaris-code/runtime.py"]

# Test-only SSH forge. Production Compose explicitly selects the runtime target.
FROM runtime AS qualification
RUN apt-get update && apt-get install -y --no-install-recommends openssh-server \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -u 20000 -m -s /bin/bash developer \
    && echo 'developer:synthetic-unused-password' | chpasswd
