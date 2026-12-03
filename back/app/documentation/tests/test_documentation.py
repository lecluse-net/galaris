"""Product knowledge remains readable, attributable and scoped to the shipped version."""

from unittest.mock import AsyncMock
import asyncio
from types import SimpleNamespace

import pytest
import pytest_asyncio
from sqlalchemy import event, select, func

from app.documentation import corpus, facade
from app.documentation.models import DocumentationPassage


@pytest.fixture
def release_sources(tmp_path):
    for language in ("fr", "en"):
        for relative in ("README.md", "features.md", "user/navigation.md",
                         "architecture/generated/navigation.md", "architecture/generated/navigation.json"):
            target = tmp_path / "docs" / language / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text('{"entries": []}' if relative.endswith(".json") else
                              "# Observatory guide\n\n## Stations\nVoyage → Observatory → Stations at /sample/stations.\n")
    return tmp_path


def test_release_gate_rejects_missing_sources_translations_and_stale_container(release_sources):
    from app.documentation.readiness import check_corpus

    snapshot = facade.load_corpus(root=release_sources)
    revision = check_corpus(snapshot)
    target = release_sources / "docs/en/user/navigation.md"
    target.write_text(target.read_text() + "\nA new route.\n")
    current = facade.load_corpus(root=release_sources)
    with pytest.raises(ValueError, match="differs from the prepared"):
        check_corpus(current, expected_revision=revision)
    target.unlink()
    with pytest.raises(FileNotFoundError):
        check_corpus(facade.load_corpus(root=release_sources))
    target.write_text("# Observatory guide\n\nRestored guide.\n")
    (target.parent / "new-feature.md").write_text("# New feature\n")
    with pytest.raises(ValueError, match="counterparts"):
        check_corpus(facade.load_corpus(root=release_sources))


def test_offline_release_check_needs_no_database_or_provider(release_sources):
    import os
    import subprocess
    import sys

    # Same isolated configuration as image qualification: a synthetic encryption key,
    # no production credentials, no reachable database and no development-mode bypass.
    result = subprocess.run(
        [sys.executable, "-m", "app.documentation", "check", "--root", str(release_sources)],
        env={"PATH": os.environ["PATH"], "APP_ENV": "prod",
             "ENCRYPTION_MASTER_KEY": "documentation-offline-check-key-0001"},
        capture_output=True, text=True, timeout=30,
    )
    assert result.returncode == 0, result.stderr
    assert '"content_revision"' in result.stdout


@pytest.mark.parametrize("command", ["check", "revision"])
def test_offline_commands_never_import_the_orm_or_settings(release_sources, command):
    import os
    import subprocess
    import sys

    # The minimal documentation image ships neither SQLAlchemy nor application settings.
    # Blocking those imports proves the offline commands stay usable there, while the
    # ORM export below still works for every runtime caller.
    blocker = (
        "import sys\n"
        "class Absent:\n"
        "    def find_spec(self, name, path=None, target=None):\n"
        "        if name.split('.')[0] in {'sqlalchemy', 'core'}:\n"
        "            raise ModuleNotFoundError(f'absent in the documentation image: {name}')\n"
        "        return None\n"
        "sys.meta_path.insert(0, Absent())\n"
        "import runpy\n"
        "sys.argv = ['app.documentation', %r, '--root', %r]\n"
        "runpy.run_module('app.documentation', run_name='__main__')\n"
    ) % (command, str(release_sources))
    result = subprocess.run(
        [sys.executable, "-c", blocker], cwd=os.getcwd(),
        env={"PATH": os.environ["PATH"]}, capture_output=True, text=True, timeout=30,
    )
    assert result.returncode == 0, result.stderr
    assert "sqlalchemy" not in result.stderr.lower()


def test_orm_export_stays_available_to_runtime_callers():
    # The package keeps its public model export: a lazy module __getattr__ must not
    # break model registration or the documented import path.
    from app import documentation

    assert documentation.DocumentationPassage is DocumentationPassage
    with pytest.raises(AttributeError):
        getattr(documentation, "Missing")


