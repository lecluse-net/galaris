"""Use the existing Console file service for an explicitly attached Task input."""

import asyncio
import json
from contextlib import asynccontextmanager
from uuid import uuid4

import asyncssh
import pytest
from aiohttp import web
from sqlalchemy import select, update

from app import file_share
from app.agent.models import Agent, Title
from app.connection import Connection
from app.harness import rust_driver
from app.harness.tests.test_rust_task_attachment_delivery import _journal_records, _run_task
from app.llm import LlmProfile
from app.llm.provider_models import LLM, LLMProvider
from app.services import ServiceModel, sync_integrated_service_connections
from app.skill import skill_service
from app.task.models import Task, TaskStatus
from core.database import get_db_session
from core.user import UserModel
from core.util import get_encryption_service
from tests import conftest as inference_fixtures


responses_sse = inference_fixtures.responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize("availability", ["active", "revoked_after_read", "inactive"])
async def test_native_task_console_attachment_owns_the_pinned_read_transport(
    inference_db, monkeypatch, tmp_path, unused_tcp_port, responses_sse, availability,
):
    db = inference_db
    title = Title(label="Synthetic user", gender="F")
    owner = UserModel(email=f"console-{uuid4().hex}@example.test", hashed_password="unused")
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic ticket reader", catalog_code="openai-api")
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    encryption = get_encryption_service()
    provider.api_key = encryption.encrypt("synthetic-provider-key")
    provider.is_active = True
    model = LLM(provider=provider, code=f"console-{uuid4().hex}", llm_name="gpt-5.4",
                label="Synthetic text reader", context_length=32_768)
    db.add_all([owner, title, model])
    await db.flush()
    profile = LlmProfile(label="Synthetic Console profile", text_standard_llm_id=model.id)
    db.add(profile)
    await db.flush()
    agent = Agent(code=f"console-{uuid4().hex}", first_name="Synthetic", last_name="Worker",
                  user_id=owner.id, title_id=title.id, profile_id=profile.id,
                  agent_driver=rust_driver.RUST_HARNESS.code)
    db.add(agent)
    await db.flush()
    await sync_integrated_service_connections(agent.id)
    skill = await skill_service.get_by_code("galaris")
    await skill_service.set_agent_authorization(skill.id, agent.id, "disabled")
    console = await db.scalar(select(ServiceModel).where(ServiceModel.code == "console"))
    assert console is not None
    connection = await db.scalar(select(Connection).where(
        Connection.service_id == console.id, Connection.agent_id == agent.id,
    ))
    active = availability != "inactive"
    if connection is None:
        connection = Connection(service_id=console.id, agent_id=agent.id, active=active)
        db.add(connection)
    else:
        connection.active = active
    await db.flush()

    marker = f"Synthetic Console input {uuid4().hex}"
    home = tmp_path / "home" / "synthetic"
    home.mkdir(parents=True)
    (home / "input.txt").write_text(marker, encoding="utf-8")
    uri = "console://input.txt"
    host_key = asyncssh.generate_private_key("ssh-ed25519")
    user_key = asyncssh.generate_private_key("ssh-ed25519")
    client_public = user_key.export_public_key()
    opens: list[int] = []
    probes: list[str] = []
    closed = asyncio.Event()
    home_probe = 'printf \'%s\' "$HOME"'

    class SyntheticConsole(asyncssh.SSHServer):
        def connection_made(self, conn):
            opens.append(1)

        def connection_lost(self, exc):
            closed.set()

        def public_key_auth_supported(self):
            return True

        def validate_public_key(self, username, key):
            return username == "synthetic-reader" and key.export_public_key() == client_public

    async def fixed_home_probe(process):
        probes.append(process.command or "")
        # This fixture never invokes a shell; only the existing fixed home
        # lookup is allowed. All operations on actual bytes use SFTP.
        if process.command == home_probe:
            process.stdout.write("/home/synthetic")
            process.exit(0)
        else:
            process.exit(1)

    server = await asyncssh.create_server(
        SyntheticConsole, "127.0.0.1", 0, server_host_keys=[host_key],
        process_factory=fixed_home_probe,
        sftp_factory=lambda channel: asyncssh.SFTPServer(channel, chroot=str(tmp_path)),
    )
    try:
        console.global_params = {name: {"value": value, "forced": True} for name, value in {
            "host": "127.0.0.1", "port": str(server.get_port()), "username": "synthetic-reader",
            "private_key": encryption.encrypt(user_key.export_private_key().decode()),
            "known_host_key": encryption.encrypt(host_key.export_public_key().decode()),
        }.items()}
        key = connection.id
        task = Task(label="Synthetic read-only Console input", objective="<p>Read the supplied attachment.</p>",
                    status=TaskStatus.DISPATCH, forced_route="EXEC", forced_effort="standard",
                    agent=agent, requester_user_id=owner.id, data={"resource_uris": [uri]})
        db.add(task)
        await db.commit()
        bodies = []
        prepare = file_share.prepared_resource

        @asynccontextmanager
        async def revoke_after_read(ctx, reference, **kwargs):
            async with prepare(ctx, reference, **kwargs) as result:
                if availability == "revoked_after_read" and reference == uri:
                    async with get_db_session() as writer:
                        await writer.execute(update(Connection).where(Connection.id == key).values(active=False))
                yield result

        monkeypatch.setattr(file_share, "prepared_resource", revoke_after_read)

        async def model_reply(incoming):
            body = await incoming.json()
            bodies.append(body)
            assert incoming.headers["Authorization"] == "Bearer synthetic-provider-key"
            if active:
                await closed.wait()
            item = {"id": "answer", "type": "message", "role": "assistant", "status": "completed",
                    "content": [{"type": "output_text", "annotations": [], "text": "Result checked."}]}
            return web.Response(text=responses_sse({
                "id": "synthetic-response", "object": "response", "created_at": 1,
                "status": "completed", "model": body["model"], "output": [item],
                "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
            }), content_type="text/event-stream")

        http = web.Application()
        http.router.add_post("/v1/responses", model_reply)
        runner = web.AppRunner(http, handler_cancellation=True)
        await runner.setup()
        try:
            await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
            async with asyncio.timeout(30):
                await _run_task(task.id)
            await db.refresh(task)
            assert task.status == TaskStatus.SUCCESS, task.feedback
        finally:
            await runner.cleanup()
        [body] = bodies
        physical = json.dumps(body)
        assert uri in physical
        assert (marker in physical) is (availability == "active")
        assert ("resource unavailable or access denied" in physical) is (availability != "active")
        assert opens == ([1] if active else []) and probes == ([home_probe] if active else [])
        assert sorted(path.name for path in home.iterdir()) == ["input.txt"]
        durable = await _journal_records(db, task.id)
        assert uri in durable and marker not in durable
    finally:
        server.close()
        await server.wait_closed()
