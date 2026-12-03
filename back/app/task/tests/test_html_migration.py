"""Preserve Task editorial sources and the historical DbAdmin action receipt."""

import json
from hashlib import sha256
from pathlib import Path
from uuid import UUID

import pytest
from sqlalchemy import text

from app.task import dbadmin, html_migration
from core.database import NativePostgresError, run_postgres_command
from core.dbadmin import DbAdminActionStatus, DbAdminNativeAction, DbAdminPhase, DbAdminRegistry, SchemaTransitionSet
from core.dbadmin.actions import run_actions
from core.native_runtime import RuntimeFeature, runtime_binary
from core.user import UserModel, user_identity_context
from core.util import RichTextError, convert_legacy_to_html, normalize_html


_DELTA = SchemaTransitionSet(added_columns=frozenset({"tasks.objective_media_type"}))
_KEY = "app.task.editorial_html"
_EDITORIAL_FIXTURES = Path(__file__).parents[3] / "core/editorial/tests"
_ORACLE = [
    case
    for corpus in ("task_legacy_editorial_parity.json", "historical_markdown_compatibility.json")
    for case in json.loads((_EDITORIAL_FIXTURES / corpus).read_text(encoding="utf-8"))
]


@pytest.mark.parametrize("case", _ORACLE, ids=lambda case: case["id"])
def test_legacy_task_editorial_profiles_keep_their_oracle(case):
    source, media, expected = case["source"], case["media_type"], case["expected"]
    if "error" in expected:
        with pytest.raises(RichTextError) as error:
            convert_legacy_to_html(source, media)
        assert str(error.value) == expected["error"]
        return
    html, warnings = convert_legacy_to_html(source, media)
    assert {"html": normalize_html(html), "warnings": list(warnings)} == expected


@pytest.mark.asyncio
async def test_real_atlas_resumes_compiled_task_objectives_after_operator_review(committed_database, monkeypatch):
    from core.dbadmin import DbAdminMode, DbAdminVerdict, orchestrator

    registry = DbAdminRegistry()
    dbadmin.register_dbadmin(registry)
    assert isinstance(registry.actions[0], DbAdminNativeAction)
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _registry: None)
    retained = "[History](https://:@example.test/)"
    refusal = "![Old image](https://example.test/fixture.png)"
    async with committed_database() as db:
        await db.execute(text("ALTER TABLE public.tasks DROP COLUMN objective_media_type, DROP COLUMN objective_legacy_source"))
        await db.execute(text("DELETE FROM public.dbadmin_actions WHERE key = :key"), {"key": _KEY})
        await db.execute(text("""
            INSERT INTO public.tasks(id, label, objective, deleted_at, ai, cost)
            VALUES ('61000000-0000-0000-0000-000000000001', 'Historical archived objective', :retained, now(), false, 0),
                   ('61000000-0000-0000-0000-000000000002', 'Needs review', :refusal, NULL, false, 0)
        """), {"retained": retained, "refusal": refusal})
        await db.commit()

    staged = await orchestrator.synchronize_database(mode=DbAdminMode.TEST, target_registry=registry)
    assert not staged.verdict == DbAdminVerdict.CONVERGED
    assert staged.transitions.column_added("tasks", "objective_media_type")
    assert any(step.key == _KEY and step.status is DbAdminActionStatus.DEFERRED for step in staged.action_results)
    async with committed_database() as db:
        archived, review = await _snapshot(db)
        assert archived.objective == '<p><a href="https://:@example.test/">History</a></p>'
        assert archived.objective_legacy_source == retained and archived.deleted_at is not None
        assert review.objective == refusal and review.objective_legacy_source is None
        await db.execute(text("UPDATE public.tasks SET objective='Reviewed objective' WHERE id=:id"), {"id": review.id})
        await db.commit()
    converged = await orchestrator.synchronize_database(mode=DbAdminMode.TEST, target_registry=registry)
    assert converged.verdict == DbAdminVerdict.CONVERGED
    async with committed_database() as db:
        after = await _snapshot(db)
        assert after[0] == archived
        assert after[1].objective == "<p>Reviewed objective</p>"
        assert after[1].objective_legacy_source == "Reviewed objective"
    replay = await orchestrator.synchronize_database(mode=DbAdminMode.TEST, target_registry=registry)
    assert replay.verdict == DbAdminVerdict.CONVERGED and not replay.action_results
    async with committed_database() as db:
        assert await _snapshot(db) == after


