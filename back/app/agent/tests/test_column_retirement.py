"""A populated legacy Agent schema survives real DbAdmin contraction and retry."""

import json
from dataclasses import replace

import pytest
from sqlalchemy import select, text

from app.agent import html_migration
from app.agent.dbadmin import register_dbadmin
from app.agent.defaults import default_agent_dataset
from app.agent.models import Agent, AgentGroup, AgentTeam, Title
from bridge.hermes.dbadmin import register_dbadmin as register_hermes
from bridge.hermes.models import HermesAgentConfig
from core import settings
from core.database import run_postgres_command
from core.dbadmin import (
    DbAdminAction, DbAdminPhase, DbAdminRegistry, DbAdminVerdict,
    orchestrator, reconcile_dataset,
)
from core.dbadmin.registry import DbAdminNativeAction
from core.dbadmin.actions import validate_open_actions
from core.dbadmin.contracts import DbAdminFatalError
from core.dbadmin.models import DbAdminActionRecord
from core.native_runtime import RuntimeFeature, runtime_binary
from core.params import Param, Params
from core.user import UserModel
from core.util import convert_legacy_to_html, decrypt_mapping_values, get_encryption_service


_LEGACY_JOB = "\n\n".join((
    "**Retained duties** and [Synthetic guide](https://%C3%A9.example.test/café)",
    "> " * 21 + "Truncated quotation text",
    "\n".join(f"{'  ' * level}- Nested duty {level}" for level in range(12)),
))
_TABBED_QUOTATION = ">\t" * 17 + "- First item\r\n" + "> " * 17 + "- Second item\r\n\r\nOutside marker"


async def _legacy_agents(session):
    manager = UserModel(email="synthetic-agent-upgrade@example.test", hashed_password="unused", is_active=True)
    title = Title(label="Synthetic upgrade", gender="X")
    team = AgentGroup(name="Synthetic retained team")
    session.add_all([manager, title, team])
    await session.flush()
    agents = [Agent(user_id=manager.id, title_id=title.id, code=f"synthetic-upgrade-{index}",
                    first_name="Synthetic", last_name=str(index), agent_driver="hermes") for index in range(2)]
    session.add_all(agents)
    await session.flush()
    current, archived = agents
    archived.soft_delete()
    session.add(HermesAgentConfig(agent_id=current.id, url="http://newer.example.test/v1", model="newer-model"))
    await session.flush()
    await session.execute(text("""
        ALTER TABLE agents
        ADD COLUMN group_id integer REFERENCES agent_groups(id),
        ADD COLUMN initialization_key varchar(50) UNIQUE,
        ADD COLUMN profile_media_type varchar(40) DEFAULT 'text/markdown',
        ADD COLUMN profile_legacy_source jsonb,
        ADD COLUMN hermes_url text, ADD COLUMN hermes_api_key text,
        ADD COLUMN hermes_model text DEFAULT 'hermes-agent',
        ADD COLUMN hermes_use_galaris_llm boolean DEFAULT true,
        ADD COLUMN hermes_api_port integer, ADD COLUMN hermes_dashboard_enabled boolean DEFAULT false,
        ADD COLUMN hermes_dashboard_port integer, ADD COLUMN hermes_dashboard_username text,
        ADD COLUMN hermes_dashboard_password_hash text, ADD COLUMN hermes_config text,
        ADD COLUMN hermes_compose text, ADD COLUMN hermes_mcp_token text,
        ADD COLUMN hermes_data_env jsonb DEFAULT '{}'::jsonb
    """))
    await session.execute(text("""
        UPDATE agents SET group_id = :team, hermes_url = 'http://old.example.test/v1',
            hermes_api_key = 'synthetic-old-api-key', hermes_mcp_token = 'synthetic-old-mcp-token',
            hermes_data_env = '{"SYNTHETIC_FLAG":"retained"}'::jsonb
        WHERE id IN (:current, :archived)
    """), {"team": team.id, "current": current.id, "archived": archived.id})
    await session.execute(text("""
        UPDATE public.agents SET personality = 'Current profile', profile_media_type = NULL
        WHERE id = :id
    """), {"id": current.id})
    await session.execute(text("""
        UPDATE agents SET initialization_key = 'galaris', personality = '# Retained personality',
            job_description = :job_description,
            profile_media_type = 'text/markdown',
            hermes_use_galaris_llm = false,
            profile_legacy_source = '{"personality":"obsolete backup"}'::jsonb WHERE id = :id
    """), {"id": archived.id, "job_description": _LEGACY_JOB})
    # These synthetic raw sources precede their first team import; a fresh
    # template's empty-schema completion must not stand in for that history.
    await session.execute(text("DELETE FROM dbadmin_actions WHERE key='app.agent.team_memberships'"))
    await session.commit()
    return current.id, archived.id, team.id


