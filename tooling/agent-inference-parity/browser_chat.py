"""Private browser Chat turns through public HTTP and synthetic text models."""

import math
import time
from collections.abc import Callable
from datetime import datetime, timedelta, timezone
from uuid import UUID, uuid4

import asyncpg
import httpx
import jwt


PROVIDER = "browser-chat"
MODEL = "gpt-4.1"
SECONDARY = "gpt-4.1-mini"
AGENT = "synthetic-parity-chat-agent"
OWNER = "chat-owner@inference-parity.invalid"
ROLE = "synthetic_parity_chat"
ROOM = "Private parity conversation"
PROMPT = "Merci de calculer deux plus deux."
FALLBACK_PROMPT = "Merci de calculer trois plus trois."
FALLBACK_FRAGMENTS = ("Six", " exactement.")


async def seed(db: asyncpg.Connection, url: str, encrypted_key: str, *, rust: bool) -> None:
    # Keep background memory indexing outside this single-inference corpus.
    await db.execute("UPDATE llm_profiles SET vector_llm_id=NULL WHERE vector_llm_id IS NOT NULL")
    user = await db.fetchval(
        """INSERT INTO users(email,display_name,hashed_password,is_active,language)
           VALUES($1,'Synthetic Chat Owner','synthetic-password-hash',true,'fr') RETURNING id""",
        OWNER,
    )
    role = await db.fetchval("INSERT INTO roles(code) VALUES($1) RETURNING id", ROLE)
    await db.execute(
        """INSERT INTO role_privileges(role_id,privilege_id)
           SELECT $1,id FROM privileges WHERE code IN ('CHAT_MANAGE','CHAT_ACCESS','CHAT_SEND')""",
        role,
    )
    await db.execute("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)", user, role)
    provider = await db.fetchval(
        """INSERT INTO llm_providers(name,base_url,api_key)
           VALUES('Synthetic browser Chat',$1,$2) RETURNING id""",
        url, encrypted_key,
    )
    model = await db.fetchval(
        """INSERT INTO llms(llm_provider_id,llm_name,code,label,cost_per_input_token,
                            cost_per_output_token,pricing_auto_update,created_at,updated_at)
           VALUES($1,$2,'synthetic-parity-browser-chat','Synthetic browser Chat',
                  2,4,false,now(),now()) RETURNING id""",
        provider, MODEL,
    )
    profile = await db.fetchval(
        """INSERT INTO llm_profiles(code,label,text_low_llm_id,text_standard_llm_id,created_at,updated_at)
           VALUES('synthetic-parity-chat','Synthetic browser Chat',$1,$1,now(),now()) RETURNING id""",
        model,
    )
    secondary = await db.fetchval(
        """INSERT INTO llms(llm_provider_id,llm_name,code,label,cost_per_input_token,
                            cost_per_output_token,pricing_auto_update,created_at,updated_at)
           VALUES($1,$2,'synthetic-parity-browser-alternate','Synthetic Chat alternate',
                  3,5,false,now(),now()) RETURNING id""",
        provider, SECONDARY,
    )
    fallback = await db.fetchval(
        """INSERT INTO llm_profiles(code,label,text_low_llm_id,text_standard_llm_id,created_at,updated_at)
           VALUES('synthetic-parity-chat-alternate','Synthetic Chat alternate',$1,$1,now(),now())
           RETURNING id""",
        secondary,
    )
    title = await db.fetchval("INSERT INTO titles(label,gender) VALUES('Synthetic Chat','N') RETURNING id")
    agent = await db.fetchval(
        """INSERT INTO agents(user_id,title_id,first_name,last_name,code,profile_id,
                             fallback_profile_id,agent_driver)
           VALUES($1,$2,'Synthetic','Chat Assistant',$3,$4,$5,'internal') RETURNING id""",
        user, title, AGENT, profile, fallback,
    )
    # A provider failover is one logical request, even though it uses two physical calls.
    await db.execute(
        """INSERT INTO params(name,value) VALUES($1,'1')
           ON CONFLICT(name) DO UPDATE SET value=excluded.value""",
        "WORK_AGENT_MAX_REQUESTS" if rust else "TASK_AGENT_MAX_REQUESTS",
    )
    await db.execute(
        """INSERT INTO services(code,label,description,connection_schema,messenger_config)
           VALUES('chat','Chat','','{}','{"service":"internal"}') ON CONFLICT(code) DO NOTHING"""
    )
    await db.execute(
        "INSERT INTO connections(service_id,agent_id,active) SELECT id,$1,true FROM services WHERE code='chat'",
        agent,
    )