async def _seed(session, cases):
    for index, (source, media) in enumerate(cases, start=1):
        await session.execute(text("""INSERT INTO tasks (
            id, label, objective, objective_media_type, ai, cost, effort, deleted_at
        ) VALUES (:id, 'Synthetic editorial migration', :source, :media, false, 0, 'standard',
                  CASE WHEN :id = CAST('00000000-0000-0000-0000-000000000001' AS uuid) THEN now() END)"""),
            {"id": UUID(int=index), "source": source, "media": media})
    await session.commit()


async def _snapshot(session):
    result = await session.execute(text("""SELECT id, objective, objective_media_type, objective_legacy_source,
        deleted_at, updated_at, revision FROM tasks ORDER BY id"""))
    await session.commit()
    return list(result)


async def _phase(registry, transitions):
    outcomes, _ = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, transitions)
    return outcomes


@pytest.mark.asyncio
async def test_native_task_editorial_page_rolls_back_and_replays_original_obligation(dbadmin_db, monkeypatch):
    db = dbadmin_db
    cases = [
        (" <script>\n\n &amp; &copy; 'Résultats'\n", "text/plain"),
        ("Résumé 第二行. Pour l'équipe", "text/plain"),
        ("  \n\n", "text/plain"),
        ("Cafe\u0301\t👩‍🔬\r\n" + "<p>&copy; objectif</p> " * 900, "text/plain"),
        ("Titre simple.  Dernier mot!", "text/markdown"),
        (
            "# Rapport éditorial\n\n> Source conservée.\n\n- Première ligne\n- Deuxième ligne\n\n"
            "| En-tête | Compte |\n| :-- | --: |\n| Café | **2** |\n\n"
            "[audit](console://work/retention/evidence.txt) et [ancien lien](legacy-relative)",
            "text/markdown",
        ),
        ("Notes *validées* et [Guide](https://example.test/guide).", "text/x-markdown"),
        ("Autre format: Réglages, étape finale.", "text/x-markdown"),
        (None, "legacy/unspecified"),
        ("<p>Already editorial</p>", "text/html"),
        ("~~~text\n" + "Ligne synthétique &copy;\n" * 1000 + "~~~", "text/x-markdown"),
        *(
            (case["source"], case["media_type"])
            for case in _ORACLE if case["media_type"] != "text/plain" and "html" in case["expected"]
        ),
    ]
    await _seed(db, cases)
    before = await _snapshot(db)
    registry = DbAdminRegistry()
    dbadmin.register_dbadmin(registry)
    assert isinstance(registry.actions[0], DbAdminNativeAction)
    assert runtime_binary(RuntimeFeature.TASK_EDITORIAL_PLAIN) is not None
    assert await _phase(registry, SchemaTransitionSet()) == ()  # original column delta only

    def unexpected_fallback(*_args, **_kwargs):
        pytest.fail("a certified rich-text page called the historical parser")

    monkeypatch.setattr(html_migration, "convert_legacy_to_html", unexpected_fallback)
    # Fail the write of the native page after rendering the expanded profile.
    await db.execute(text("""ALTER TABLE tasks ADD CONSTRAINT synthetic_block_editorial_page
        CHECK (objective IS DISTINCT FROM '<p>Autre format: Réglages, étape finale.</p>') NOT VALID"""))
    await db.commit()
    failed, = await _phase(registry, _DELTA)
    assert (failed.key, failed.status) == (_KEY, DbAdminActionStatus.FAILED)
    assert "23514" in failed.message
    assert await _snapshot(db) == before

    await db.execute(text("ALTER TABLE tasks DROP CONSTRAINT synthetic_block_editorial_page"))
    await db.commit()
    applied, = await _phase(registry, SchemaTransitionSet())  # reopen the same receipt, not a new delta
    assert (applied.key, applied.status) == (_KEY, DbAdminActionStatus.APPLIED)
    after = await _snapshot(db)
    for prior, current, (source, media) in zip(before, after, cases, strict=True):
        if media == "text/html":
            assert current == prior
            continue
        expected = normalize_html(convert_legacy_to_html(source, media)[0]) if source is not None else None
        assert (current.objective, current.objective_media_type, current.objective_legacy_source) == (expected, "text/html", source)
        assert (current.id, current.deleted_at, current.revision) == (prior.id, prior.deleted_at, prior.revision)
        assert current.updated_at is not None
    assert await _phase(registry, SchemaTransitionSet()) == ()
    assert await _snapshot(db) == after


