"""Container CLI used by documentation preparation and deployment gates."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from .corpus import load_corpus
from .readiness import check_corpus


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("check", "revision"))
    parser.add_argument("--root", type=Path, help="Source tree for offline checks only")
    parser.add_argument("--expected-revision", help="Expected documentation content fingerprint")
    args = parser.parse_args()
    try:
        corpus = load_corpus(root=args.root)
        revision = check_corpus(corpus, expected_revision=args.expected_revision)
        if args.command == "revision":
            sys.stdout.write(revision + "\n")
            return 0
        report = {"content_revision": revision, "pages": len(corpus.pages), "passages": len(corpus.passages)}
        sys.stdout.write(json.dumps(report, ensure_ascii=False) + "\n")
        return 0
    except (FileNotFoundError, ValueError) as exc:
        sys.stderr.write(f"Documentation check failed: {exc}\n")
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
