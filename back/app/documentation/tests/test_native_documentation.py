"""The native release gate publishes the one index already read by Services."""

import asyncio
import json
import os
from pathlib import Path
from dataclasses import asdict
from unittest.mock import AsyncMock

import pytest
from sqlalchemy import select, text

from app.documentation import facade
from app.documentation.models import DocumentationPassage
from app.documentation.readiness import check_corpus
from app.documentation.tests.test_documentation import release_sources as release_sources
from core.database import get_db_session, run_postgres_command
from core.database.native import NativePostgresError


_BIN = "/usr/local/bin/galaris-runtime"


async def _native(root, kind, **operation):
    output = await run_postgres_command(
        _BIN, "documentation-index", {"root": str(root), "operation": {"kind": kind, **operation}}, timeout=40,
    )
    return json.loads(output)


async def _rows():
    async with get_db_session() as db:
        rows = (await db.execute(select(
            DocumentationPassage.fingerprint, DocumentationPassage.id, DocumentationPassage.title,
            DocumentationPassage.content, DocumentationPassage.model_key, DocumentationPassage.dimensions,
        ))).all()
        return {key: (identity, title, source, model, dimensions)
                for key, identity, title, source, model, dimensions in rows}


def _bilingual(root, relative, fr, en):
    for language, body in (("fr", fr), ("en", en)):
        file = root / "docs" / language / relative
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(body, encoding="utf-8")


@pytest.mark.asyncio
async def test_native_publication_reuses_existing_fingerprints_and_read_offsets(committed_database, release_sources):
    _bilingual(release_sources, "user/été et stations.md",
        "# Éphémérides\n\n## **Stations** avec `code`\n\nÉté à la Straße.\n\n"
        "```markdown\n# Ceci n'est pas un titre\n```\n\n"
        "> Mesures du matin\n> ----------------\n> Synthèse expérimentale.\n\n" + "mesure synthétique " * 480,
        "# Ephemerides\n\n## **Stations** with `code`\n\nSummer at the observatory.\n\n"
        "Signals\n=======\nNew synthetic results.\n",
    )
    (release_sources / "project/plans").mkdir(parents=True)
    (release_sources / "project/plans/README.md").write_text(
        "# Synthetic plans\n\n| [Work](experiment.md) | `approved` |\n", encoding="utf-8",
    )
    (release_sources / "project/plans/experiment.md").write_text(
        "# Stations in ten years\n\nExperimental outlook.\n", encoding="utf-8",
    )
    outside = release_sources / "unshipped.md"
    outside.write_text("A synthetic file not admitted to the corpus.", encoding="utf-8")
    (release_sources / "docs/fr/unauthorized.md").symlink_to(outside)

    original = facade.load_corpus(root=release_sources)
    expected = check_corpus(original)
    probe = await _native(release_sources, "check", expected_revision=expected)
    assert probe == {"content_revision": expected, "pages": len(original.pages), "passages": len(original.passages)}
    preexisting = await _rows()
    with pytest.raises(NativePostgresError, match="differs from the prepared"):
        await _native(release_sources, "refresh", expected_revision="0" * 64)
    assert await _rows() == preexisting

    first = await _native(release_sources, "refresh", expected_revision=expected)
    assert first["content_revision"] == expected and first["corpus_revision"] == original.revision
    assert first["checked_languages"] == ["fr", "en"] and first["indexed_passages"] == len(original.passages)
    before = await _rows()
    assert before.keys() == {passage.fingerprint for passage in original.passages}
    for passage in original.passages:
        assert before[passage.fingerprint][1:3] == (
            f"{passage.page.title}\n{passage.heading}\n{passage.page.path}", passage.text,
        )
    assert await _native(release_sources, "refresh", expected_revision=expected) == first | {"removed_passages": 0}
    assert await _rows() == before

    locale_queries = [
        {"query": "STRASSE", "language": "fr", "path_prefix": "docs/fr/user/été et stations.md"},
        {"query": "Synthetic results", "language": "en", "kind": "documentation"},
        {"query": "Stations", "limit": 5},
    ]
    for request in locale_queries:
        async with get_db_session():
            python_result = asdict(await facade.search(original, **request))
        python_result["hits"] = list(python_result["hits"])
        native_result = await _native(release_sources, "search", request=request)
        assert native_result == python_result and native_result["hits"]
        for hit in native_result["hits"]:
            page = next(page for page in original.pages if page.uri == hit["uri"])
            opened = await _native(release_sources, "read", path=page.path, offset=hit["offset"], max_chars=hit["max_chars"])
            assert opened["checksum"] == hit["checksum"] and opened["offset_unit"] == "character"
            assert opened["content"] == page.content[hit["offset"]:hit["offset"] + hit["max_chars"]]
            assert opened["uri"] == page.uri
    with pytest.raises(NativePostgresError, match="not found"):
        await _native(release_sources, "read", path="docs/fr/../../unshipped.md", offset=0, max_chars=20)

    model_key = "a" * 64
    async with get_db_session():
        assert await facade.index_embeddings(
            original, model_key=model_key, embed=AsyncMock(return_value=[[1.0, 0.0]] * len(original.passages)),
            batch_size=len(original.passages),
        ) == len(original.passages)
    target = release_sources / "docs/fr/user/navigation.md"
    target.write_text("# Guide des stations\n\n## Navigation\n\nLa station est maintenant à /observatoire/étape.\n")
    current = facade.load_corpus(root=release_sources)
    expected_new = check_corpus(current)
    ready = await _native(release_sources, "refresh", expected_revision=expected_new)
    after = await _rows()
    shared = before.keys() & after.keys()
    assert ready["removed_passages"] == len(before) - len(shared)
    assert after.keys() == {passage.fingerprint for passage in current.passages}
    assert all(after[key][0] == before[key][0] and after[key][3:] == (model_key, 2) for key in shared)
    assert all(after[key][3:] == (None, None) for key in after.keys() - shared)
    request = {"query": "stations", "language": "fr", "model_key": model_key, "query_vector": [1.0, 0.0]}
    async with get_db_session():
        python_result = asdict(await facade.search(current, **request))
    python_result["hits"] = list(python_result["hits"])
    native_result = await _native(release_sources, "search", request=request)
    assert native_result == python_result
    assert native_result["mode"] == "hybrid" and native_result["degradation_reason"] == "semantic_index_incomplete"


