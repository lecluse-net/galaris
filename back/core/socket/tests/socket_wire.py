"""Exercise the native server with a real Socket.IO v4 client and synthetic PostgreSQL."""

import asyncio
from collections.abc import AsyncIterator
from contextlib import AsyncExitStack, asynccontextmanager
from hashlib import sha256
import json
import os
from pathlib import Path
import sys
import time
from typing import Any
from uuid import uuid4

import aiohttp
import asyncpg
import jwt
import socketio  # pyright: ignore[reportMissingTypeStubs]


ORIGIN = "https://socket-fixture.example.test"
AVATAR_CHANNEL = "galaris_user_avatar"
CHANGED = "user_avatar.changed"
SELF = "user_avatar.self"
CALL = "chat.call"
WELCOME = {"message": "Welcome to this server !"}
EMPTY_EVENT = {"data": {}}
VISIBLE = "FixtureRoom:visible"
DELAYED = "FixtureRoom:delayed"


async def send(process: asyncio.subprocess.Process, **request: object) -> None:
    assert process.stdin is not None
    process.stdin.write(json.dumps(request).encode() + b"\n")
    await process.stdin.drain()


async def receive(process: asyncio.subprocess.Process) -> dict[str, Any]:
    assert process.stdout is not None
    async with asyncio.timeout(5):
        response = await process.stdout.readline()
    assert response, f"Native socket fixture exited with {process.returncode}"
    return json.loads(response)


async def command(process: asyncio.subprocess.Process, name: str, **fields: object) -> dict[str, Any]:
    await send(process, command=name, **fields)
    return await receive(process)


@asynccontextmanager
async def native_server(binary: str, config: dict[str, object]) -> AsyncIterator[tuple[asyncio.subprocess.Process, str]]:
    process = await asyncio.create_subprocess_exec(binary, stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE)
    try:
        await send(process, **config)
        endpoint = (await receive(process))["endpoint"]
        yield process, f"http://{endpoint}"
    finally:
        if process.returncode is None:
            await send(process, command="stop")
        try:
            assert await asyncio.wait_for(process.wait(), 10) == 0
        finally:
            if process.returncode is None:
                process.kill()
                await process.wait()


class Client:
    def __init__(self) -> None:
        self.socket = socketio.AsyncClient(reconnection=False, handle_sigint=False)
        self.welcome: asyncio.Future[dict[str, object]] = asyncio.get_running_loop().create_future()
        self.events: asyncio.Queue[tuple[str, object]] = asyncio.Queue()
        self.disconnected: asyncio.Event = asyncio.Event()
        self.socket.on("welcome", self.greet)
        self.socket.on(CHANGED, self.changed)
        self.socket.on(SELF, self.own)
        self.socket.on("disconnect", self.close)

    def greet(self, data: dict[str, object]) -> None:
        self.welcome.set_result(data)

    def changed(self, data: object) -> None:
        self.events.put_nowait((CHANGED, data))

    def own(self, data: object) -> None:
        self.events.put_nowait((SELF, data))

    def close(self, _reason: str) -> None:
        self.disconnected.set()

    async def next_event(self, expected: str) -> None:
        assert await asyncio.wait_for(self.events.get(), 3) == (expected, EMPTY_EVENT)

    async def expect_no_event(self) -> None:
        try:
            await asyncio.wait_for(self.events.get(), 0.15)
        except TimeoutError:
            return
        raise AssertionError("Unexpected Socket.IO invalidation")

    async def call(self, operation: str, **data: object) -> object:
        return await self.socket.call(operation, data, timeout=3)

    @asynccontextmanager
    async def connect(
        self, endpoint: str, auth: dict[str, object], transports: list[str]
    ) -> AsyncIterator["Client"]:
        async with asyncio.timeout(5):
            await self.socket.connect(endpoint, headers={"Origin": ORIGIN}, auth=auth, transports=transports)
            assert await self.welcome == WELCOME
        try:
            yield self
        finally:
            async with asyncio.timeout(5):
                await self.socket.disconnect()


async def reject(endpoint: str, auth: dict[str, object]) -> None:
    client = socketio.AsyncClient(reconnection=False, handle_sigint=False)
    try:
        await client.connect(endpoint, auth=auth, transports=["websocket"], wait_timeout=2)
    except socketio.exceptions.ConnectionError:
        assert not client.connected
    else:
        raise AssertionError("A refused namespace connected anyway")
    finally:
        await client.disconnect()