@pytest.mark.asyncio
async def test_refresh_makes_new_sources_searchable_without_model_or_agent_grants(db, release_sources):
    from app.documentation.readiness import check_corpus, refresh_and_check

    initial = facade.load_corpus(root=release_sources)
    with pytest.raises(ValueError, match="differs"):
        await refresh_and_check(initial, expected_revision="0" * 64)
    assert await db.scalar(select(func.count()).select_from(DocumentationPassage)) == 0
    first = await refresh_and_check(initial, expected_revision=check_corpus(initial))
    assert first.indexed_passages == len(initial.passages)
    count = await db.scalar(select(func.count()).select_from(DocumentationPassage))
    assert await refresh_and_check(initial) == first
    assert await db.scalar(select(func.count()).select_from(DocumentationPassage)) == count
    model_key = "a" * 64
    await facade.index_embeddings(
        initial, model_key=model_key, embed=AsyncMock(return_value=[[1.0, 0.0]] * len(initial.passages)),
        batch_size=len(initial.passages),
    )
    target = release_sources / "docs/fr/user/navigation.md"
    target.write_text("# Observatory guide\n\nStations moved to /new/stations.\n")
    current = facade.load_corpus(root=release_sources)
    current_fingerprints = {passage.fingerprint for passage in current.passages}
    shared_fingerprints = current_fingerprints & {passage.fingerprint for passage in initial.passages}
    refreshed = await refresh_and_check(current)
    assert refreshed.content_revision != first.content_revision
    assert refreshed.removed_passages == len(initial.passages) - len(shared_fingerprints)
    assert set(await db.scalars(select(DocumentationPassage.fingerprint))) == current_fingerprints
    status = await facade.index_status(current, model_key=model_key)
    assert status["embedded_passages"] == len(shared_fingerprints)
    result = await facade.search(current, "Stations", language="fr", path_prefix="docs/fr/user/navigation.md")
    assert "/new/stations" in result.hits[0].excerpt
    assert all(hit.checksum != facade.page_at(initial, "docs/fr/user/navigation.md").checksum for hit in result.hits)
    await facade.search(initial, "Stations", language="fr")
    assert set(await db.scalars(select(DocumentationPassage.fingerprint))) == current_fingerprints


@pytest.mark.asyncio
async def test_refresh_rolls_back_purge_when_sources_change_before_commit(
    committed_database, release_sources, monkeypatch,
):
    from app.documentation import __main__ as cli
    from app.documentation.readiness import check_corpus, refresh_and_check
    from core.database import get_db_session

    initial = facade.load_corpus(root=release_sources)
    async with get_db_session():
        await refresh_and_check(initial)

    target = release_sources / "docs/fr/user/navigation.md"
    target.write_text("# Observatory guide\n\nStations moved to /new/stations.\n")
    current = facade.load_corpus(root=release_sources)
    snapshots = iter((current, initial))
    monkeypatch.setattr(cli, "load_corpus", lambda: next(snapshots))
    with pytest.raises(ValueError, match="differs from the prepared"):
        await cli._refresh(check_corpus(current))
    async with get_db_session() as db:
        fingerprints = set(await db.scalars(select(DocumentationPassage.fingerprint)))
        assert fingerprints == {passage.fingerprint for passage in initial.passages}