@pytest.mark.asyncio
async def test_large_plain_objective_page_prequalifies_and_commits_all_windows(dbadmin_db):
    db = dbadmin_db
    prefix = "Résultat \U0001f52c"
    large_sources = [f"{prefix} {i} " + " " * 1_750_000 + "End" for i in range(5)]
    assert sum(len(source.encode()) for source in large_sources) > 8 * 1024 * 1024
    image = "![archive](https://example.test/attachment.png)"
    await _seed(db, [(source, "text/plain") for source in large_sources] + [(image, "text/markdown")])
    binary = runtime_binary(RuntimeFeature.TASK_EDITORIAL_PLAIN)
    assert binary is not None

    async def fingerprint():
        result = await db.execute(text("""SELECT id, objective_media_type,
            encode(sha256(convert_to(objective, 'UTF8')), 'hex'),
            encode(sha256(convert_to(objective_legacy_source, 'UTF8')), 'hex'),
            deleted_at, updated_at, revision FROM tasks ORDER BY id"""))
        await db.commit()
        return [tuple(row) for row in result]

    async def migrate():
        return json.loads(await run_postgres_command(binary, "dbadmin-task-editorial-plain", {}))

    before = await fingerprint()
    assert await migrate() == {"status": "legacy_required"}
    assert await fingerprint() == before

    late = "Recovered late objective"
    await db.execute(text("UPDATE tasks SET objective = :source, objective_media_type = 'text/plain' WHERE id = :id"),
                     {"source": late, "id": UUID(int=6)})
    await db.execute(text("""ALTER TABLE tasks ADD CONSTRAINT synthetic_block_editorial_final_window
        CHECK (objective IS DISTINCT FROM '<p>Recovered late objective</p>') NOT VALID"""))
    await db.commit()
    before_retry = await fingerprint()
    with pytest.raises(NativePostgresError, match="23514"):
        await migrate()
    assert await fingerprint() == before_retry

    await db.execute(text("ALTER TABLE tasks DROP CONSTRAINT synthetic_block_editorial_final_window"))
    await db.commit()
    assert await migrate() == {"status": "applied", "converted": 6}
    after = await fingerprint()
    for earlier, current, source in zip(before_retry, after, [*large_sources, late], strict=True):
        body = sha256(f"<p>{source}</p>".encode()).hexdigest()
        original = sha256(source.encode()).hexdigest()
        assert current[:5] == (earlier[0], "text/html", body, original, earlier[4])
        assert current[5] is not None and current[6] == earlier[6]
    assert len({row[5] for row in after}) == 1
    assert await migrate() == {"status": "applied", "converted": 0}
    assert await fingerprint() == after


@pytest.mark.asyncio
async def test_historical_markdown_link_decisions_are_preserved(dbadmin_db):
    db = dbadmin_db
    wide_archive = (f"[unused]: https://example.test/{'a' * 800}\n" * 2600) + "\nKept body."
    assert len(wide_archive.encode()) > 2_000_000
    sources = [
        ("History kept", "text/plain"),
        ("[Service](https://pépite.example.test/café)", "text/markdown"),
        ("[Encoded authority](https://%C3%A9.example.test/)", "text/markdown"),
        ("[Old folder](document://folders/)", "text/markdown"),
        ("[Legacy authority](https://:@example.test/)", "text/markdown"),
        ("[Legacy address](mailto:///)", "text/x-markdown"),
        (wide_archive, "text/markdown"),
    ]
    expected = [
        "<p>History kept</p>",
        '<p><a href="https://xn--ppite-bsa.example.test/caf%C3%A9">Service</a></p>',
        '<p><a href="https://%C3%A9.example.test/">Encoded authority</a></p>',
        "<p><span>Old folder</span></p>",
        '<p><a href="https://:@example.test/">Legacy authority</a></p>',
        '<p><a href="mailto:///">Legacy address</a></p>',
        "<p>Kept body.</p>",
    ]
    await _seed(db, sources)
    binary = runtime_binary(RuntimeFeature.TASK_EDITORIAL_PLAIN)
    assert binary is not None
    receipt = json.loads(await run_postgres_command(binary, "dbadmin-task-editorial-plain", {}))
    assert receipt == {"status": "applied", "converted": len(sources)}
    after = await _snapshot(db)
    assert [row.objective for row in after] == expected
    assert [row.objective_legacy_source for row in after] == [source for source, _ in sources]


