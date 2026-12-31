#!/usr/bin/env bash
# Desktop tooling is isolated from the running Galaris installation.
set -euo pipefail
cd "$(dirname "$0")/.."
operation=${1:-test}
case "$operation" in
  run)
    client="$PWD/artifacts/desktop/local/linux-unpacked/galaris-desktop"
    if [[ ! -x "$client" ]]; then
      echo "Local Desktop executable missing or not executable: $client. Run make build-desktop first." >&2
      exit 1
    fi
    exec "$client"
    ;;
  prepare-release)
    case "${2:-}" in
      patch|minor|major) ;;
      *) echo 'Usage: desktop.sh prepare-release patch|minor|major' >&2; exit 2 ;;
    esac
    # Bump once per release, before qualification and the per-platform builds.
    exec docker run --rm --user "$(id -u):$(id -g)" -e HOME=/home/node \
      -e TMPDIR=/home/node/.codex/tmp/assistant -v "$PWD/desktop:/workspace" -w /workspace \
      node:26-bookworm-slim@sha256:91800df00693b328158b9ed5ed77eb28d63afdba500fed37789eed57dc17e214 \
      sh -ec 'mkdir -p "$TMPDIR"; npm --offline --no-git-tag-version --ignore-scripts version "$1"' sh "$2"
    ;;
  install|test|build|build-local|package|package-deb|package-windows) ;;
  *) echo 'Usage: desktop.sh install|test|build|build-local|run|prepare-release|package|package-deb|package-windows' >&2; exit 2 ;;
esac
mkdir -p artifacts/desktop
image=galaris-desktop-tooling:local
if [[ "$operation" == install ]]; then
  # Bootstrap/update the lock without requiring an existing lock to build the image.
  docker run --rm --user "$(id -u):$(id -g)" -e HOME=/tmp -e ELECTRON_SKIP_BINARY_DOWNLOAD=1 \
    -v "$PWD/desktop:/workspace" -w /workspace node:26-bookworm-slim@sha256:91800df00693b328158b9ed5ed77eb28d63afdba500fed37789eed57dc17e214 npm install --package-lock-only --ignore-scripts
  exit
fi
docker build -t "$image" desktop
dependencies="galaris-desktop-deps-$(sha256sum desktop/package-lock.json | cut -c 1-16)"
run=(docker run --rm --init --shm-size=1g --cap-drop ALL --security-opt no-new-privileges \
  --user "$(id -u):$(id -g)" -e HOME=/tmp \
  -v "$PWD/desktop:/workspace/desktop" -v "$PWD/front:/workspace/front:ro" \
  -v "$PWD/LICENSE.md:/workspace/LICENSE.md:ro" \
  -v "$PWD/artifacts/desktop:/workspace/artifacts/desktop" \
  -v "$dependencies:/workspace/desktop/node_modules" -w /workspace/desktop)
# Refresh the dependency volume from the image, without installing on the host.
docker run --rm --user root -v "$dependencies:/dependencies" "$image" \
  sh -c 'if [ ! -f /dependencies/.galaris-ready ]; then cp -a /workspace/desktop/node_modules/. /dependencies/ && chown -R "$1:$2" /dependencies && touch /dependencies/.galaris-ready; fi' sh "$(id -u)" "$(id -g)"
case "$operation" in
  test) "${run[@]}" "$image" sh -c 'npm run build && npm test && xvfb-run -a npm run test:desktop' ;;
  build) "${run[@]}" "$image" npm run build ;;
  build-local)
    "${run[@]}" -e HOME=/home/node -e TMPDIR=/home/node/.codex/tmp/assistant "$image" sh -ec '
      mkdir -p "$TMPDIR"
      node node_modules/electron/install.js
      npm run pack -- --linux --config.directories.output=/workspace/artifacts/desktop/local \
        --config.electronDist=/workspace/desktop/node_modules/electron/dist
    '
    ;;
  package)
    "${run[@]}" "$image" npm run package -- --linux --x64
    "${run[@]}" "$image" xvfb-run -a node tests/package-smoke.mjs
    ;;
  package-deb)
    # Keep local Ubuntu builds separate from the release installers.
    "${run[@]}" -e HOME=/home/node -e TMPDIR=/home/node/.codex/tmp/assistant \
      -e ELECTRON_BUILDER_CACHE=/home/node/.cache/electron-builder "$image" sh -ec '
        mkdir -p "$TMPDIR"
        out=/workspace/artifacts/desktop/deb
        node node_modules/electron/install.js
        npm run package -- --linux deb --x64 --config.directories.output="$out" \
          --config.electronDist=/workspace/desktop/node_modules/electron/dist
        xvfb-run -a node tests/package-smoke.mjs "$out/linux-unpacked/galaris-desktop"
      '
    ;;
  package-windows)
    "${run[@]}" "$image" npm run build
    "${run[@]}" -e HOME=/tmp/galaris-desktop-home -e WINEPREFIX=/tmp/galaris-desktop-home/.wine \
      electronuserland/builder:wine@sha256:f3a8d451994c881d0972e7b1846ee4d4fdc15eb41fc6b1f350b38cbf99ca90fe \
      sh -c 'mkdir -p "$HOME" && exec node_modules/.bin/electron-builder --config electron-builder.cjs --win --x64 --publish never'
    ;;
esac
