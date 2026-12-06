"""Published Chat images replayed through the real Python and Rust inference workers."""

import asyncio
import base64
import hashlib
import json
from pathlib import Path
from typing import NamedTuple
from uuid import UUID, uuid4

import asyncpg
import httpx

import browser_chat


PROVIDER = "browser-image"
AGENT = "synthetic-parity-image-agent"
ROLE = "synthetic_parity_image"
DENIED_ROLE = "synthetic_parity_image_text_only"
MODEL = "gpt-4.1-mini"
ANSWER = "Il s’agit d’un pixel synthétique."
INPUT_TOKENS = 23
OUTPUT_TOKENS = 7
PROMPT = "Décris le pixel synthétique"


class Fixture(NamedTuple):
    extension: str
    media_type: str
    file_id: UUID
    base64_data: str

    @property
    def name(self) -> str:
        return f"synthetic-pixel.{self.extension}"

    @property
    def data(self) -> bytes:
        return base64.b64decode(self.base64_data, validate=True)

    @property
    def sha256(self) -> str:
        return hashlib.sha256(self.data).hexdigest()

    @property
    def prompt(self) -> str:
        return f"{PROMPT} {self.extension.upper()}."


FIXTURES = (
    Fixture("png", "image/png", UUID("00000000-0000-4000-8000-000000000101"),
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR42mNgYNcCAAA8ADL1WO7iAAAAAElFTkSuQmCC"),
    Fixture("jpeg", "image/jpeg", UUID("00000000-0000-4000-8000-000000000102"),
            "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwg"
            "JC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/2wBDAQkJCQwLDBgNDRgyIRwhMjIyMjIyMjIyMjIy"
            "MjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjL/wAARCAABAAEDASIAAhEBAxEB/8QA"
            "FQABAQAAAAAAAAAAAAAAAAAAAAf/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/8QAFQEBAQAAAAAAAAAAAAAA"
            "AAAAAwX/xAAUEQEAAAAAAAAAAAAAAAAAAAAA/9oADAMBAAIRAxEAPwCEAKIn/9k="),
)


async def seed(db: asyncpg.Connection, url: str, encrypted_key: str) -> None:
    from core.settings import settings
    from core.storage import file_key

    owner = await db.fetchval("SELECT id FROM users WHERE email=$1", browser_chat.OWNER)
    for role, files in ((ROLE, True), (DENIED_ROLE, False)):
        role_id = await db.fetchval("INSERT INTO roles(code) VALUES($1) RETURNING id", role)
        await db.execute(
            """INSERT INTO role_privileges(role_id,privilege_id)
               SELECT $1,id FROM privileges WHERE code IN ('CHAT_MANAGE','CHAT_ACCESS','CHAT_SEND')
                   OR ($2 AND code='FILE_ACCESS')""",
            role_id, files,
        )
        await db.execute("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,false)",
                         owner, role_id)
    provider = await db.fetchval(
        """UPDATE llm_providers SET base_url=$1,api_key=$2,is_active=true
           WHERE catalog_code='openai-api' AND deleted_at IS NULL RETURNING id""",
        url, encrypted_key,
    )
    if provider is None:
        provider = await db.fetchval(
            """INSERT INTO llm_providers(name,catalog_code,base_url,api_key)
               VALUES('Synthetic browser image','openai-api',$1,$2) RETURNING id""",
            url, encrypted_key,
        )
    model = await db.fetchval(
        """INSERT INTO llms(llm_provider_id,llm_name,code,label,input_image,
                            cost_per_input_token,cost_per_output_token,pricing_auto_update,created_at,updated_at)
           VALUES($1,$2,'synthetic-parity-browser-image','Synthetic browser image',true,2,4,false,now(),now())
           RETURNING id""",
        provider, MODEL,
    )
    profile = await db.fetchval(
        """INSERT INTO llm_profiles(code,label,text_low_llm_id,text_standard_llm_id,created_at,updated_at)
           VALUES('synthetic-parity-image','Synthetic browser image',$1,$1,now(),now()) RETURNING id""",
        model,
    )
    title = await db.fetchval("SELECT id FROM titles WHERE label='Synthetic Chat'")
    agent = await db.fetchval(
        """INSERT INTO agents(user_id,title_id,first_name,last_name,code,profile_id,agent_driver)
           VALUES($1,$2,'Synthetic','Image Assistant',$3,$4,'internal') RETURNING id""",
        owner, title, AGENT, profile,
    )
    await db.execute(
        "INSERT INTO connections(service_id,agent_id,active) SELECT id,$1,true FROM services WHERE code='chat'",
        agent,
    )

    # The seed container owns the only writable mount. Each backend gets the
    # same disk identity as its disposable database on a read-only mount.
    await db.execute("INSERT INTO file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO NOTHING")
    store = await db.fetchval("SELECT id FROM file_stores WHERE code='disk'")
    root = Path(settings.GALARIS_FILE_ROOT)
    (root / ".store-uuid").write_text(f"{store}\n")
    for image in FIXTURES:
        key = file_key(image.file_id)
        path = root / key
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(image.data)
        await db.execute(
            """INSERT INTO files(id,name,media_type,size_bytes,sha256,backend,storage_key)
               VALUES($1,$2,$3,$4,$5,'disk',$6)""",
            image.file_id, image.name, image.media_type, len(image.data), image.sha256, key,
        )


async def publish_fixture(db: asyncpg.Connection, room_id: UUID, owner: int, image: Fixture) -> str:
    """Seed publication of the immutable image through the existing Messenger schema."""
    room = await db.fetchrow(
        """SELECT r.external_id, r.connection_id, c.service_id, u.id AS sender, u.external_id AS author
           FROM messenger_rooms r JOIN connections c ON c.id=r.connection_id
           JOIN messenger_room_users m ON m.room_id=r.id
           JOIN messenger_users u ON u.id=m.user_id AND NOT u.is_ai AND u.galaris_user_id=$2
           WHERE r.id=$1""",
        room_id, owner,
    )
    assert room is not None, room_id
    uri = f"chat://{room['external_id']}/{image.file_id}"
    async with db.transaction():
        message = await db.fetchval(
            """INSERT INTO messenger_messages(id,connection_id,service_id,platform,remote_message_id,
                   direction,messenger_room_id,messenger_user_id,sender_messenger_user_id,requester_user_id,
                   room_id,user_id,text,status,created_at,created_by)
               VALUES(gen_random_uuid(),$1,$2,'internal',$3,'inbound',$4,$5,$5,$6,$7,$8,
                      'Image synthétique publiée.','admitted',now(),$6) RETURNING id""",
            room["connection_id"], room["service_id"], str(uuid4()), room_id,
            room["sender"], owner, room["external_id"], room["author"],
        )
        await db.execute(
            """INSERT INTO messenger_files(id,connection_id,name,mime_type,size_bytes,kind)
               VALUES($1,$2,$3,$4,$5,'image')""",
            image.file_id, room["connection_id"], image.name, image.media_type, len(image.data),
        )
        await db.execute("INSERT INTO messenger_message_files(message_id,position,file_id) VALUES($1,0,$2)",
                         message, image.file_id)
        await db.execute("INSERT INTO file_aliases(id,uri,file_id) VALUES(gen_random_uuid(),$1,$2)",
                         uri, image.file_id)
    return uri


def provider_reply(request: dict) -> tuple[dict, list[dict]]:
    texts, images = [], []
    for message in request["input"]:
        if message.get("role") != "user":
            continue
        content = message["content"]
        if isinstance(content, str):
            texts.append(content)
            continue
        for part in content:
            if part["type"] == "input_text":
                texts.append(part["text"])
            elif part["type"] == "input_image":
                mime, encoded = part["image_url"].removeprefix("data:").split(";base64,", 1)
                data = base64.b64decode(encoded, validate=True)
                images.append({"media_type": mime, "size": len(data), "sha256": hashlib.sha256(data).hexdigest()})
    [fixture] = [fixture for fixture in FIXTURES if any(fixture.prompt in text for text in texts)]
    capture = {"case": fixture.extension, "model": request["model"], "images": images,
               "stream": request["stream"], "store": request.get("store")}
    part = {"type": "output_text", "text": ANSWER, "annotations": []}
    item = {"type": "message", "id": "msg_synthetic", "role": "assistant", "status": "completed", "content": [part]}
    response = {
        "id": "resp_synthetic", "object": "response", "model": MODEL, "created_at": 1,
        "status": "completed", "output": [item],
        "usage": {"input_tokens": INPUT_TOKENS, "output_tokens": OUTPUT_TOKENS,
                  "total_tokens": INPUT_TOKENS + OUTPUT_TOKENS,
                  "input_tokens_details": {"cached_tokens": 0}, "output_tokens_details": {"reasoning_tokens": 0}},
    }
    address = {"item_id": item["id"], "output_index": 0, "content_index": 0}
    events = [
        {"type": "response.created", "response": {**response, "status": "in_progress", "output": [], "usage": None}},
        {"type": "response.output_item.added", "output_index": 0,
         "item": {**item, "status": "in_progress", "content": []}},
        {"type": "response.content_part.added", **address, "part": {**part, "text": ""}},
        {"type": "response.output_text.delta", **address, "delta": ANSWER},
        {"type": "response.output_text.done", **address, "text": ANSWER},
        {"type": "response.content_part.done", **address, "part": part},
        {"type": "response.output_item.done", "output_index": 0, "item": item},
        {"type": "response.completed", "response": response},
    ]
    return capture, [{**event, "sequence_number": index} for index, event in enumerate(events)]


async def wait_for_image_round(db: asyncpg.Connection, room_id: UUID, message_id: UUID) -> UUID:
    # Image fragments are private until settlement. Wait for the worker here,
    # then exercise the public activity and result reads on the settled round.
    async with asyncio.timeout(25):
        while True:
            row = await db.fetchrow(
                """SELECT r.id,r.status,r.finished_at FROM conversation_rounds r
                   JOIN conversation_round_messages m ON m.round_id=r.id AND m.role='input'
                   WHERE r.room_id=$1 AND m.message_id=$2""",
                room_id, message_id,
            )
            if row is not None and row["finished_at"] is not None:
                assert row["status"] == "SUCCEEDED", row
                return row["id"]
            await asyncio.sleep(0.06)


async def exercise(db: asyncpg.Connection, port: int) -> dict:
    token, agent, owner = await browser_chat.credentials(db, role=ROLE, agent=AGENT)
    denied_token, _, _ = await browser_chat.credentials(db, role=DENIED_ROLE, agent=AGENT)
    results = {}
    with httpx.Client(base_url=f"http://127.0.0.1:{port}", headers={"Authorization": f"Bearer {token}"},
                      timeout=30, trust_env=False) as client:
        for image in FIXTURES:
            room = client.post("/api/chat/rooms", json={
                "agent_id": agent, "label": f"Private parity image {image.extension}",
                "topic_id": None, "show_last_message": True,
            })
            assert room.status_code == 201, room.text
            room_id = UUID(room.json()["id"])
            uri = await publish_fixture(db, room_id, owner, image)
            path = f"/api/chat/rooms/{room_id}"
            data = {"client_message_id": str(uuid4()), "text": image.prompt, "language": "fr",
                    "text_format": "composer", "expected_deep": False, "resource_uris": [uri]}
            denied = client.post(path + "/messages", json=data, headers={"Authorization": f"Bearer {denied_token}"})
            assert denied.status_code == 403, denied.text
            assert not await db.fetchval(
                "SELECT EXISTS(SELECT FROM messenger_messages WHERE messenger_room_id=$1 AND remote_message_id=$2)",
                room_id, data["client_message_id"],
            )
            sent = client.post(path + "/messages", json=data)
            assert sent.status_code == 201, sent.text
            receipt = sent.json()
            assert receipt["resource_uris"] == [uri]
            round_id = await wait_for_image_round(db, room_id, UUID(receipt["id"]))
            activity = path + "/activity"
            [round_] = client.get(activity).raise_for_status().json()["items"]
            assert round_["id"] == str(round_id) and round_["status"] == "SUCCEEDED"
            result = client.get(f"{activity}/{round_id}").raise_for_status().json()
            assert result["success"] and result["result"] == ANSWER, result
            assert round_["response_message_id"] is not None
            [call] = await db.fetch(
                """SELECT effective_model,status,stream,input_tokens,output_tokens,cost
                   FROM llm_calls WHERE conversation_round_id=$1""",
                round_id,
            )
            assert (call["effective_model"], call["status"], call["stream"]) == (MODEL,"completed",True), call
            assert (call["input_tokens"], call["output_tokens"]) == (INPUT_TOKENS,OUTPUT_TOKENS), call
            assert image.base64_data not in json.dumps(result)
            results[image.extension] = {"result": result["result"], "input_tokens": call["input_tokens"],
                                        "output_tokens": call["output_tokens"], "denied": denied.status_code}
    return results


def verify_wire(captures: list[dict], runtimes: list[str]) -> None:
    assert len(captures) == len(runtimes) * len(FIXTURES), captures
    for runtime in runtimes:
        for image in FIXTURES:
            [capture] = [capture for capture in captures if capture["runtime"] == runtime
                         and capture["request"]["case"] == image.extension]
            assert capture["authorized"] and capture["operation"] == "responses", capture
            assert capture["request"] == {
                "case": image.extension, "model": MODEL, "stream": True, "store": False,
                "images": [{"media_type": image.media_type, "size": len(image.data), "sha256": image.sha256}],
            }, capture