async def credentials(
    db: asyncpg.Connection, *, role: str = ROLE, agent: str = AGENT,
) -> tuple[str, int, int]:
    from core.util.encryption import decrypt_value

    identity = await db.fetchrow(
        """SELECT u.id AS user_id, u.email, r.id AS role_id, a.id AS agent_id
           FROM users u JOIN assignments ua ON ua.user_id=u.id JOIN roles r ON r.id=ua.role_id
           JOIN agents a ON a.user_id=u.id WHERE u.email=$1 AND r.code=$2 AND a.code=$3""",
        OWNER, role, agent,
    )
    assert identity is not None
    encrypted_key = await db.fetchval("SELECT value FROM params WHERE name='AUTH_SECRET_KEY'")
    assert encrypted_key
    # Each disposable database initializes its own browser session signing key.
    token = jwt.encode({
        "sub": identity["email"], "user_id": identity["user_id"], "role_id": identity["role_id"],
        "auth_version": 0, "exp": datetime.now(timezone.utc) + timedelta(minutes=5),
    }, decrypt_value(encrypted_key), algorithm="HS256")
    return token, identity["agent_id"], identity["user_id"]


def poll_activity(client: httpx.Client, path: str, done: Callable[[dict], bool]) -> dict:
    deadline = time.monotonic() + 25
    while True:
        page = client.get(path).raise_for_status().json()
        if done(page):
            return page
        if time.monotonic() >= deadline:
            raise AssertionError(f"Chat did not reach the expected activity: {page}")
        time.sleep(0.06)


def exercise(
    client: httpx.Client, agent_id: int, release: Callable[[], None], *,
    partial_text: str, reply_text: str, prompt: str = PROMPT, label: str = ROOM,
) -> tuple[UUID, dict]:
    response = client.post("/api/chat/rooms", json={
        "agent_id": agent_id, "label": label, "topic_id": None, "show_last_message": True,
    })
    assert response.status_code == 201, response.text
    created = response.json()
    room_path = f"/api/chat/rooms/{created['id']}"
    room = client.get(room_path).raise_for_status().json()
    assert room["id"] == created["id"] and room["agent_id"] == agent_id
    assert room["kind"] == "direct" and room["role"] == "owner" and room["writable"]
    assert room["label"] == label and room["conversation_type"] == "text", room
    assert {(member["is_ai"], member["role"]) for member in room["members"]} == {
        (False, "owner"), (True, "member"),
    }

    messages = room_path + "/messages"
    assert client.get(messages).raise_for_status().json()["items"] == []
    activity = room_path + "/activity"
    message_key = str(uuid4())
    response = client.post(messages, json={
        "client_message_id": message_key, "text": prompt, "language": "fr",
        "text_format": "composer", "expected_deep": False,
    })
    assert response.status_code == 201, response.text
    sent = response.json()
    assert sent["external_id"] == message_key and sent["text"] == prompt and sent["is_mine"]

    partial = poll_activity(client, activity, lambda page: (
        (page.get("runtime") or {}).get("result") or {}
    ).get("result") == partial_text)
    [round_before] = partial["items"]
    assert round_before["message_ids"] == [sent["id"]] and round_before["response_message_id"] is None
    assert partial["runtime"]["round_id"] == round_before["id"]
    [visible] = client.get(messages).raise_for_status().json()["items"]
    assert visible["id"] == sent["id"]
    release()

    done = poll_activity(client, activity, lambda page: bool(
        page["items"] and page["items"][0]["status"] == "SUCCEEDED"
    ))
    [round_after] = done["items"]
    assert round_after["id"] == round_before["id"]
    assert len(round_after["message_ids"]) == 2
    assert set(round_after["message_ids"]) == {sent["id"], round_after["response_message_id"]}, round_after
    assert round_after["attempt"] == 1 and round_after["finished_at"]
    result = client.get(f"{activity}/{round_after['id']}").raise_for_status().json()
    assert result["success"] and result["result"] == reply_text
    history = client.get(messages).raise_for_status().json()
    assert history["total"] == 2
    archived = {entry["id"]: entry for entry in history["items"]}
    original = archived[sent["id"]]
    reply = archived[round_after["response_message_id"]]
    assert original["text"] == prompt and original["is_mine"] and not original["sender"]["is_ai"]
    assert reply["text"] == reply_text and not reply["is_mine"] and reply["sender"]["is_ai"]
    assert reply["sender"]["agent_id"] == agent_id and reply["reply_to"] is None
    assert reply["room_id"] == original["room_id"] == created["id"]
    return UUID(round_after["id"]), {
        "room": {field: room[field] for field in ("kind", "role", "label", "writable", "conversation_type")},
        "sent": {field: original[field] for field in ("direction", "text", "is_mine")},
        "reply": {field: reply[field] for field in ("direction", "text", "is_mine")},
        "round": {field: round_after[field] for field in ("status", "attempt", "effect_started")},
    }