@pytest.mark.asyncio
async def test_refresh_retires_passages_while_embeddings_are_in_flight(committed_database, release_sources):
    from app.documentation.readiness import refresh_and_check
    from core.database import get_db_session

    initial = facade.load_corpus(root=release_sources)
    async with get_db_session():
        await refresh_and_check(initial)

    started, release = asyncio.Event(), asyncio.Event()

    async def embed(texts):
        started.set()
        await release.wait()
        return [[1.0, 0.0] for _ in texts]

    async def index():
        async with get_db_session():
            return await facade.index_embeddings(initial, model_key="a" * 64, embed=embed)

    background = asyncio.create_task(index())
    try:
        await asyncio.wait_for(started.wait(), 5)
        target = release_sources / "docs/fr/user/navigation.md"
        target.write_text("# Observatory guide\n\nStations moved to /new/stations.\n")
        current = facade.load_corpus(root=release_sources)
        async with asyncio.timeout(5), get_db_session():
            refreshed = await refresh_and_check(current)
        assert refreshed.removed_passages > 0
    finally:
        release.set()
        indexed = await asyncio.wait_for(background, 5)

    assert indexed == len(initial.passages) - refreshed.removed_passages
    async with get_db_session() as db:
        assert set(await db.scalars(select(DocumentationPassage.fingerprint))) == {
            passage.fingerprint for passage in current.passages
        }


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", ["commit", "rollback", "held", "source_changed"])
async def test_refresh_recovers_from_concurrent_uncommitted_index(
    committed_database, release_sources, monkeypatch, outcome,
):
    import asyncio
    from contextlib import asynccontextmanager

    from sqlalchemy import text
    from sqlalchemy.exc import DBAPIError

    from core import database
    from app.documentation import __main__ as cli
    from app.documentation.readiness import check_corpus
    from app.documentation.search import synchronize

    snapshot = facade.load_corpus(root=release_sources)
    monkeypatch.setattr(cli, "load_corpus", lambda: facade.load_corpus(root=release_sources))
    if outcome == "held":
        monkeypatch.setattr(cli, "_REFRESH_TIMEOUT_SECONDS", 1)
    managed_session = database.get_db_session
    lock_failed = asyncio.Event()

    @asynccontextmanager
    async def short_lock_session():
        async with managed_session() as session:
            await session.execute(text("SET LOCAL lock_timeout = '50ms'"))
            try:
                yield session
            except DBAPIError as exc:
                if getattr(exc.orig, "sqlstate", None) == "55P03":
                    lock_failed.set()
                raise

    monkeypatch.setattr(database, "get_db_session", short_lock_session)
    async with managed_session() as writer:
        # A background embedding batch has inserted the new corpus but has not
        # committed yet. Exercise PostgreSQL's unique-key lock with real sessions.
        await synchronize(snapshot)
        refresh = asyncio.create_task(cli._refresh(check_corpus(snapshot)))
        try:
            await asyncio.wait_for(lock_failed.wait(), timeout=5)
            if outcome == "held":
                async with asyncio.timeout(5):
                    with pytest.raises(TimeoutError):
                        await refresh
                await writer.rollback()
                assert await writer.scalar(select(func.count()).select_from(DocumentationPassage)) == 0
                return
            if outcome == "source_changed":
                target = release_sources / "docs/fr/user/navigation.md"
                target.write_text(target.read_text() + "\nChanged during refresh.\n")
            if outcome != "rollback":
                await writer.commit()
            else:
                await writer.rollback()
            if outcome == "source_changed":
                with pytest.raises(ValueError, match="differs from the prepared"):
                    await asyncio.wait_for(refresh, timeout=5)
                return
            report = await asyncio.wait_for(refresh, timeout=5)
        finally:
            refresh.cancel()
            await asyncio.gather(refresh, return_exceptions=True)

    assert report["indexed_passages"] == len(snapshot.passages)
    assert report["checked_languages"] == ("fr", "en")
    async with managed_session() as reader:
        assert await reader.scalar(select(func.count()).select_from(DocumentationPassage)) == len(snapshot.passages)
        result = await facade.search(snapshot, "Stations", language="fr", path_prefix="docs/fr/user/navigation.md")
        assert result.hits[0].uri.endswith("docs/fr/user/navigation.md")
    assert await cli._refresh(check_corpus(snapshot)) == report


@pytest.mark.asyncio
async def test_refresh_does_not_retry_unrelated_database_errors(committed_database, release_sources, monkeypatch):
    from contextlib import asynccontextmanager

    from sqlalchemy import text
    from sqlalchemy.exc import DBAPIError

    from core import database
    from app.documentation import __main__ as cli

    monkeypatch.setattr(cli, "load_corpus", lambda: facade.load_corpus(root=release_sources))
    managed_session = database.get_db_session
    attempts = 0

    @asynccontextmanager
    async def invalid_session():
        nonlocal attempts
        attempts += 1
        async with managed_session() as session:
            await session.execute(text("SELECT * FROM synthetic_missing_documentation_table"))
            yield session

    monkeypatch.setattr(database, "get_db_session", invalid_session)
    with pytest.raises(DBAPIError) as error:
        await cli._refresh(None)
    assert getattr(error.value.orig, "sqlstate", None) == "42P01"
    assert attempts == 1


