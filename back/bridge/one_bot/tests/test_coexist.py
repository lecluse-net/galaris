"""Exercise the transport with a real reverse WebSocket and disposable PostgreSQL."""
import asyncio
import hashlib
import json
from uuid import uuid4

import asyncpg
import pytest

from app.agent.models import Agent, Title
from app.connection import Connection, ConnectionParam
from app.services import ServiceModel
from bridge.one_bot import coexist
from bridge.one_bot.tests.adapter import connected_adapter
from core import settings
from core.params import runtime_settings
from core.user import UserModel


@pytest.mark.asyncio
async def test_encrypted_directory_transport_is_read_only_bound_and_replay_safe(committed_database, monkeypatch):
    engine = committed_database.kw["bind"]
    monkeypatch.setattr(coexist, "engine", engine)
    monkeypatch.setattr(runtime_settings, "MESSENGER_ENABLED_CHANNELS", '["one_bot"]')
    async with committed_database() as db:
        owner = UserModel(email="synthetic-bot@example.test", hashed_password="unused", is_active=True)
        title = Title(label="Synthetic directory", gender="X")
        service = ServiceModel(code="synthetic-qq", label="Synthetic directory", description="",
            connection_schema={"params":{"token":{"type":"password"},"login":{"type":"string"}}},
            messenger_config={"service":"one_bot","settings":{"platform":"qq"},
                              "param_map":{"user_id":"login","token":"token"}})
        db.add_all([owner, title, service])
        await db.flush()
        agent = Agent(user_id=owner.id, title_id=title.id, code="synthetic-directory",
                      first_name="Synthetic", last_name="Agent", agent_driver="internal")
        db.add(agent)
        await db.flush()
        connection = Connection(agent_id=agent.id, service_id=service.id, active=True)
        db.add(connection)
        await db.flush()
        db.add_all([ConnectionParam(connection_id=connection.id, param_name=name, param_value=value)
                    for name, value in [("token", "synthetic-token"), ("login", "700")]])
        await db.commit()
    key = coexist.cipher(settings.ENCRYPTION_MASTER_KEY)
    channel = f"onebot_reply_{uuid4().hex}"
    request = dict(nonce=uuid4().hex, reply=channel, action="get_friend_list", group=None,
                   connection=connection.id, agent=agent.id, service=service.id, platform="qq", user="700",
                   binding=hashlib.sha256(b"synthetic-token").hexdigest())
    replies = asyncio.Queue()
    pg = await asyncpg.connect(engine.url.set(drivername="postgresql").render_as_string(hide_password=False))
    try:
        await pg.add_listener(channel, lambda *args: replies.put_nowait(args[-1]))
        async with connected_adapter() as peer:
            async def send(**changes):
                payload = key.encrypt(json.dumps(request | changes).encode()).decode()
                await pg.execute("SELECT pg_notify('galaris_onebot_reads',$1)", payload)

            async with asyncio.timeout(6):
                while replies.empty():
                    await send()
                    await asyncio.sleep(.05)
            frame = replies.get_nowait()
            assert frame.startswith("0:1:") and "Synthetic Contact" not in frame
            reply = json.loads(key.decrypt(frame.split(":", 2)[2].encode()))
            assert reply["nonce"] == request["nonce"]
            assert reply["response"]["data"][0]["user_id"] == 420
            await send()
            await send(action="send_private_msg", nonce=uuid4().hex)
            await send(agent=agent.id + 1, nonce=uuid4().hex)
            await send(action="get_login_info", nonce=uuid4().hex)
            await asyncio.wait_for(replies.get(), 3)
            assert peer.actions == ["get_friend_list", "get_login_info"]
    finally:
        await pg.close()
