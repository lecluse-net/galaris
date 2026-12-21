"""Use the reference Socket.IO client against the real Rust server and journal."""

import asyncio
import os
from uuid import uuid4

import aiohttp
import asyncpg
import socketio

BACKEND = "http://backend:8000"
ORIGIN = "https://app.example.com"
OUTSIDER = "realtime-outsider@example.com"
OUTSIDER_PASSWORD = "Synthetic!Realtime83"
EVENTS = ["chat.message", "chat.personal_message", "chat.activity", "chat.scope_changed"]
LLM_INVALIDATION = "llm_call.invalidate"


async def main():
    async with aiohttp.ClientSession(cookie_jar=aiohttp.DummyCookieJar()) as http:
        db = await asyncpg.connect(
            host=os.environ["POSTGRES_HOST"],
            database="rust_test",
            user=os.environ["POSTGRES_USER"],
            password=os.environ["POSTGRES_PASSWORD"],
        )
        clients = []

        async def request(method, path, status, *, token=None, body=None, cookie=None):
            headers = {"Authorization": f"Bearer {token}"} if token else {}
            if cookie:
                headers["Cookie"] = f"galaris_refresh={cookie}"
            async with http.request(method, BACKEND + "/api" + path, headers=headers, json=body) as response:
                assert response.status == status, (method, path, response.status, await response.text())
                if status == 204:
                    return None, None
                refresh = response.cookies.get("galaris_refresh")
                return await response.json(), refresh.value if refresh else None

        async def login(email, password):
            result, cookie = await request(
                "POST", "/auth/login-json", 200, body={"email": email, "password": password},
            )
            assert cookie
            return result["access_token"], cookie

        async def connect(token, transport, events=EVENTS, *, invalidations=None):
            connected = socketio.AsyncClient(reconnection=False, http_session=http)
            clients.append(connected)
            messages = asyncio.Queue()
            activity = asyncio.Queue()
            disconnected = asyncio.Event()

            async def received(message):
                await messages.put(message["data"])

            async def on_disconnect(*_args):
                disconnected.set()

            async def progress(message):
                await activity.put(message["data"])

            connected.on("chat.message", received)
            connected.on("chat.personal_message", received)
            connected.on("chat.activity", progress)
            connected.on("disconnect", on_disconnect)
            if invalidations is not None:
                async def invalidate(message):
                    await invalidations.put(message)

                connected.on(LLM_INVALIDATION, invalidate)
            await connected.connect(
                BACKEND, auth={"token": token, "events": events},
                headers={"Origin": ORIGIN},
                transports=[transport] if isinstance(transport, str) else transport, wait_timeout=4,
            )
            return connected, messages, activity, disconnected

        async def verify_relay_reconnect(token):
            transports = ["polling", "websocket"]
            original, _, _, disconnected = await connect(token, transports, ["chat.activity"])
            original_id = original.sid
            assert original.transport() == "websocket"
            # The Rust relay multiplexes channels on one connection. PostgreSQL
            # exposes only its last LISTEN, which varies with registration order.
            listeners = await db.fetch(
                "SELECT pid FROM pg_stat_activity WHERE datname=current_database() "
                "AND pid<>pg_backend_pid() AND state='idle' AND query LIKE 'LISTEN %'",
            )
            assert len(listeners) == 1
            assert await db.fetchval("SELECT pg_terminate_backend($1)", listeners[0]["pid"])
            await asyncio.wait_for(disconnected.wait(), 8)
            # The frontend checks its existing session, then reconnects once.
            await request("GET", "/auth/me", 200, token=token)
            recovered, _, _, _ = await connect(token, transports, ["chat.activity"])
            assert recovered.sid != original_id and recovered.transport() == "websocket"
            assert await recovered.call("events.subscribe", {"events": ["chat.activity"]}, timeout=4) is True
            await recovered.disconnect()

        async def reject(auth):
            client = socketio.AsyncClient(reconnection=False, http_session=http)
            clients.append(client)
            try:
                await client.connect(BACKEND, auth=auth, transports=["websocket"], wait_timeout=4)
            except socketio.exceptions.ConnectionError:
                return
            raise AssertionError("An unauthenticated or malformed handshake was accepted")

        async def no_message(queue):
            try:
                await asyncio.wait_for(queue.get(), 0.45)
            except TimeoutError:
                return
            raise AssertionError("Received an event outside the authorized audience")

        async def verify_llm_invalidations(admin, viewer, viewer_id, role, owner, agent, work):
            allowed = asyncio.Queue()
            scoped = asyncio.Queue()
            not_subscribed = asyncio.Queue()
            await connect(admin, "websocket", [LLM_INVALIDATION], invalidations=allowed)
            await connect(viewer, "polling", [LLM_INVALIDATION], invalidations=scoped)
            await connect(admin, "polling", [], invalidations=not_subscribed)

            async def publish(call, *, extra=False):
                await db.execute(
                    "SELECT pg_notify('galaris_realtime', json_build_object('name',$1::text,'room',NULL,"
                    "'data', CASE WHEN $3::boolean THEN json_build_object('id',$2::text,'prompt','synthetic')"
                    " ELSE json_build_object('id',$2::text) END)::text)",
                    LLM_INVALIDATION, str(call), extra,
                )

            async def insert_call(attempt=None):
                return await db.fetchval(
                    "INSERT INTO llm_calls(id,work_id,inference_attempt_id,provider_name,requested_model,"
                    "effective_model,status,stream,request_messages,prompt,system_prompt,response_text,reasoning,"
                    "tool_calls,usage,input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,"
                    "reasoning_tokens,duration,started_at,created_at,updated_at) "
                    "VALUES(gen_random_uuid(),$1,$2,'Fixture','test','test','running',true,'[]',"
                    "'Synthetic prompt','Synthetic system','Synthetic output','Synthetic reasoning',"
                    "'[]','{}',0,0,0,0,0,0,0,now(),now(),now()) RETURNING id",
                    work, attempt,
                )

            async def received(queue):
                assert await asyncio.wait_for(queue.get(), 8) == {"data": {}}

            async with db.transaction():
                call = await insert_call()
                await publish(call)
            await received(allowed)
            await asyncio.gather(no_message(scoped), no_message(not_subscribed))

            # A rolled back notice and malformed or private records never reach
            # any browser, even a user with global management access.
            tx = db.transaction()
            await tx.start()
            await publish(call)
            await tx.rollback()
            await publish(call, extra=True)
            attempt = await db.fetchval(
                "WITH private AS (INSERT INTO llm_inferences(id,request,status,generation,event_sequence,created_at) "
                "VALUES(gen_random_uuid(),'{\"private_document_summary\":true}','completed',1,0,now()) RETURNING id) "
                "INSERT INTO llm_inference_attempts(id,inference_id,number,status) "
                "SELECT gen_random_uuid(),id,1,'completed' FROM private RETURNING id",
            )
            internal_call = await insert_call(attempt)
            await publish(internal_call)
            await no_message(allowed)

            # The same subscriber can gain and lose the effective Work scope
            # and the LLM privilege without reconnecting.
            await db.execute("UPDATE agents SET user_id=$1 WHERE id=$2", viewer_id, agent)
            await publish(call)
            await asyncio.gather(received(allowed), received(scoped))
            await db.execute("UPDATE agents SET user_id=$1 WHERE id=$2", owner, agent)
            await publish(call)
            await received(allowed)
            await no_message(scoped)
            await db.execute("UPDATE agents SET user_id=$1 WHERE id=$2", viewer_id, agent)
            await db.execute(
                "DELETE FROM role_privileges WHERE role_id=$1 AND privilege_id="
                "(SELECT id FROM privileges WHERE code='LLM_CALL_ACCESS')", role,
            )
            async with db.transaction():
                await db.execute("UPDATE llm_calls SET status='completed' WHERE id=$1", call)
                await publish(call)
            await received(allowed)
            await asyncio.gather(no_message(scoped), no_message(not_subscribed))
            await db.execute("UPDATE agents SET user_id=$1 WHERE id=$2", owner, agent)
            print("LLM call invalidations stayed empty and followed live privileges and Work ownership.")

        async def membership(client, kind, value, allowed=True, event="room.join"):
            result = await client.call(event, {"room": f"{kind}:{value}"}, timeout=4)
            assert result is allowed, (event, kind, result, allowed)

        async def verify_work_room_pagination(client, owner, agent):
            # The activity panel retains nonterminal Work from every loaded
            # page, including its initial page plus more than 128 results.
            works = await db.fetch(
                "INSERT INTO work(id,label,ai,cost,agent_id,requester_user_id) "
                "SELECT gen_random_uuid(),'Synthetic active Work ' || n,false,0,$1,$2 "
                "FROM generate_series(1,130) n RETURNING id", agent, owner,
            )
            assert len(works) == 130
            for work in works:
                await membership(client, "WorkRunRoom", work["id"])
            await membership(client, "WorkRunRoom", works[0]["id"])

        try:
            polling = BACKEND + "/socket.io/?EIO=4&transport=polling"
            preflight = {
                "Origin": ORIGIN,
                "Access-Control-Request-Method": "POST",
                "Access-Control-Request-Headers": "content-type",
            }
            async with http.options(polling, headers=preflight) as response:
                assert response.status == 200
                assert response.headers["Access-Control-Allow-Origin"] == ORIGIN
                assert response.headers["Access-Control-Allow-Credentials"] == "true"
                assert set(response.headers["Access-Control-Allow-Methods"].split(", ")) == {"OPTIONS", "GET", "POST"}
                assert response.headers["Access-Control-Allow-Headers"] == "content-type"
            async with http.options(polling, headers={**preflight, "Origin": "https://unrelated.example.com"}) as response:
                assert response.status == 400 and "Access-Control-Allow-Origin" not in response.headers
            async with http.get(
                BACKEND + "/socket.io/", params={"EIO": 4, "transport": "polling"},
                headers={"Origin": "https://unrelated.example.com"},
            ) as response:
                assert response.status == 400
            await reject({})
            await reject({"token": "synthetic-invalid-token"})

            admin, admin_cookie = await login("admin@example.com", "Synthetic!Admin42")
            profile, _ = await request("GET", "/auth/me", 200, token=admin)
            user = profile["id"]
            await reject({"token": admin, "events": ["unregistered.update"]})
            await verify_relay_reconnect(admin)

            role = await db.fetchval("INSERT INTO roles(code) VALUES('realtime-fixture-reader') RETURNING id")
            await db.execute(
                "INSERT INTO role_privileges (role_id,privilege_id) SELECT $1,id FROM privileges "
                "WHERE code IN ('CHAT_ACCESS','DOCUMENT_ACCESS','WORK_ACCESS','DREAM_ACCESS','LLM_CALL_ACCESS')",
                role,
            )
            outsider, _ = await request(
                "POST", "/auth/users", 201, token=admin,
                body={"email": OUTSIDER, "password": OUTSIDER_PASSWORD, "role_ids": [role], "default_role_id": role},
            )
            viewer, _ = await login(OUTSIDER, OUTSIDER_PASSWORD)
            api_token, _ = await request(
                "POST", "/auth/me/tokens", 201, token=admin, body={"label": "Synthetic socket API client"},
            )

            title = await db.fetchval("INSERT INTO titles(label,gender) VALUES('Realtime fixture','N') RETURNING id")
            provider = await db.fetchval(
                "INSERT INTO llm_providers(name,base_url) VALUES('Realtime fixture','http://127.0.0.1:9') RETURNING id",
            )
            model = await db.fetchval(
                "INSERT INTO llms(llm_provider_id,code,llm_name,label) VALUES($1,'realtime-model','test','Fixture') RETURNING id",
                provider,
            )
            profile = await db.fetchval(
                "INSERT INTO llm_profiles(code,label,created_at,updated_at,text_low_llm_id) "
                "VALUES('realtime-profile','Fixture',now(),now(),$1) RETURNING id",
                model,
            )
            agent = await db.fetchval(
                "INSERT INTO agents(user_id,title_id,first_name,last_name,code,profile_id) "
                "VALUES($1,$2,'Synthetic','Realtime','realtime-fixture-agent',$3) RETURNING id",
                user, title, profile,
            )
            await db.execute(
                "INSERT INTO services(code,label,description,connection_schema) "
                "VALUES('chat','Chat','','{}') ON CONFLICT (code) DO NOTHING",
            )
            service = await db.fetchval("SELECT id FROM services WHERE code='chat'")
            await db.execute(
                "INSERT INTO connections(service_id,agent_id,active) VALUES($1,$2,true)", service, agent,
            )
            resource, _ = await request("POST", "/chat/rooms", 201, token=admin, body={"agent_id": agent})
            room = resource["id"]
            document = uuid4()
            work = uuid4()
            async with db.transaction():
                await db.execute("INSERT INTO share_configs(id,resource_kind) VALUES($1,'document')", document)
                await db.execute(
                    "INSERT INTO documents(id,title,provider_code,resource_id,content_hash,owner_user_id,share_id,share_kind) "
                    "VALUES($1,'Synthetic live document','native',$2,repeat('0',64),$3,$1,'document')",
                    document, str(document), user,
                )
                await db.execute(
                    "INSERT INTO work(id,label,ai,cost,agent_id,requester_user_id) VALUES($1,'Synthetic live work',false,0,$2,$3)",
                    work, agent, user,
                )

            member, messages, activity, member_revoked = await connect(admin, "websocket", ["chat.message", "chat.activity"])
            ignored, opt_out, unjoined, _ = await connect(admin, "polling", ["chat.activity"])
            stranger, denied, no_progress, _ = await connect(viewer, "polling")
            api, _, _, api_revoked = await connect(api_token["token"], "websocket", [])
            assert all((member.connected, ignored.connected, stranger.connected, api.connected))
            for kind, resource_id in [("ChatRoom", room), ("DocumentRoom", document),
                                      ("DreamRoom", "monitoring"), ("WorkRunRoom", work)]:
                await membership(member, kind, resource_id)
                await membership(stranger, kind, resource_id, False)
            await membership(member, "DreamRoom", "monitoring", event="room.display")
            await membership(member, "DreamRoom", "other", False, event="room.display")
            await membership(member, "UnknownRoom", room, False)
            assert await ignored.call("events.subscribe", {"events": ["chat..message"]}, timeout=4) is False
            await verify_work_room_pagination(member, user, agent)

            print("Socket.IO accepted both transports and enforced live Chat, Document, Dream and Work room grants.")
            # Run the silence checks before submitting a Chat turn. A legitimate
            # journal invalidation from its worker carries the same empty payload.
            await verify_llm_invalidations(admin, viewer, outsider["id"], role, user, agent, work)

            receipt, _ = await request(
                "POST", f"/chat/rooms/{room}/messages", 201, token=admin,
                body={"client_message_id": str(uuid4()), "text": "Synthetic live message", "language": "en"},
            )
            delivered = await asyncio.wait_for(messages.get(), 8)
            assert delivered["room_id"] == room and delivered["personal_room"] is True and delivered["is_new"] is True
            persisted_id = await db.fetchval(
                "SELECT id::text FROM messenger_messages WHERE messenger_room_id=$1 AND text='Synthetic live message'", room,
            )
            assert delivered["message_id"] == persisted_id == receipt["id"]
            round_notice = await asyncio.wait_for(activity.get(), 8)
            assert round_notice["room_id"] == room
            assert await db.fetchval(
                "SELECT EXISTS(SELECT FROM conversation_rounds WHERE id=$1 AND room_id=$2)",
                round_notice["round_id"], room,
            )
            # An internal producer omitting the room cannot bypass the
            # requirement that a client actively joined this resource.
            await db.execute(
                "SELECT pg_notify('galaris_realtime', json_build_object('name','chat.activity','room',NULL,"
                "'data',json_build_object('room_id',$1::text,'round_id',$2::text))::text)",
                room, round_notice["round_id"],
            )
            await asyncio.gather(no_message(denied), no_message(opt_out), no_message(unjoined), no_message(no_progress))

            await db.execute(
                "INSERT INTO share_grants(id,share_id,user_id) VALUES(gen_random_uuid(),$1,$2)",
                document, outsider["id"],
            )
            await membership(stranger, "DocumentRoom", document)
            await db.execute("DELETE FROM share_grants WHERE share_id=$1 AND user_id=$2", document, outsider["id"])
            await membership(stranger, "DocumentRoom", document, False)

            team = await db.fetchval("INSERT INTO agent_groups(name) VALUES('Realtime fixture team') RETURNING id")
            stranger_identity = await db.fetchval(
                "INSERT INTO messenger_users(id,service_id,galaris_user_id,external_id,display_name) "
                "SELECT gen_random_uuid(),id,$1,'user:' || $1::integer::text,'Synthetic outsider' FROM services "
                "WHERE code='chat' RETURNING id",
                outsider["id"],
            )
            await db.execute("INSERT INTO messenger_room_users(room_id,user_id,role) VALUES($1,$2,'member')", room, stranger_identity)
            await db.execute("INSERT INTO agent_teams(agent_id,team_id) VALUES($1,$2)", agent, team)
            await db.execute("INSERT INTO team_users(user_id,team_id) VALUES($1,$2)", outsider["id"], team)
            await membership(stranger, "ChatRoom", room)
            await db.execute("DELETE FROM team_users WHERE user_id=$1 AND team_id=$2", outsider["id"], team)
            async with db.transaction():
                # Issue a committed notice through the same relay with an existing
                # message. The former member is still joined but may not see it.
                await db.execute(
                    "SELECT pg_notify('galaris_realtime', json_build_object('name','chat.message','room','ChatRoom:' || $1::text,"
                    "'data',json_build_object('room_id',$1::text,'message_id',$2::text,'is_new',false))::text)",
                    room, persisted_id,
                )
            assert (await asyncio.wait_for(messages.get(), 8))["is_new"] is False
            await no_message(denied)

            await request("DELETE", f"/auth/me/tokens/{api_token['id']}", 204, token=admin)
            await request("POST", "/auth/logout", 200, cookie=admin_cookie)
            await asyncio.wait_for(asyncio.gather(api_revoked.wait(), member_revoked.wait()), 35)
            assert not member.connected and not api.connected
            await reject({"token": api_token["token"]})
            await reject({"token": admin})
            print("Realtime rejected foreign origins and credentials, delivered committed Chat notices only to authorized subscribers, and disconnected revoked clients.")
        finally:
            await asyncio.gather(*(client.shutdown() for client in clients), return_exceptions=True)
            await db.close()
            # A server disconnect can precede the last polling GET. Keep the
            # shared HTTP session alive until the transports have drained.
            await asyncio.wait_for(asyncio.gather(*(client.wait() for client in clients)), 35)


if __name__ == "__main__":
    asyncio.run(main())