@pytest.fixture
def sources(tmp_path, monkeypatch):
    pages = {
        "docs/fr/user/documents.md": "# Documents\n\n## Partage\nPour partager un document, choisir les destinataires. Un lien ne donne pas accès.\n",
        "docs/en/user/goals.md": "# Goals\n\n## Recurring work\nA Goal coordinates repeated work through successive cycles.\n",
        "docs/fr/user/navigation.md": "# Navigation synthétique\n\n## Observatoire\nMenu Voyage → Observatoire → Stations, route `/sample/stations`.\n",
        "docs/fr/dev/database.md": "# Schéma\n\nUtiliser `make sync-db` avec `APP_ENV=dev`.\n\n```sh\n# This is a code comment\nmake sync-db\n```\n",
        "project/plans/future.md": "# Partage futur\n\nPartage automatique prospectif des documents.\n",
        "project/plans/README.md": "| Plan | Statut |\n| [Future](future.md) | `approved` |\n",
    }
    for relative, text in pages.items():
        file = tmp_path / relative
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)
    (tmp_path / ".env").write_text("SECRET=synthetic-only")
    (tmp_path / "docs/fr/user/escape.md").symlink_to(tmp_path / ".env")
    monkeypatch.setattr(corpus, "source_root", lambda: tmp_path)
    return tmp_path


def test_shipped_sources_are_bounded_and_keep_provenance(sources):
    snapshot = facade.load_corpus()
    assert len(snapshot.pages) == 6
    assert all("synthetic-only" not in p.content for p in snapshot.pages)
    plan = facade.page_at(snapshot, "project/plans/future.md")
    assert (plan.kind, plan.status) == ("plan", "approved")
    assert not any(p.heading == "This is a code comment" for p in snapshot.passages)
    assert all(p.text == p.page.content[p.start:p.end] for p in snapshot.passages)
    with pytest.raises(FileNotFoundError):
        facade.page_at(snapshot, "../../.env")


@pytest.mark.asyncio
async def test_search_handles_questions_symbols_and_removed_sources(db, sources):
    snapshot = facade.load_corpus()
    await facade.synchronize(snapshot)
    response = await facade.search(snapshot, "Comment partager un document ?", language="fr")
    assert response.hits[0].uri.endswith("docs/fr/user/documents.md")
    assert response.mode == "lexical"
    assert response.degradation_reason == "no_vector_model"
    exact = await facade.search(snapshot, "APP_ENV", language="fr")
    assert exact.hits[0].uri.endswith("database.md")
    navigation = await facade.search(snapshot, "Où trouver les stations de l’observatoire ?", language="fr", domain="user")
    assert navigation.hits[0].uri.endswith("docs/fr/user/navigation.md")
    assert "/sample/stations" in navigation.hits[0].excerpt
    old = response.hits[0]
    path = sources / "docs/fr/user/documents.md"
    path.unlink()
    current = facade.load_corpus()
    response = await facade.search(current, "partager", language="fr", kind="documentation")
    assert old.uri not in [hit.uri for hit in response.hits]
    assert current.revision != snapshot.revision
    assert await db.scalar(select(func.count()).select_from(DocumentationPassage)) > 0


@pytest.mark.asyncio
async def test_semantic_index_is_incremental_and_does_not_reuse_other_models(db, sources):
    snapshot = facade.load_corpus()
    await facade.synchronize(snapshot)

    async def embed(texts):
        return [[1.0, 0.0] if "successive cycles" in text else [0.0, 1.0] for text in texts]

    embedding = AsyncMock(side_effect=embed)
    count = await facade.index_embeddings(snapshot, model_key="a" * 64, embed=embedding, batch_size=100)
    assert count == len(snapshot.passages)
    assert await facade.index_embeddings(snapshot, model_key="a" * 64, embed=embedding) == 0
    assert embedding.await_count == 1
    result = await facade.search(snapshot, "orchestration périodique", model_key="a" * 64, query_vector=[1.0, 0.0])
    assert result.mode == "hybrid"
    assert result.hits[0].uri.endswith("goals.md")
    assert result.indexed_passages == result.total_passages
    changed_model = await facade.search(snapshot, "orchestration périodique", model_key="b" * 64, query_vector=[1.0, 0.0])
    assert changed_model.mode == "lexical"
    assert changed_model.degradation_reason == "semantic_index_incomplete"
    assert await facade.index_embeddings(snapshot, model_key="b" * 64, embed=embedding, batch_size=100) == count
    rebuilt = await facade.search(snapshot, "orchestration périodique", model_key="b" * 64, query_vector=[1.0, 0.0])
    assert rebuilt.mode == "hybrid" and rebuilt.indexed_passages == count
    incompatible = await facade.search(snapshot, "orchestration périodique", model_key="b" * 64,
                                       query_vector=[1.0, 0.0, 0.0])
    assert incompatible.mode == "lexical" and incompatible.indexed_passages == 0
    assert incompatible.degradation_reason == "semantic_index_incomplete"


