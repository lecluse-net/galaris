#!/usr/bin/env bash
# Deterministic capture for targeted backend qualification, independent of validation.

backend_qualification_paths() (
  cd -- "$1"
  git ls-files --cached --others --exclude-standard -z |
    LC_ALL=C sort -zu |
    while IFS= read -r -d '' path; do
      case "$path" in
        .env.example|*/.env.example) ;;
        .env|.env.*|*/.env|*/.env.*|.git/*|artifacts/*|data/*|.codex/*|.aws/*|refs/*|\
          compose.override.yaml|compose.override.yml|docker-compose.override.yaml|docker-compose.override.yml) continue ;;
      esac
      [[ -e "$path" || -L "$path" ]] || continue  # Preserve deletions.
      parent=$path
      while :; do
        if [[ -L "$parent" ]]; then
          printf 'Cannot freeze a symbolic link: %s\n' "$parent" >&2
          exit 1
        fi
        [[ "$parent" == */* ]] || break
        parent=${parent%/*}
      done
      # For example, Git can list a submodule as one directory entry.
      if [[ ! -f "$path" ]]; then
        printf 'Cannot freeze a non-regular source: %s\n' "$path" >&2
        exit 1
      fi
      printf '%s\0' "$path"
    done
)

backend_qualification_archive() {
  backend_qualification_paths "$1" |
    tar -C "$1" --null --verbatim-files-from --no-recursion --hard-dereference \
      --format=gnu --mtime='@0' --owner=0 --group=0 --numeric-owner --mode='a=rX,u+w' \
      --files-from=- -cf "$2"
}

backend_qualification_digest() {
  sha256sum -- "$@" | cut -d ' ' -f1
}
