#!/usr/bin/env bash
# Filesystem contracts with Docker replaced at its process boundary (no daemon required).
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/source/bin" "$work/tools"
cp "$repo/bin/"{documentation,refresh-documentation}.sh "$work/source/bin/"
mkdir -p "$work/source/tooling/documentation"
cp -R "$repo/tooling/documentation/"{python,node} "$work/source/tooling/documentation/"
export DOC_TEST_ROOT="$work/source"
cat > "$work/tools/docker" <<'MOCK'
#!/usr/bin/env bash
set -euo pipefail
if [[ "$1" == compose ]]; then
  [[ "$2" == -f && "$3" == compose.yaml && "$4" == -f && "$5" == 'dev overlay.yaml' ]] || exit 92
  shift 5
  case "$*" in
    'config --services')
      printf '%s\n' backend frontend
      if [[ "$DOC_TEST_STACK" != legacy ]]; then echo back; fi ;;
    'ps -q back')
      case "$DOC_TEST_STACK" in
        missing) ;;
        duplicate) printf 'rust-1\nrust-2\n' ;;
        *) echo rust-1 ;;
      esac ;;
    'ps --all --quiet backend')
      case "$DOC_TEST_STACK" in mixed|obsolete-layout) echo unexpected-api ;; esac ;;
    'ps -q backend') echo unexpected-api ;;
    'exec -T '*)
      printf '%s\n' "$*" >> "$DOC_TEST_CALLS"
      exit "${DOC_TEST_REFRESH_STATUS:-0}" ;;
    *) echo "Unexpected live action: $*" >&2; exit 93 ;;
  esac
  exit 0
fi
if [[ "$1" == inspect ]]; then
  [[ "$2" == --format && "$3" == *io.galaris.deployment* ]] || exit 94
  case "$DOC_TEST_STACK" in
    mixed) echo rust-only-v1 ;;
    inconsistent)
      if [[ "$4" == rust-1 ]]; then echo obsolete-layout; else echo unknown; fi ;;
    inaccessible) exit 24 ;;
    *) echo "$DOC_TEST_STACK" ;;
  esac
  exit 0
fi
if [[ "$1" == build ]]; then
  [[ -z "${DOC_TEST_BUILDS:-}" ]] || printf '%s\n' "$1" >> "$DOC_TEST_BUILDS"
  context=${@: -1}
  [[ ! -e "$context/back" && ! -e "$context/docs" ]]
  exit 0
fi
[[ " $* " == *' --network none '* && " $* " == *' --read-only '* && " $* " == *' --cap-drop=ALL '* ]]
snapshot= output=
for arg in "$@"; do
  case "$arg" in
    type=bind,src=*,dst=/repo,readonly) snapshot=${arg#type=bind,src=}; snapshot=${snapshot%,dst=/repo,readonly} ;;
    type=bind,src=*,dst=/output) output=${arg#type=bind,src=}; output=${output%,dst=/output} ;;
  esac
done
[[ -f "$snapshot/back/core/example.rs" ]]
[[ ! -e "$snapshot/.env" && ! -e "$snapshot/.git/config" && ! -e "$snapshot/docs/private.pem" && ! -e "$snapshot/front/app/private.env" ]]
for source in docs/fr/asset.txt docs/en/asset.txt _bmad-output/initiative-galaris/agent-execution-v1/examples.json _bmad-output/decisions/example.HTML _bmad-output/backlog/story-example.md _bmad-output/initiative-galaris/tickets/tickets.toml; do
  [[ -f "$snapshot/$source" ]] || { echo "Missing documentation input: $source" >&2; exit 1; }
done
if [[ " $* " == *' corpus revision '* ]]; then
  printf '%s\n' "$DOC_TEST_REVISION"
  exit 0
fi
if [[ " $* " != *' --output /output '* ]]; then [[ -z "$output" ]]; exit 0; fi
[[ -n "$output" ]]
[[ "${DOC_TEST_MODE:-}" != failure ]] || exit 1
if [[ "$*" == *project_context.py* ]]; then name=project-map; else name=navigation; fi
for locale in fr en; do
  mkdir -p "$output/docs/$locale/architecture/generated"
  for extension in json md; do printf 'generated\n' > "$output/docs/$locale/architecture/generated/$name.$extension"; done
done
case "${DOC_TEST_MODE:-}" in
  extra) printf 'unexpected\n' > "$output/extra" ;;
  output-link) rm "$output/docs/fr/architecture/generated/$name.md"; ln -s /etc/passwd "$output/docs/fr/architecture/generated/$name.md" ;;
  concurrent) printf 'changed\n' > "$DOC_TEST_ROOT/back/core/example.rs" ;;