@pytest.mark.asyncio
async def test_semantic_search_counts_the_full_scope_with_one_ranked_read(db):
    from hashlib import sha256
    from app.documentation.contracts import Corpus, Page, Passage

    page = Page("docs/fr/synthetic.md", "Stations", "fr", "sample", "documentation",
                "current", "Stations orbit around the synthetic observatory.", "synthetic")
    passages = tuple(Passage(sha256(str(n).encode()).hexdigest(), page, "Stations", 0, len(page.content))
                     for n in range(125))
    snapshot = Corpus("synthetic", "test", (page,), passages)
    await facade.synchronize(snapshot)

    async def embed(texts):
        return [[1.0, 0.0] for _ in texts]

    assert await facade.index_embeddings(snapshot, model_key="a" * 64, embed=embed, batch_size=200) == 125
    connection = await db.connection()
    statements = []

    def capture(_connection, _cursor, statement, _parameters, _context, _many):
        if statement.lstrip().upper().startswith("SELECT"):
            statements.append(statement)

    event.listen(connection.sync_connection, "before_cursor_execute", capture)
    try:
        result = await facade.search(snapshot, "Stations", model_key="a" * 64, query_vector=[1.0, 0.0])
    finally:
        event.remove(connection.sync_connection, "before_cursor_execute", capture)
    assert result.mode == "hybrid" and result.degradation_reason is None
    assert result.indexed_passages == result.total_passages == 125
    assert result.hits[0].uri == page.uri
    assert len(statements) <= 3, f"Hybrid search used {len(statements)} reads for one corpus"


@pytest.mark.asyncio
@pytest.mark.parametrize("model_key", ["a" * 64, "b" * 64, None, ""])
@pytest.mark.parametrize("empty", [False, True])
async def test_index_status_counts_only_current_corpus_in_one_read(db, sources, model_key, empty):
    from dataclasses import replace

    snapshot = facade.load_corpus()
    await facade.synchronize(snapshot)

    async def embed(texts):
        return [[1.0, 0.0] for _ in texts]

    await facade.index_embeddings(snapshot, model_key="a" * 64, embed=embed, batch_size=100)
    current = replace(snapshot, passages=() if empty else snapshot.passages[:1])
    connection = await db.connection()
    statements = []

    def capture(_connection, _cursor, statement, _parameters, _context, _many):
        if statement.lstrip().upper().startswith("SELECT"):
            statements.append(statement)

    event.listen(connection.sync_connection, "before_cursor_execute", capture)
    try:
        status = await facade.index_status(current, model_key=model_key)
    finally:
        event.remove(connection.sync_connection, "before_cursor_execute", capture)
    assert status == {"total_passages": int(not empty), "indexed_passages": int(not empty),
                      "embedded_passages": int(not empty and model_key == "a" * 64),
                      "vector_model_configured": model_key is not None}
    assert len(statements) <= 1, f"Index status used {len(statements)} reads for one corpus"


@pytest_asyncio.fixture
async def indexing_agent(committed_database, monkeypatch):
    from app.connection.models import Connection
    from app.connection.facade import set_connection_function_state
    from app.agent.models import Agent, Title
    from app.services.models import Service
    from app.services import documentation_service, mandatory_services
    from core.database import get_db_session
    from core.user.models import User

    monkeypatch.setattr(documentation_service, "_index_retry_at", 0.0)
    monkeypatch.setattr(documentation_service, "_index_retry_delay", 0.0)
    async with get_db_session() as db:
        title = Title(label="Synthetic indexer", gender="X")
        user = User(email="indexer@example.test", hashed_password="unused")
        db.add_all([title, user])
        await db.flush()
        agent = Agent(user_id=user.id, title_id=title.id, code="synthetic-indexer",
                      first_name="Synthetic", last_name="Indexer", agent_driver="internal")
        db.add(agent)
        await db.flush()
        agent_id = agent.id
        await mandatory_services.sync_integrated_service_connections(agent_id)
        connection = await db.scalar(select(Connection).join(Service).where(
            Connection.agent_id == agent_id, Service.code == "galaris"))
        for name in ("documentation_catalog", "documentation_search"):
            await set_connection_function_state(connection.id, name, "enabled", commit=False)
    return agent_id


