FROM rust:1.97.1-slim-trixie@sha256:8e8cf8f7fd54a2d23d5a743b3a03f56e26b6c774276c33fa0595111704ebb15c AS builder
WORKDIR /build
ENV TMPDIR=/build/scratch
RUN mkdir -p "$TMPDIR"
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src && touch src/main.rs && cargo fetch --locked
COPY src ./src

FROM builder AS release
RUN cargo build --release --locked --offline

FROM debian:trixie-slim AS claude-package
ARG TARGETARCH
WORKDIR /package
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl unzip \
    && rm -rf /var/lib/apt/lists/*
# The hashes and wheel version match the Python backend's lock. Only the native
# executable is copied to runtime.
RUN set -eu; \
    case "$TARGETARCH" in \
        amd64) wheel=https://files.pythonhosted.org/packages/a9/f5/5834c58cce005b75adf66a7fe655284b52969bf6da2fac3912b327d3c9a5/claude_agent_sdk-0.2.185-py3-none-manylinux_2_17_x86_64.whl; \
            digest=6ec5b15eecb55d8756b1adb49e6aa9f056bbfb2df0c65ba65bab8e00144cdd52 ;; \
        arm64) wheel=https://files.pythonhosted.org/packages/83/ec/f80ae8b206df46c6e5c9647b0122d4efb76d93ab95c0f875d20b9f359ce0/claude_agent_sdk-0.2.185-py3-none-manylinux_2_17_aarch64.whl; \
            digest=282b115abed65be9e8b73d775308e554acf7c4278fa811eacbec08edca3b8c8d ;; \
        *) echo "Unsupported Claude Agent architecture: $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    curl --fail --silent --show-error --location "$wheel" -o claude.whl; \
    printf '%s  claude.whl\n' "$digest" | sha256sum --check -; \
    unzip -p claude.whl claude_agent_sdk/_bundled/claude > claude; \
    chmod 0755 claude; \
    rm claude.whl

FROM release AS tests
COPY --from=claude-package /package/claude /usr/local/bin/claude
ENV GALARIS_TEST_CLAUDE_CLI=/usr/local/bin/claude
CMD ["sh", "-ec", "cargo test --release --locked --offline && cargo test --release --locked --offline official_cli_ -- --ignored --test-threads=1"]

FROM debian:trixie-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
COPY --from=release /build/target/release/galaris-backend /usr/local/bin/galaris-backend
COPY --from=claude-package /package/claude /usr/local/bin/claude
USER 65534:65534
EXPOSE 8000
ENTRYPOINT ["/usr/local/bin/galaris-backend"]