async def verify_journal(db: asyncpg.Connection, round_id: UUID) -> None:
    [call] = await db.fetch(
        """SELECT c.effective_model,c.status,c.stream
           FROM llm_calls c WHERE c.conversation_round_id=$1""",
        round_id,
    )
    assert (call["effective_model"], call["status"], call["stream"]) == (MODEL, "completed", True)


async def verify_fallback_journal(
    db: asyncpg.Connection, round_id: UUID, agent_id: int, user_id: int, *,
    rust: bool, input_tokens: int, output_tokens: int,
) -> None:
    work_column = "work_id" if rust else "task_id"
    primary, secondary = await db.fetch(
        f"""SELECT c.effective_model,c.status,c.stream,c.llm_id,c.purpose,c.agent_run_id,
                  c.agent_id,c.requester_user_id,c.user_id,c.{work_column} AS work_id,c.deep_submission_id,
                  c.fallback_profile_id,c.fallback_from_llm_id,c.cost
           FROM llm_calls c WHERE c.conversation_round_id=$1 ORDER BY c.started_at,c.id""",
        round_id,
    )
    route = await db.fetchrow(
        """SELECT p.text_low_llm_id AS primary_model, f.text_low_llm_id AS secondary_model,
                  f.id AS fallback_profile
           FROM agents a JOIN llm_profiles p ON p.id=a.profile_id
           JOIN llm_profiles f ON f.id=a.fallback_profile_id WHERE a.id=$1""",
        agent_id,
    )
    assert route is not None
    assert primary["status"] == ("failed" if rust else "error"), primary
    assert secondary["status"] == "completed", secondary
    assert (primary["effective_model"], secondary["effective_model"]) == (MODEL, SECONDARY)
    assert (primary["llm_id"], secondary["llm_id"]) == (route["primary_model"], route["secondary_model"])
    assert primary["fallback_from_llm_id"] is None
    assert secondary["fallback_from_llm_id"] == primary["llm_id"]
    # Python populates this column for subscription access. Rust also records
    # the originating user for ordinary providers.
    requester_id = user_id if rust else None
    for call in (primary, secondary):
        assert call["stream"] and call["purpose"] == "conversation.text", call
        assert (call["agent_id"], call["requester_user_id"], call["user_id"]) == (
            agent_id, requester_id, user_id,
        ), call
        assert (call["agent_run_id"], call["work_id"], call["deep_submission_id"]) == (
            round_id, None, None,
        ), call
        assert call["fallback_profile_id"] == route["fallback_profile"], call

    receipt = await db.fetchrow(
        """SELECT (execution_result->'metadata'->>'profile_fallback_used')::boolean AS used,
                  (execution_result->'usage'->>'requests')::integer AS requests,
                  (execution_result->'usage'->>'input_tokens')::integer AS input_tokens,
                  (execution_result->'usage'->>'output_tokens')::integer AS output_tokens,
                  (execution_result->>'cost')::double precision AS cost
           FROM conversation_rounds WHERE id=$1""",
        round_id,
    )
    assert receipt is not None and receipt["used"] and receipt["requests"] == 2, receipt
    assert (receipt["input_tokens"], receipt["output_tokens"]) == (input_tokens, output_tokens), receipt
    assert primary["cost"] == 0
    assert math.isclose(secondary["cost"], (3 * input_tokens + 5 * output_tokens) / 1_000_000, abs_tol=1e-10)
    assert math.isclose(receipt["cost"], primary["cost"] + secondary["cost"], abs_tol=1e-10)


def verify_wire(captures: list[dict], runtimes: list[str]) -> None:
    assert len(captures) == 3 * len(runtimes), captures
    for runtime in runtimes:
        requests = []
        for capture in captures:
            if capture["runtime"] != runtime:
                continue
            assert capture["authorized"] and capture["operation"] == "chat/completions"
            request = capture["request"]
            assert request["stream"] is True
            [user_prompt] = [text for role, text in request["messages"] if role == "user"]
            requests.append((request["model"], user_prompt))
        assert [model for model, _ in requests] == [MODEL, MODEL, SECONDARY], requests
        # Python adds turn metadata around the user content; Rust sends plain text.
        assert PROMPT in requests[0][1] and all(FALLBACK_PROMPT in prompt for _, prompt in requests[1:]), requests