@pytest.mark.asyncio
async def test_background_index_keeps_search_and_other_embeddings_concurrent(
    indexing_agent, sources, monkeypatch,
):
    from app.services import documentation_service
    from core.database import get_db_session

    async with get_db_session():
        await facade.synchronize(facade.load_corpus())

    started, release = asyncio.Event(), asyncio.Event()
    calls = []

    async def embed(texts, *, timeout=5.0):
        calls.append((texts, timeout))
        if len(texts) > 1:
            started.set()
            await release.wait()
        return [[1.0, 0.0] for _ in texts]

    monkeypatch.setattr(documentation_service, "configured_embedding_model", AsyncMock(
        return_value=SimpleNamespace(key="a" * 64, embed=embed)))

    async def refresh():
        async with get_db_session():
            await documentation_service.refresh_documentation_index()

    background = asyncio.create_task(refresh())
    try:
        await asyncio.wait_for(started.wait(), 5)
        # A second worker must skip this same maintenance job without waiting.
        await asyncio.wait_for(refresh(), 2)
        assert len(calls) == 1
        # Use the actual authorized search path, including a concurrent query embedding.
        async with get_db_session():
            result = await asyncio.wait_for(documentation_service.documentation_search(
                indexing_agent, "partager", language="fr"), 2)
        assert result["hits"][0]["uri"].endswith("docs/fr/user/documents.md")
        assert len(calls) == 2
        assert calls[1][1] == 5.0
        assert calls[0][1] == 60.0
        assert len(calls[0][0]) <= 8
    finally:
        release.set()
        await asyncio.wait_for(background, 5)


@pytest.mark.asyncio
async def test_background_index_backs_off_preserves_progress_and_recovers(
    indexing_agent, sources, monkeypatch,
):
    import httpx
    from app.llm import EmbeddingError
    from app.services import documentation_service
    from core.database import get_db_session

    # More than two maintenance batches, using only synthetic source data.
    page = sources / "docs/fr/user/more.md"
    page.write_text("# Synthetic guide\n" + "\n".join(
        f"## Station {index}\n\nSynthetic station instructions {index}.\n" for index in range(24)))
    snapshot = facade.load_corpus()
    async with get_db_session():
        await facade.synchronize(snapshot)
    now = 1000.0
    monkeypatch.setattr(documentation_service, "monotonic", lambda: now)
    calls = []
    fail = False

    async def embed(texts, *, timeout):
        calls.append(texts)
        if fail:
            raise EmbeddingError("Provider unavailable") from httpx.ReadTimeout("synthetic timeout")
        return [[1.0, 0.0] for _ in texts]

    monkeypatch.setattr(documentation_service, "configured_embedding_model", AsyncMock(
        return_value=SimpleNamespace(key="b" * 64, embed=embed)))

    async def refresh():
        async with get_db_session():
            await documentation_service.refresh_documentation_index()

    await refresh()
    assert len(calls[0]) == 8
    fail = True
    for delay in (60, 120, 240, 480, 600, 600):
        await refresh()
        attempts = len(calls)
        assert calls[-1] != calls[0]
        now += delay - 1
        await refresh()
        assert len(calls) == attempts
        async with get_db_session():
            status = await facade.index_status(snapshot, model_key="b" * 64)
            assert status["embedded_passages"] == 8
            assert status["indexed_passages"] == len(snapshot.passages)
            result = await facade.search(snapshot, "partager", language="fr")
            assert result.hits
        now += 1

    fail = False
    await refresh()
    assert calls[-1] == calls[-2]  # Resume the failed batch, not the completed one.
    await refresh()  # A success clears the long cooldown for the scheduler's next tick.
    async with get_db_session():
        assert (await facade.index_status(snapshot, model_key="b" * 64))["embedded_passages"] == 24


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", ["deadline", "cancelled", "unexpected"])
async def test_background_index_releases_lock_on_deadline_or_cancellation(
    indexing_agent, sources, monkeypatch, outcome,
):
    from app.services import documentation_service
    from core.database import get_db_session

    async with get_db_session():
        await facade.synchronize(facade.load_corpus())

    started = asyncio.Event()

    async def embed(texts, *, timeout):
        started.set()
        if outcome == "unexpected":
            raise ValueError("Synthetic programming error")
        await asyncio.Event().wait()

    monkeypatch.setattr(documentation_service, "_INDEX_TIMEOUT_SECONDS", 0.05)
    model = SimpleNamespace(key="c" * 64, embed=embed)
    monkeypatch.setattr(documentation_service, "configured_embedding_model", AsyncMock(return_value=model))

    async def refresh():
        async with get_db_session():
            await documentation_service.refresh_documentation_index()

    background = asyncio.create_task(refresh())
    await asyncio.wait_for(started.wait(), 5)
    if outcome == "cancelled":
        background.cancel()
        with pytest.raises(asyncio.CancelledError):
            await background
    elif outcome == "unexpected":
        with pytest.raises(ValueError, match="Synthetic programming error"):
            await background
    else:
        await asyncio.wait_for(background, 5)
        monkeypatch.setattr(documentation_service, "monotonic", lambda: float("inf"))

    async def recovered(texts, *, timeout):
        return [[1.0, 0.0] for _ in texts]

    model.embed = recovered
    await refresh()
    async with get_db_session():
        status = await facade.index_status(facade.load_corpus(), model_key=model.key)
        assert status["embedded_passages"] > 0