esac
MOCK
chmod +x "$work/tools/docker"
export PATH="$work/tools:$PATH"
mkdir -p "$work/source/back/core" "$work/source/front/app" "$work/source/docs" "$work/source/.git"
printf 'synthetic source\n' > "$work/source/back/core/example.rs"
for file in .env .git/config docs/private.pem front/app/private.env; do printf 'synthetic sentinel\n' > "$work/source/$file"; done
export DOC_TEST_BUILDS="$work/builds"
run() { bash "$work/source/bin/documentation.sh" "$@"; }
# Inventory reports the selected sources only: no image build, no execution.
[[ $(run inventory) == 'back/core/example.rs' ]]
[[ ! -e "$DOC_TEST_BUILDS" ]]
# The offline snapshot must preserve corpus formats and assets checked for locale parity.
for source in docs/fr/asset.txt docs/en/asset.txt _bmad-output/initiative-galaris/agent-execution-v1/examples.json _bmad-output/decisions/example.HTML _bmad-output/backlog/story-example.md _bmad-output/initiative-galaris/tickets/tickets.toml; do
  mkdir -p "$work/source/$(dirname "$source")"
  printf 'synthetic documentation\n' > "$work/source/$source"
done
run generate
[[ $(stat -c %u "$work/source/docs/fr/architecture/generated/project-map.md") == "$(id -u)" ]]
run check
export DOC_TEST_CALLS="$work/calls" DOC_TEST_REVISION
DOC_TEST_REVISION=$(printf '%064d' 42)
refresh() { bash "$work/source/bin/refresh-documentation.sh" -f compose.yaml -f 'dev overlay.yaml'; }
DOC_TEST_STACK=rust-only-v1 refresh
[[ $(< "$DOC_TEST_CALLS") == "exec -T back galaris-backend documentation refresh --expected-revision $DOC_TEST_REVISION" ]]
: > "$DOC_TEST_CALLS"
for stack in obsolete-layout legacy missing duplicate mixed inconsistent unknown inaccessible; do
  if DOC_TEST_STACK=$stack refresh > "$work/error" 2>&1; then echo "Unexpected refresh: $stack" >&2; exit 1; fi
done
if DOC_TEST_STACK=rust-only-v1 DOC_TEST_REVISION=invalid refresh > "$work/error" 2>&1; then exit 1; fi
[[ ! -s "$DOC_TEST_CALLS" ]]
status=0
DOC_TEST_STACK=rust-only-v1 DOC_TEST_REFRESH_STATUS=27 refresh || status=$?
[[ "$status" == 27 && $(< "$DOC_TEST_CALLS") == "exec -T back galaris-backend documentation refresh --expected-revision $DOC_TEST_REVISION" ]]
echo 'PASS: only standalone Rust may update the live index and preserve revision failures'
for mode in failure extra output-link concurrent; do
  if DOC_TEST_MODE=$mode run generate > "$work/error" 2>&1; then printf 'Unexpected success: %s\n' "$mode" >&2; exit 1; fi
  [[ $(< "$work/source/docs/fr/architecture/generated/project-map.md") == generated ]]
done
ln -s /etc/passwd "$work/source/back/core/linked.rs"
if run generate > "$work/error" 2>&1; then exit 1; fi
rm "$work/source/back/core/linked.rs"
mv "$work/source/docs/fr/architecture/generated" "$work/destination"
ln -s "$work/destination" "$work/source/docs/fr/architecture/generated"
if run generate > "$work/error" 2>&1; then exit 1; fi
printf 'PASS: filtered snapshots, read-only checks, ownership, failure preservation, concurrency and symlinks\n'
