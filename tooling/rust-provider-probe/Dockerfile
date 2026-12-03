FROM rust:1.97.1-slim-trixie@sha256:8e8cf8f7fd54a2d23d5a743b3a03f56e26b6c774276c33fa0595111704ebb15c
WORKDIR /repo/tooling/rust-provider-probe
COPY Cargo.toml Cargo.lock ./
COPY src/ ./src/
RUN cargo fetch --locked
RUN --network=none cargo build --locked --offline
ENV PATH="/repo/tooling/rust-provider-probe/target/debug:${PATH}"