@pytest.mark.asyncio
async def test_documentation_access_can_exclude_audits_and_is_revoked_live(db, sources):
    from app.agent.models import Agent, Title
    from app.connection.models import Connection
    from app.connection.facade import set_connection_function_state
    from app.services.models import Service
    from app.services import mandatory_services
    from app.services import documentation_service
    from app.file_share import resource_service
    from app.file_share.resource_contracts import ResourceContext
    from app.skill import skill_service

    title = Title(label="Knowledge test", gender="X")
    db.add(title)
    await db.flush()
    agent = Agent(title_id=title.id, code="knowledge-test", first_name="Product", last_name="Guide", agent_driver="internal")
    db.add(agent)
    await db.flush()
    await mandatory_services.sync_integrated_service_connections(agent.id)
    connection = await db.scalar(select(Connection).join(Service).where(Connection.agent_id == agent.id, Service.code == "galaris"))
    assert connection is not None
    # This bounded read is enabled by default. Exercise an explicit denial,
    # then the grant and revocation without changing installation policy.
    await set_connection_function_state(connection.id, "documentation_catalog", "disabled", commit=False)
    await db.flush()
    ctx = ResourceContext(agent_id=agent.id, runtime="internal")
    uri = "galaris://documentation/docs/fr/user/documents.md"
    with pytest.raises(PermissionError):
        await resource_service.resource_read(ctx, uri)

    for name in ("documentation_catalog", "documentation_search"):
        await set_connection_function_state(connection.id, name, "enabled", commit=False)
    await db.flush()
    catalog = await documentation_service.documentation_catalog(agent.id)
    assert catalog["pages"] == 6
    navigation_uri = "galaris://documentation/docs/fr/user/navigation.md"
    assert navigation_uri in catalog["entrypoints"]
    assert "/sample/stations" in (await resource_service.resource_read(ctx, navigation_uri)).content
    knowledge = await skill_service.get_by_code("galaris-knowledge")
    assert knowledge is not None and not knowledge.global_enabled
    assert "galaris-knowledge" not in await skill_service.get_assigned_codes(agent.id)
    await skill_service.set_agent_authorization(knowledge.id, agent.id, "enabled")
    assert "galaris-knowledge" in await skill_service.get_assigned_codes(agent.id)
    root = await resource_service.resource_list(ctx, "galaris://")
    assert "galaris://documentation/" in {entry.uri for entry in root.entries}
    with pytest.raises(PermissionError, match="read-only"):
        await resource_service.resource_write(ctx, uri, b"Unrequested replacement")
    listing = await resource_service.resource_list(ctx, "galaris://documentation/", max_entries=2)
    assert listing.next_cursor
    first = await resource_service.resource_read(ctx, uri, max_chars=20)
    second = await resource_service.resource_read(ctx, uri, offset=first.next_offset)
    assert first.content + second.content == facade.page_at(facade.load_corpus(), "docs/fr/user/documents.md").content
    source = sources / "docs/fr/user/documents.md"
    source.write_text(source.read_text() + "\nUne précision ajoutée.\n")
    with pytest.raises(ValueError, match="changed"):
        await resource_service.resource_list(ctx, "galaris://documentation/", cursor=listing.next_cursor)
    await skill_service.set_agent_authorization(knowledge.id, agent.id, "disabled")
    assert "galaris-knowledge" not in await skill_service.get_assigned_codes(agent.id)
    await skill_service.set_agent_authorization(knowledge.id, agent.id, "default")
    assert "galaris-knowledge" not in await skill_service.get_assigned_codes(agent.id)
    await skill_service.set_agent_authorization(knowledge.id, agent.id, "enabled")
    assert "galaris-knowledge" in await skill_service.get_assigned_codes(agent.id)
    await set_connection_function_state(connection.id, "documentation_catalog", "disabled", commit=False)
    await db.flush()
    assert "galaris-knowledge" not in await skill_service.get_assigned_codes(agent.id)
    for operation in (resource_service.resource_read(ctx, uri), resource_service.resource_info(ctx, uri),
                      documentation_service.documentation_catalog(agent.id)):
        with pytest.raises(PermissionError):
            await operation
    await set_connection_function_state(connection.id, "documentation_catalog", "enabled", commit=False)
    await db.flush()
    assert (await resource_service.resource_read(ctx, uri)).content
    connection.active = False
    await db.flush()
    with pytest.raises(PermissionError):
        await resource_service.resource_read(ctx, uri)


