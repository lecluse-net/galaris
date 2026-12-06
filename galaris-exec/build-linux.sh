#!/bin/sh
set -eu

output="$1"
mkdir -p "$output"
linker="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/rust-lld"
for pair in amd64:x86_64 arm64:aarch64; do
    name=${pair%:*}
    target=${pair#*:}-unknown-linux-musl
    RUSTFLAGS="-Clink-self-contained=yes -Clinker-flavor=ld.lld -Clinker=$linker" \
        cargo build --locked --release --target "$target"
    cp "target/$target/release/galaris-exec" "$output/$name"
done