@pytest.mark.asyncio
async def test_native_refresh_rechecks_same_size_source_and_rolls_back_after_writes(committed_database, release_sources):
    baseline = facade.load_corpus(root=release_sources)
    await _native(release_sources, "refresh", expected_revision=check_corpus(baseline))
    before = await _rows()
    target = release_sources / "docs/fr/user/navigation.md"
    candidate = "# Guide des stations\n\n## Stations\n\nSynthèse contemporaine sur /borne-a.\n"
    target.write_text(candidate, encoding="utf-8")
    revision = check_corpus(facade.load_corpus(root=release_sources))
    prior_stat = target.stat()

    # Force the Rust refresh to collect the original candidate before it can
    # acquire its normal publication lock. Then change bytes without advancing
    # size or mtime. The release may write internally but must not commit.
    async with committed_database.begin() as writer:
        await writer.execute(text("SELECT pg_advisory_xact_lock(hashtextextended('galaris-documentation-refresh',0))"))
        operation = asyncio.create_task(_native(release_sources, "refresh", expected_revision=revision))
        try:
            async with asyncio.timeout(4):
                while True:
                    async with committed_database() as observer:
                        waiting = await observer.scalar(text("""
                            SELECT EXISTS(SELECT 1 FROM pg_stat_activity
                            WHERE application_name='galaris-documentation-refresh'
                            AND wait_event_type='Lock' AND wait_event='advisory')
                        """))
                    if waiting:
                        break
                    await asyncio.sleep(0.025)
            changed = candidate.replace("/borne-a", "/borne-b")
            target.write_text(changed, encoding="utf-8")
            os.utime(target, ns=(prior_stat.st_atime_ns, prior_stat.st_mtime_ns))
        except BaseException:
            operation.cancel()
            await asyncio.gather(operation, return_exceptions=True)
            raise

    with pytest.raises(NativePostgresError, match="differs from the prepared"):
        await operation
    assert await _rows() == before
    # The independent Python oracle caches (mtime, size), so expose the real
    # final revision from the sealed source, not its deliberately stale cache.
    after_check = await _native(release_sources, "check")
    assert after_check["content_revision"] != revision
    after = await _native(release_sources, "refresh", expected_revision=after_check["content_revision"])
    assert after["removed_passages"] > 0
    result = await _native(release_sources, "search", request={"query": "borne-b", "language": "fr",
                                                               "path_prefix": "docs/fr/user/navigation.md"})
    assert any("/borne-b" in hit["excerpt"] for hit in result["hits"])


@pytest.mark.asyncio
async def test_native_release_build_indexes_the_real_packaged_corpus(committed_database):
    root = Path("/opt/galaris-documentation")
    baseline = facade.load_corpus(root=root)
    checked = await _native(root, "check", expected_revision=check_corpus(baseline))
    assert checked["passages"] == len(baseline.passages)
    report = await _native(root, "refresh", expected_revision=checked["content_revision"])
    assert report["corpus_revision"] == baseline.revision
    assert (await _rows()).keys() == {passage.fingerprint for passage in baseline.passages}