@pytest.mark.asyncio
async def test_contextual_editorial_migration_keeps_history_editor(dbadmin_db, monkeypatch):
    db = dbadmin_db
    source = "A renamed editorial objective"
    await _seed(db, [(source, "text/markdown")])
    editor_id = await db.scalar(text(
        "INSERT INTO users(email, hashed_password, is_active) "
        "VALUES ('synthetic-editor@example.test', 'disabled-fixture', true) RETURNING id"
    ))
    editor = await db.get(UserModel, editor_id)
    assert editor is not None
    await db.commit()
    def unexpected_native_command(*_args, **_kwargs):
        pytest.fail("the actor-free command cannot persist an acting editor")

    monkeypatch.setattr(html_migration, "run_postgres_command", unexpected_native_command)
    # Older images can still use the embedded handler. The current action
    # journal separately refuses replacing a compiled declaration with one.
    with user_identity_context(editor):
        await html_migration.convert_batch(db, _DELTA)
        assert await html_migration.complete(db, _DELTA)
    await db.commit()
    result = await db.execute(text("SELECT objective, objective_legacy_source, updated_by, deleted_at FROM tasks"))
    html, provenance, actor, archived = result.one()
    assert (html, provenance, actor) == (f"<p>{source}</p>", source, editor_id)
    assert archived is not None


@pytest.mark.asyncio
@pytest.mark.parametrize(("rejected", "media"), [
    ("![historical attachment](https://example.test/attachment.png)", "text/markdown"),
    ("[strict MIME](legacy-relative)", "text/x-markdown"),
])
async def test_unqualified_objective_keeps_the_source_and_the_obligation_open(dbadmin_db, rejected, media):
    db = dbadmin_db
    cases = [
        ("A literal objective", "text/markdown"),
        ("# Heading\n\n| Result |\n| --- |\n| **Kept** |\n\n[old label](legacy-relative)", "text/markdown"),
        ("- Historical nesting\n  - A retained child", "text/markdown"),
        (rejected, media),
    ]
    await _seed(db, cases)
    before = await _snapshot(db)
    binary = runtime_binary(RuntimeFeature.TASK_EDITORIAL_PLAIN)
    assert binary is not None
    assert json.loads(await run_postgres_command(binary, "dbadmin-task-editorial-plain", {})) == {"status": "legacy_required"}
    assert await _snapshot(db) == before

    registry = DbAdminRegistry()
    dbadmin.register_dbadmin(registry)
    assert isinstance(registry.actions[0], DbAdminNativeAction)
    deferred, = await _phase(registry, _DELTA)
    assert deferred.status == DbAdminActionStatus.DEFERRED
    latest = await _snapshot(db)
    assert latest[0].objective_legacy_source == cases[0][0]
    assert latest[1].objective_legacy_source == cases[1][0]
    assert latest[1].objective == normalize_html(convert_legacy_to_html(*cases[1])[0])
    assert "<table>" in latest[1].objective and "<span>old label</span>" in latest[1].objective
    assert latest[2].objective_legacy_source == cases[2][0]
    assert latest[2].objective == normalize_html(convert_legacy_to_html(*cases[2])[0])
    assert latest[3] == before[3]  # a refusal cannot remove an image or relax strict link validation

    await db.execute(text("UPDATE tasks SET objective = 'Reviewed reference' WHERE id = :id"), {"id": UUID(int=4)})
    await db.commit()
    applied, = await _phase(registry, SchemaTransitionSet())
    assert applied.status == DbAdminActionStatus.APPLIED
    final = await _snapshot(db)
    assert final[:3] == latest[:3]
    assert final[3].objective == "<p>Reviewed reference</p>"