@pytest.mark.asyncio
async def test_mcp_documentation_only_search_read_and_live_revocation(committed_database, sources, monkeypatch):
    import json
    from uuid import uuid4
    from fastmcp import Client
    from app.agent.models import Agent, Title
    from app.connection.models import Connection
    from app.connection.facade import set_connection_function_state
    from app.services.models import Service
    from app.services import mandatory_services, mcp_loader, documentation_service
    from core.database import get_db_session
    from core.user.models import User

    # A provider failure must not prevent the user from finding and reading a guide.
    monkeypatch.setattr(documentation_service, "configured_embedding_model", AsyncMock(side_effect=RuntimeError("synthetic outage")))
    async with get_db_session() as db:
        await facade.synchronize(facade.load_corpus())
        title = Title(label="Product knowledge", gender="X")
        user = User(email=f"knowledge-{uuid4().hex}@example.test", hashed_password="unused")
        db.add_all([title, user])
        await db.flush()
        agent = Agent(user_id=user.id, title_id=title.id, code=f"knowledge-{uuid4().hex}",
                      first_name="Synthetic", last_name="Guide", agent_driver="internal")
        db.add(agent)
        await db.flush()
        agent_id = agent.id
        await mandatory_services.sync_integrated_service_connections(agent_id)
        connection = await db.scalar(select(Connection).join(Service).where(Connection.agent_id == agent_id, Service.code == "galaris"))
        connection_id = connection.id
        for name in ("documentation_catalog", "documentation_search"):
            await set_connection_function_state(connection.id, name, "enabled", commit=False)
    async with get_db_session():
        server = await mcp_loader.build_agent_galaris_fastmcp(agent_id, conversation_only=True)
    async with Client(server) as client:
        names = {tool.name for tool in await client.list_tools()}
        assert {"documentation_search", "documentation_catalog", "file_read"} <= names
        assert not {"llm_call", "llm_calls", "voice_turn_get", "chat_round_get"} & names
        result = await client.call_tool("documentation_search", {"query": "Comment partager un document ?", "language": "fr"})
        assert not result.is_error
        payload = json.loads(result.content[0].text)
        assert payload["mode"] == "lexical"
        assert payload["degradation_reason"] == "semantic_provider_unavailable"
        hit = payload["hits"][0]
        read = await client.call_tool("file_read", {"uri": hit["uri"], "offset": hit["offset"], "max_chars": hit["max_chars"]})
        assert not read.is_error
        source = json.loads(read.content[0].text)
        assert "destinataires" in source["content"]
        assert source["corpus_revision"] == payload["corpus_revision"]
        assert source["checksum"] == hit["checksum"]
        async with get_db_session() as db:
            await set_connection_function_state(connection_id, "documentation_catalog", "disabled", commit=False)
        denied = await client.call_tool("file_read", {"uri": hit["uri"]}, raise_on_error=False)
        assert denied.is_error
        denied_search = await client.call_tool("documentation_search", {"query": "document"}, raise_on_error=False)
        assert denied_search.is_error