async def verify_wire(endpoint: str) -> None:
    url = f"{endpoint}/socket.io/?EIO=4&transport=polling"
    async with aiohttp.ClientSession() as session:
        async with session.get(url, headers={"Origin": "https://other.example.test"}) as denied:
            assert denied.status == 400
            assert "Access-Control-Allow-Origin" not in denied.headers
        async with session.options(url, headers={
            "Origin": ORIGIN, "Access-Control-Request-Method": "POST",
            "Access-Control-Request-Headers": "content-type",
        }) as accepted:
            assert accepted.status == 200 and accepted.headers["Access-Control-Allow-Origin"] == ORIGIN
            assert accepted.headers["Access-Control-Allow-Credentials"] == "true"
            assert accepted.headers["Access-Control-Allow-Headers"] == "content-type"


def call_client() -> Client:
    client = Client()
    client.socket.on(CALL, lambda payload: client.events.put_nowait((CALL, payload)))
    return client


async def verify_chat_calls(
    db: asyncpg.Connection, server: asyncio.subprocess.Process, endpoint: str, secret: str,
    owner_id: int, owner_email: str, viewer_id: int, viewer_email: str,
) -> None:
    room, family = str(uuid4()), str(uuid4())
    call_id = "synthetic-voice-call-is-not-authority"
    await db.execute("""
        CREATE TABLE public.synthetic_call_scope (
            room uuid NOT NULL, user_id integer NOT NULL, required_privilege text NOT NULL,
            PRIMARY KEY(room,user_id)
        );
        INSERT INTO privileges(code) VALUES('CHAT_ACCESS'), ('CHAT_CALL'), ('CHAT_IMPERSONATE');
    """)
    await db.execute("""
        INSERT INTO public.synthetic_call_scope(room,user_id,required_privilege)
        VALUES($1::text::uuid,$2,'CHAT_CALL'),($1::text::uuid,$3,'CHAT_IMPERSONATE');
    """, room, owner_id, viewer_id)

    async def role(user: int, tag: str, *privileges: str) -> int:
        identity = await db.fetchval("INSERT INTO roles(code) VALUES($1) RETURNING id", f"socket-wire-{tag}")
        await db.execute("""
            INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code=ANY($2::text[]);
        """, identity, privileges)
        await db.execute("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,false)", user, identity)
        return identity

    able = await role(owner_id, "caller", "CHAT_ACCESS", "CHAT_CALL")
    weaker = await role(owner_id, "reader-without-voice-path", "CHAT_ACCESS")
    managed = await role(viewer_id, "delegate", "CHAT_ACCESS", "CHAT_IMPERSONATE")
    foreign_email = "unrelated@socket-fixture.example.test"
    foreign_id = await db.fetchval("""
        INSERT INTO users(email,hashed_password,is_active) VALUES($1,'unused',true) RETURNING id;
    """, foreign_email)
    foreign_role = await role(foreign_id, "foreign-caller", "CHAT_ACCESS", "CHAT_CALL")
    await db.execute("""
        INSERT INTO user_refresh_sessions(user_id,family_id,token_hash,expires_at)
        VALUES($1,$2,$2,now()+interval '10 minute');
    """, owner_id, family)

    def bearer(user: int, email: str, role_id: int, **extra: str) -> str:
        return jwt.encode({
            "sub": email, "user_id": user, "role_id": role_id, "exp": int(time.time()) + 600, **extra,
        }, secret, algorithm="HS256")

    owner_token = bearer(owner_id, owner_email, able, session_family=family)
    fresh_token = bearer(owner_id, owner_email, able)

    async def publish(status: str, call: str = call_id) -> None:
        assert await command(server, "chat_call_fixture", room_id=room, call_id=call, status=status) == {"queued": True}

    async def expect(client: Client, status: str, call: str = call_id) -> None:
        assert await asyncio.wait_for(client.events.get(), 3) == (CALL, {
            "data": {"room_id": room, "call_id": call, "status": status},
        })

    async with AsyncExitStack() as stack:
        async def open_socket(token: str, events: list[str] | None = None) -> Client:
            auth: dict[str, object] = {"token": token}
            if events is not None:
                auth["events"] = events
            return await stack.enter_async_context(call_client().connect(endpoint, auth, ["websocket"]))

        owner = await open_socket(owner_token, [CALL])
        legacy = await open_socket(fresh_token)
        weak = await open_socket(bearer(owner_id, owner_email, weaker), [CALL])
        unlisted = await open_socket(fresh_token, [])
        delegate = await open_socket(bearer(viewer_id, viewer_email, managed), [CALL])
        foreign = await open_socket(bearer(foreign_id, foreign_email, foreign_role), [CALL])

        # A browser may subscribe without joining. An apparent client
        # publication, however, cannot enter the owner-only event channel.
        await owner.socket.emit(CALL, {"data":{"room_id":room,"call_id":"spoofed","status":"ended"}})
        await legacy.expect_no_event()
        await publish("active")
        for eligible in (owner, legacy, delegate):
            await expect(eligible, "active")
        for denied in (weak, unlisted, foreign):
            await denied.expect_no_event()

        await db.execute("""
            DELETE FROM role_privileges WHERE role_id=$1
            AND privilege_id=(SELECT id FROM privileges WHERE code='CHAT_IMPERSONATE');
        """, managed)
        await publish("stopping")
        await expect(owner, "stopping")
        await expect(legacy, "stopping")
        await delegate.expect_no_event()

        await db.execute("UPDATE user_refresh_sessions SET revoked_at=now() WHERE family_id=$1", family)
        await publish("ended")
        await expect(legacy, "ended")
        await asyncio.wait_for(owner.disconnected.wait(), 3)
        assert owner.events.empty()

        reloaded = await open_socket(fresh_token, [CALL])
        await reloaded.expect_no_event()
        await publish("active", "next-synthetic-voice-call")
        await expect(reloaded, "active", "next-synthetic-voice-call")
        await expect(legacy, "active", "next-synthetic-voice-call")
        for denied in (weak, unlisted, delegate, foreign):
            await denied.expect_no_event()


