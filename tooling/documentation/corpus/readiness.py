"""Deployment checks for the shared corpus, independent of agent grants and providers."""

from __future__ import annotations

import hashlib

from .contracts import Corpus
from .corpus import page_at


REQUIRED_SOURCES = (
    "README.md", "features.md", "user/navigation.md",
    "architecture/generated/navigation.md", "architecture/generated/navigation.json",
)


def content_revision(corpus: Corpus) -> str:
    """Compare sources across build labels, including renames and plan status changes."""
    digest = hashlib.sha256(b"galaris-documentation-content-v1")
    for page in sorted(corpus.pages, key=lambda page: page.path):
        digest.update(f"\0{page.path}\0{page.status}\0{page.checksum}".encode())
    return digest.hexdigest()


def check_corpus(corpus: Corpus, *, expected_revision: str | None = None) -> str:
    revision = content_revision(corpus)
    if expected_revision is not None and revision != expected_revision:
        raise ValueError("The running documentation differs from the prepared sources. Run make update to refresh images/mounts.")
    paths = {page.path for page in corpus.pages}
    for language in ("fr", "en"):
        for relative in REQUIRED_SOURCES:
            page = page_at(corpus, f"docs/{language}/{relative}")
            if not page.content.strip():
                raise ValueError(f"Empty documentation entrypoint: {page.path}")
    localized = {language: {path.removeprefix(f"docs/{language}/") for path in paths
                            if path.startswith(f"docs/{language}/")} for language in ("fr", "en")}
    if localized["fr"] != localized["en"]:
        missing = sorted(localized["fr"] ^ localized["en"])
        raise ValueError(f"Missing French/English documentation counterparts: {', '.join(missing[:20])}")
    return revision
