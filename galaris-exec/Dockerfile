FROM rust:1.97.1-slim-trixie@sha256:8e8cf8f7fd54a2d23d5a743b3a03f56e26b6c774276c33fa0595111704ebb15c AS build
WORKDIR /work
RUN rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
COPY Cargo.toml Cargo.lock ./
COPY build-linux.sh ./
COPY src/ src/
COPY tests/ tests/
RUN --mount=type=tmpfs,target=/run/galaris-check TMPDIR=/run/galaris-check cargo test --locked
RUN sh build-linux.sh /bundle

FROM build AS qualification
RUN set -eu; \
    linker="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/rust-lld"; \
    RUSTFLAGS="-Clink-self-contained=yes -Clinker-flavor=ld.lld -Clinker=$linker" \
      cargo test --locked --target x86_64-unknown-linux-musl --test authorization --no-run; \
    find target/x86_64-unknown-linux-musl/debug/deps -type f -executable -name 'authorization-*' \
      -exec cp '{}' /bundle/authorization-tests \;

FROM scratch AS bundle
COPY --from=build /bundle/ /