async def _editorial_snapshot(session, archived):
    return (await session.execute(text("""
        SELECT personality, job_description, profile_media_type, profile_legacy_source,
               updated_at, updated_by, deleted_at, deleted_by
        FROM public.agents WHERE id = :id
    """), {"id": archived})).one()


@pytest.mark.asyncio
@pytest.mark.parametrize("failure_key", [None, "staged", "invalid_profile", "app.agent.editorial_html", "app.agent.galaris_identity", "bridge.hermes.retire_agent_columns"])
async def test_real_upgrade_preserves_teams_hermes_and_deleted_assistant_identity(committed_database, monkeypatch, failure_key):
    engine = committed_database.kw["bind"]
    monkeypatch.setattr(settings, "POSTGRES_DB", engine.url.database)
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)

    async def no_delegated_phase(*_args):
        pytest.fail("The Rust coordinator must execute compiled actions and only delegate individual Python effects")

    monkeypatch.setattr(orchestrator, "run_actions", no_delegated_phase)
    invalid_hermes = None
    native_editorial = failure_key in {None, "app.agent.editorial_html"}
    if native_editorial:
        assert runtime_binary(RuntimeFeature.AGENT_EDITORIAL_HTML) is not None

        def unexpected_historical_renderer(*_args, **_kwargs):
            pytest.fail("a supported Agent editorial page called the Python renderer")

        monkeypatch.setattr(html_migration, "convert_legacy_to_html", unexpected_historical_renderer)

    async with committed_database() as session:
        current, archived, team = await _legacy_agents(session)
        if failure_key == "invalid_profile":
            await session.execute(text("UPDATE agents SET personality=:source WHERE id=:id"),
                {"source": "![Synthetic portrait](https://example.test/synthetic.png)", "id": archived})
            await session.commit()
        if failure_key == "app.agent.editorial_html":
            session.add(DbAdminActionRecord(
                key=failure_key, phase="after_expand", status="failed",
                checksum="html-profile-1-preserve-source",
            ))
            await session.commit()
        if failure_key == "bridge.hermes.retire_agent_columns":
            session.add(DbAdminActionRecord(key=failure_key, phase="after_expand", status="failed",
                checksum="preserve-bridge-config-before-agent-column-removal"))
            owner = await session.get(Agent, current)
            malformed = Agent(user_id=owner.user_id, title_id=owner.title_id,
                code="synthetic-invalid-hermes-source", first_name="Synthetic", last_name="Malformed")
            session.add(malformed)
            await session.flush()
            invalid_hermes = malformed.id
            assert invalid_hermes > archived  # The real action attempts the valid archived row first.
            await session.execute(text("""
                UPDATE public.agents SET hermes_data_env = '{"INVALID":["synthetic-private-value"]}'::jsonb
                WHERE id = :id
            """), {"id": invalid_hermes})
            await session.commit()
        editorial_before = await _editorial_snapshot(session, archived)
        current_editorial_before = await _editorial_snapshot(session, current)
    declared = DbAdminRegistry()
    register_dbadmin(declared)
    register_hermes(declared)
    registry = DbAdminRegistry()
    for action in declared.actions:
        if action.key in {"app.agent.team_memberships", "app.agent.prepare_profile_retirement", "app.agent.editorial_html", "app.agent.galaris_identity", "bridge.hermes.retire_agent_columns"}:
            if action.key in {"app.agent.prepare_profile_retirement", "app.agent.editorial_html"}:
                assert isinstance(action, DbAdminNativeAction)
            registry.register_action(action)
    new_profile = None
    if failure_key == "staged":
        released = False
        async def ready(*_args):
            return released
        async def prepare(*_args):
            pass
        registry.register_action(DbAdminAction(key="test.agent.defer_contract", phase=DbAdminPhase.AFTER_EXPAND,
            checksum="synthetic", predicate=lambda _: True, handler=prepare, postcondition=ready, required=False))
        staged = await orchestrator.synchronize_database(target_registry=registry)
        assert staged.exit_code == 1 and staged.verdict is DbAdminVerdict.DEGRADED
        async with committed_database() as session:
            prepared = await session.get(DbAdminActionRecord, "app.agent.prepare_profile_retirement")
            assert prepared is not None and prepared.phase == "before_expand"
            assert prepared.status == "applied"
            owner = await session.get(Agent, current)
            profile = Agent(user_id=owner.user_id, title_id=owner.title_id, code="synthetic-staged-new-profile",
                first_name="Synthetic", last_name="Staged", personality="<p>New HTML stays HTML.</p>")
            session.add(profile)
            await session.flush()
            new_profile = profile.id
            assert await session.scalar(text("SELECT profile_media_type FROM agents WHERE id=:id"),
                                        {"id": new_profile}) == "text/html"
            await session.execute(text("DELETE FROM agent_teams WHERE agent_id=:id AND team_id=:team"),
                                  {"id": current, "team": team})
            await session.commit()
        released = True
    elif failure_key:
        if failure_key == "app.agent.galaris_identity":
            # The native handler runs on its own SQLx transaction. Hold the
            # destination row to inject a real PostgreSQL write failure.
            async with committed_database.begin() as blocker:
                exists = await blocker.scalar(select(Param.name).where(
                    Param.name == Params.GALARIS_AGENT_ID,
                ).with_for_update())
                assert exists == Params.GALARIS_AGENT_ID
                with monkeypatch.context() as scoped:
                    scoped.setattr(settings, "DB_LOCK_TIMEOUT_MS", 200)
                    result = await orchestrator.synchronize_database(target_registry=registry)
            assert any(issue.object_name == failure_key and "55P03" in issue.message for issue in result.issues)
        elif failure_key == "app.agent.editorial_html":
            async def block_editorial_write(session, _transitions):
                # Inject after Atlas expansion, before the next compiled action.
                await session.execute(text("""
                    ALTER TABLE public.agents ADD CONSTRAINT synthetic_block_agent_editorial_page
                    CHECK (personality IS DISTINCT FROM '<h1>Retained personality</h1>') NOT VALID
                """))

            async def check_editorial_block(session, _transitions):
                return bool(await session.scalar(text("""
                    SELECT EXISTS(SELECT 1 FROM pg_constraint
                      WHERE conrelid='public.agents'::regclass
                        AND conname='synthetic_block_agent_editorial_page')
                """)))

            interrupted = DbAdminRegistry()
            for entry in registry.actions:
                interrupted.register_action(entry)
            interrupted.register_action(DbAdminAction(
                key="app.agent.earlier_test_editorial_block", phase=DbAdminPhase.AFTER_EXPAND,
                checksum="synthetic", predicate=lambda _: True, handler=block_editorial_write,
                postcondition=check_editorial_block,
            ))
            result = await orchestrator.synchronize_database(target_registry=interrupted)
            assert any(issue.object_name == failure_key and "23514" in issue.message for issue in result.issues)
        elif failure_key == "bridge.hermes.retire_agent_columns":
            result = await orchestrator.synchronize_database(target_registry=registry)
            issue = next(issue for issue in result.issues if issue.object_name == failure_key)
            assert "unsupported Hermes environment value type" in issue.message
            assert "synthetic-private-value" not in issue.message
            async with committed_database.begin() as session:
                assert await session.get(HermesAgentConfig, archived) is None
                await session.execute(text("""
                    UPDATE public.agents SET hermes_data_env = 'null'::jsonb WHERE id = :id
                """), {"id": invalid_hermes})
        else:
            interrupted = DbAdminRegistry()
            for action in registry.actions:
                if action.key == failure_key:
                    assert isinstance(action, DbAdminAction)
                    original = action.handler

                    async def fail_after_transfer(session, delta):
                        await original(session, delta)
                        raise RuntimeError("Synthetic interruption before transfer commit")

                    action = replace(action, handler=fail_after_transfer)
                interrupted.register_action(action)
            result = await orchestrator.synchronize_database(target_registry=interrupted)
        assert result.verdict is not DbAdminVerdict.CONVERGED
        if failure_key == "invalid_profile":
            message = next(issue.message for issue in result.issues if issue.object_name == "app.agent.editorial_html")
            assert "original fields retained for review" in message
            assert "Synthetic portrait" not in message
        async with committed_database() as session:
            assert await session.scalar(text("""
                SELECT count(*) FROM information_schema.columns
                WHERE table_schema = 'public' AND table_name = 'agents'
                    AND column_name IN ('group_id', 'initialization_key', 'profile_media_type', 'hermes_url')
            """)) == 4
        if failure_key == "app.agent.editorial_html":
            # A failed forward conversion must survive an attempted return to
            # the old declaration, then remain resumable by the current code.
            previous = DbAdminRegistry()
            previous.register_action(DbAdminAction(
                key=failure_key, phase=DbAdminPhase.AFTER_EXPAND,
                checksum="html-profile-1-preserve-source", predicate=html_migration.needs_conversion,
                handler=html_migration.convert_batch, postcondition=html_migration.complete,
            ))
            with pytest.raises(DbAdminFatalError, match="must use its compiled declaration"):
                await validate_open_actions(previous)
            async with committed_database() as session:
                opened = await session.get(DbAdminActionRecord, failure_key)
                assert opened is not None and opened.status == "failed"
                assert opened.checksum == "html-profile-retire-format-and-source"
                assert await _editorial_snapshot(session, archived) == editorial_before
                assert await _editorial_snapshot(session, current) == current_editorial_before
                await session.execute(text("ALTER TABLE public.agents DROP CONSTRAINT synthetic_block_agent_editorial_page"))
                await session.commit()
        if failure_key == "invalid_profile":
            async with committed_database() as session:
                await session.execute(text("UPDATE agents SET personality='# Retained personality' WHERE id=:id"), {"id": archived})
                await session.commit()
    for attempt in range(2):
        result = await orchestrator.synchronize_database(target_registry=registry)
        assert result.verdict is DbAdminVerdict.CONVERGED
        if failure_key is None and attempt == 0:
            ordered = [action.key for action in result.action_results if action.phase is DbAdminPhase.AFTER_EXPAND]
            assert ordered == sorted(ordered)
            assert {"app.agent.galaris_identity", "bridge.hermes.retire_agent_columns"} <= set(ordered)
        if attempt == 1 and failure_key != "staged":
            assert not result.action_results
    async with committed_database() as session:
        memberships = set((await session.execute(select(AgentTeam.agent_id, AgentTeam.team_id))).tuples())
        assert (archived, team) in memberships
        assert ((current, team) in memberships) is (failure_key != "staged")
        assert await session.scalar(select(Param.value).where(Param.name == Params.GALARIS_AGENT_ID)) == str(archived)
        profile = await session.get(Agent, archived, execution_options={"include_historized": True})
        assert profile.deleted_at is not None
        assert "<h1>Retained personality</h1>" in profile.personality
        assert "<strong>Retained duties</strong>" in profile.job_description
        assert profile.job_description == convert_legacy_to_html(_LEGACY_JOB, "text/markdown")[0]
        assert '<a href="https://%C3%A9.example.test/caf%C3%A9">Synthetic guide</a>' in profile.job_description
        assert "Nested duty 8" in profile.job_description
        assert "Nested duty 9" not in profile.job_description
        assert "Truncated quotation text" not in profile.job_description
        assert (profile.updated_at, profile.updated_by, profile.deleted_at, profile.deleted_by) == editorial_before[4:]
        current_profile = await session.get(Agent, current)
        assert current_profile.personality == "<p>Current profile</p>"
        assert current_profile.job_description is None
        if new_profile is not None:
            assert (await session.get(Agent, new_profile)).personality == "<p>New HTML stays HTML.</p>"
        assert (await session.get(HermesAgentConfig, current)).url == "http://newer.example.test/v1"
        copied = await session.get(HermesAgentConfig, archived)
        assert copied.url == "http://old.example.test/v1"
        assert copied.use_galaris_llm is False
        assert get_encryption_service().decrypt(copied.api_key) == "synthetic-old-api-key"
        assert get_encryption_service().decrypt(copied.mcp_token) == "synthetic-old-mcp-token"
        assert decrypt_mapping_values(copied.data_env) == {"SYNTHETIC_FLAG": "retained"}
        if invalid_hermes is not None:
            assert await session.get(HermesAgentConfig, invalid_hermes) is None
        assert await session.scalar(text("""
            SELECT count(*) FROM information_schema.columns
            WHERE table_schema = 'public' AND table_name = 'agents'
                AND (column_name LIKE 'hermes_%' OR column_name IN
                    ('group_id', 'initialization_key', 'profile_media_type', 'profile_legacy_source'))
        """)) == 0
        # Even the archived, renamed initial assistant suppresses future proposals.
        assert (await reconcile_dataset(session, default_agent_dataset())).inserted == 0