async def exercise(binary: str, schema: Path) -> None:
    database = os.environ["POSTGRES_DB"]
    if not database.startswith("socket_wire_"):
        raise RuntimeError("The Socket.IO probe requires a disposable socket_wire_* database")
    secret = "synthetic-websocket-key-for-isolated-qualification"
    owner_email = "owner@socket-fixture.example.test"
    viewer_email = "viewer@socket-fixture.example.test"
    family = str(uuid4())
    personal_token = "synthetic-personal-api-token"
    connection = await asyncpg.connect(
        host=os.environ["POSTGRES_HOST"], port=int(os.environ.get("POSTGRES_PORT", "5432")), database=database,
        user=os.environ["POSTGRES_USER"], password=os.environ["POSTGRES_PASSWORD"], timeout=4,
    )
    try:
        await connection.execute("CREATE EXTENSION IF NOT EXISTS vector; CREATE EXTENSION IF NOT EXISTS pg_trgm;")
        await connection.execute(schema.read_text(encoding="utf-8"))
        user_ids = []
        for email in (owner_email, viewer_email):
            user_ids.append(await connection.fetchval(
                "INSERT INTO users (email, hashed_password, is_active) VALUES ($1, 'unused', true) RETURNING id", email,
            ))
        owner_id, viewer_id = user_ids
        await connection.execute(
            """INSERT INTO user_refresh_sessions (user_id, family_id, token_hash, expires_at)
               VALUES($1, $2, 'unused', now() + interval '10 minute')""", owner_id, family,
        )
        await connection.execute(
            """INSERT INTO user_tokens (user_id, token_encrypted, token_hash, enabled)
               VALUES ($1, 'unused', $2, true)""", viewer_id, sha256(personal_token.encode()).hexdigest(),
        )
        expiry = int(time.time()) + 600
        owner_token = jwt.encode({
            "sub": owner_email, "user_id": owner_id, "session_family": family, "exp": expiry,
        }, secret, algorithm="HS256")
        # A browser with a cached frontend and older email-only JWT remains compatible.
        legacy_token = jwt.encode({"sub": owner_email, "exp": expiry}, secret, algorithm="HS256")
        config: dict[str, object] = {
            "database": {
                "host": os.environ["POSTGRES_HOST"], "port": int(os.environ.get("POSTGRES_PORT", "5432")),
                "database": database, "user": os.environ["POSTGRES_USER"], "password": os.environ["POSTGRES_PASSWORD"],
                "statement_timeout_ms": 2000, "lock_timeout_ms": 1000,
            },
            "auth_key": secret, "origin": ORIGIN, "room_owner": owner_id,
        }
        async with native_server(binary, config) as (server, endpoint), AsyncExitStack() as stack:
            await verify_wire(endpoint)
            await reject(endpoint, {"token": "invalid"})
            await reject(endpoint, {"token": owner_token, "events": ["unclassified.changed"]})
            all_avatar = [CHANGED, SELF]
            owner = await stack.enter_async_context(Client().connect(
                endpoint, {"token": f" {owner_token} ", "events": all_avatar}, ["polling"],
            ))
            viewer = await stack.enter_async_context(Client().connect(
                endpoint, {"token": personal_token, "events": all_avatar}, ["polling", "websocket"],
            ))
            legacy = await stack.enter_async_context(Client().connect(endpoint, {"token": legacy_token}, ["websocket"]))
            assert owner.socket.transport() == "polling"
            assert viewer.socket.transport() == "websocket"
            assert legacy.socket.transport() == "websocket"
            assert await owner.call("room.join", room=VISIBLE) is True
            assert await viewer.call("room.join", room=VISIBLE) is False
            assert await viewer.call("room.display", room=VISIBLE) is False
            assert await owner.call("room.join", room="UnknownRoom:visible") is False
            assert await owner.call("room.display", room=VISIBLE) is True
            assert await command(server, "displayed", room=VISIBLE) == {"displayed": True}

            pending = asyncio.create_task(owner.call("room.display", room=DELAYED))
            try:
                await command(server, "authorize_started")
                assert await owner.call("room.display", room=None) is True
            finally:
                await command(server, "authorize_release")
                assert await pending is False
            assert await command(server, "displayed", room=DELAYED) == {"displayed": False}
            assert await owner.call("room.leave", room=VISIBLE) is None

            await command(server, "avatar_listener", ready=True)
            async with connection.transaction():
                await connection.execute("SELECT pg_notify($1, $2)", AVATAR_CHANNEL, str(owner_id))
                await owner.expect_no_event()
            await owner.next_event(CHANGED)
            await owner.next_event(SELF)
            await viewer.next_event(CHANGED)

            transaction = connection.transaction()
            await transaction.start()
            await connection.execute("SELECT pg_notify($1, $2)", AVATAR_CHANNEL, str(owner_id))
            await transaction.rollback()
            await owner.expect_no_event()

            # Notifications sent while LISTEN is disconnected are not retained.
            # The replacement listener must refetch views, not replay a synthetic
            # or stale owner payload.
            assert await connection.fetchval("""
                SELECT pg_terminate_backend(pid) FROM pg_stat_activity
                WHERE application_name = 'galaris-postgres-listen' AND datname = current_database()
            """) is True
            await command(server, "avatar_listener", ready=False)
            await connection.execute("SELECT pg_notify($1, $2)", AVATAR_CHANNEL, str(owner_id))
            await command(server, "avatar_listener", ready=True)
            await owner.next_event(CHANGED)
            await owner.next_event(SELF)
            await viewer.next_event(CHANGED)
            await viewer.next_event(SELF)

            assert await viewer.call("events.subscribe", events=["unknown.event"]) is False
            assert await command(server, "avatar") == {"delivered": 3}
            await owner.next_event(CHANGED)
            await owner.next_event(SELF)
            await viewer.next_event(CHANGED)
            assert legacy.events.empty() and viewer.events.empty()

            assert await viewer.call("events.subscribe", events=[]) is True
            assert await command(server, "avatar") == {"delivered": 2}
            await owner.next_event(CHANGED)
            await owner.next_event(SELF)
            assert viewer.events.empty()
            assert await viewer.call("events.subscribe", events=all_avatar) is True
            await connection.execute("UPDATE user_refresh_sessions SET revoked_at=now() WHERE family_id=$1", family)
            assert await command(server, "avatar") == {"delivered": 1}
            await viewer.next_event(CHANGED)
            await asyncio.wait_for(owner.disconnected.wait(), 3)
            assert owner.events.empty()
            assert legacy.socket.connected and legacy.events.empty()

            await connection.execute("UPDATE user_tokens SET enabled=false WHERE user_id=$1", viewer_id)
            await command(server, "check")
            await asyncio.wait_for(viewer.disconnected.wait(), 3)
            assert await command(server, "avatar") == {"delivered": 0}
            await verify_chat_calls(db=connection, server=server, endpoint=endpoint, secret=secret,
                                    owner_id=owner_id, owner_email=owner_email, viewer_id=viewer_id,
                                    viewer_email=viewer_email)
    finally:
        await connection.close()


if __name__ == "__main__":
    asyncio.run(exercise(sys.argv[1], Path(sys.argv[2])))
    print("Socket.IO authentication, subscriptions, rooms, revocation and typed call delivery passed.")