@pytest.mark.asyncio
@pytest.mark.parametrize("source", ["[Legacy authority](https://:@example.test/)", _TABBED_QUOTATION],
                         ids=["uri", "tabbed-quotation"])
async def test_agent_editorial_preserves_historical_quotations_and_uris(
    committed_database, monkeypatch, source,
):
    engine = committed_database.kw["bind"]
    monkeypatch.setattr(settings, "POSTGRES_DB", engine.url.database)
    binary = runtime_binary(RuntimeFeature.AGENT_EDITORIAL_HTML)
    assert binary is not None
    async with committed_database() as session:
        current, archived, _ = await _legacy_agents(session)
        await session.execute(text("""
            UPDATE public.agents SET personality = :source, profile_media_type = ''
            WHERE id = :id
        """), {"id": archived, "source": source})
        await session.commit()
        baseline = [await _editorial_snapshot(session, agent) for agent in (current, archived)]
        await session.commit()

        receipt = json.loads(await run_postgres_command(binary, "dbadmin-agent-editorial-html", {}))
        assert receipt == {"status": "applied", "converted": 2}
        current_profile, archived_profile = [await _editorial_snapshot(session, agent) for agent in (current, archived)]
        assert current_profile[:3] == ("<p>Current profile</p>", None, "text/html")
        assert archived_profile[0] == convert_legacy_to_html(source, "text/markdown")[0]
        assert archived_profile[2] == "text/html"
        assert current_profile[3:] == baseline[0][3:] and archived_profile[3:] == baseline[1][3:]
