"""Replay a synthetic provider corpus against the Python and Rust inference APIs."""

import asyncio
import hashlib
import json
import math
import os
import sys
import threading
import time
import tomllib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from importlib.metadata import version
from pathlib import Path

import asyncpg
import httpx

import browser_chat
import browser_image
import catalog_text
import decisions
import embeddings
import schema_inventory
import structured

PORTS = {"python": 8001, "rust": 8000}
DATABASES = {"python": "python_reference", "rust": "rust_candidate"}
PROVIDER_PORT = 8002
TOKEN = "ut_synthetic_inference_parity"
OTHER_TOKEN = "ut_synthetic_inference_other"
DENIED_TOKEN = "ut_synthetic_inference_denied"
PROVIDER_KEY = "synthetic-provider-key-for-local-test"
SYSTEM_PROMPT = "Réponds en français avec une salutation."
PROMPT = "Accueille le lecteur."
INTERRUPT_PROMPT = "Commence une salutation interrompue."
FRAGMENTS = ("Bonjour, ", "café ☕.")
EXPECTED_TEXT = "".join(FRAGMENTS)
INPUT_TOKENS = 12
OUTPUT_TOKENS = 4
MODELS = {
    "chat": "gpt-4.1",
    "claude-chat": "claude-sonnet-4-6",
    "anthropic": "claude-sonnet-4-6",
}
LIMIT = 64
INPUT_RATE = 2
OUTPUT_RATE = 4
EXPECTED_COST = (INPUT_TOKENS * INPUT_RATE + OUTPUT_TOKENS * OUTPUT_RATE) / 1_000_000


async def connect_database(runtime: str) -> asyncpg.Connection:
    return await asyncpg.connect(
        host=os.environ["POSTGRES_HOST"], user=os.environ["POSTGRES_USER"],
        password=os.environ["POSTGRES_PASSWORD"], database=DATABASES[runtime],
    )


def check_reference_version() -> None:
    lock = tomllib.loads(Path("/reference/back-python/uv.lock").read_text())
    locked_version = next(
        entry["version"] for entry in lock["package"] if entry["name"] == "pydantic-ai"
    )
    installed = version("pydantic-ai")
    assert installed == locked_version, f"Pydantic AI {installed} does not match {locked_version}"
    print(f"Reference uses locked Pydantic AI {installed}.")


async def seed(runtime: str) -> None:
    from core.util.encryption import encrypt_value

    assert os.environ["APP_ENV"] == "test"
    assert os.environ["POSTGRES_HOST"] == "127.0.0.1"
    assert os.environ["POSTGRES_DB"] == DATABASES[runtime]
    connection = await connect_database(runtime)
    try:
        async with connection.transaction():
            role = await connection.fetchval(
                "INSERT INTO roles(code, display_name) VALUES ('parity_caller', 'Parity caller') RETURNING id"
            )
            privilege = await connection.fetchval(
                "SELECT id FROM privileges WHERE code = 'LLM_API_ACCESS'"
            )
            assert privilege is not None, "DbAdmin must install LLM_API_ACCESS"
            await connection.execute(
                "INSERT INTO role_privileges (role_id, privilege_id) VALUES ($1, $2)",
                role, privilege,
            )
            for name, token in (
                ("requester", TOKEN), ("other", OTHER_TOKEN), ("denied", DENIED_TOKEN),
            ):
                user = await connection.fetchval(
                    """INSERT INTO users (email, hashed_password, is_active)
                       VALUES ($1, 'synthetic-password-hash', true) RETURNING id""",
                    f"{name}@inference-parity.invalid",
                )
                await connection.execute(
                    """INSERT INTO user_tokens(user_id, token_hash, token_encrypted, enabled)
                       VALUES ($1, $2, $3, true)""",
                    user, hashlib.sha256(token.encode()).hexdigest(), encrypt_value(token),
                )
                if token != DENIED_TOKEN:
                    await connection.execute(
                        """INSERT INTO assignments (user_id, role_id, is_default)
                           VALUES ($1, $2, true)""",
                        user, role,
                    )

            for name, model in MODELS.items():
                catalog = "anthropic-api" if name == "anthropic" else None
                base_url = f"http://127.0.0.1:{PROVIDER_PORT}/{runtime}/{name}/v1"
                if catalog is not None:
                    # The Python bootstrap owns this well-known provider. Reuse
                    # its row when present so fixture setup works in both modes.
                    provider = await connection.fetchval(
                        """UPDATE llm_providers SET base_url = $1, api_key = $2, is_active = true
                           WHERE catalog_code = $3 AND deleted_at IS NULL RETURNING id""",
                        base_url, encrypt_value(PROVIDER_KEY), catalog,
                    )
                else:
                    provider = None
                if provider is None:
                    provider = await connection.fetchval(
                        """INSERT INTO llm_providers (name, catalog_code, base_url, api_key)
                           VALUES ($1, $2, $3, $4) RETURNING id""",
                        f"Synthetic parity {name}", catalog, base_url, encrypt_value(PROVIDER_KEY),
                    )
                await connection.execute(
                    """INSERT INTO llms (
                           llm_provider_id, llm_name, code, label,
                           cost_per_input_token, cost_per_output_token, pricing_auto_update,
                           created_at, updated_at
                       ) VALUES ($1, $2, $3, $4, $5, $6, false, now(), now())""",
                    provider, model, f"synthetic-parity-{name}", f"Synthetic parity {name}",
                    INPUT_RATE, OUTPUT_RATE,
                )
            await decisions.seed(connection, f"http://127.0.0.1:{PROVIDER_PORT}/{runtime}",
                                 encrypt_value(PROVIDER_KEY))
            await browser_chat.seed(
                connection, f"http://127.0.0.1:{PROVIDER_PORT}/{runtime}/{browser_chat.PROVIDER}/v1",
                encrypt_value(PROVIDER_KEY), rust=runtime == "rust",
            )
            await browser_image.seed(
                connection, f"http://127.0.0.1:{PROVIDER_PORT}/{runtime}/{browser_image.PROVIDER}/v1",
                encrypt_value(PROVIDER_KEY),
            )
            await catalog_text.seed(
                connection, f"http://127.0.0.1:{PROVIDER_PORT}/{runtime}",
                encrypt_value(PROVIDER_KEY), INPUT_RATE, OUTPUT_RATE,
            )
            # The browser-chat fixture clears vector bindings before these two profiles are created.
            await embeddings.seed(connection, f"http://127.0.0.1:{PROVIDER_PORT}/{runtime}",
                                  encrypt_value(PROVIDER_KEY))
    finally:
        await connection.close()


async def model_ids(runtimes: list[str]) -> dict[str, int]:
    result = {}
    for runtime in runtimes:
        connection = await connect_database(runtime)
        try:
            for name in (*MODELS, *map(catalog_text.slug, catalog_text.CASES)):
                model_id = await connection.fetchval(
                    "SELECT id FROM llms WHERE code = $1 AND deleted_at IS NULL",
                    f"synthetic-parity-{name}",
                )
                assert model_id is not None
                result[f"{runtime}/{name}"] = model_id
        finally:
            await connection.close()
    return result


def sse(data, event_name=None) -> bytes:
    prefix = f"event: {event_name}\n" if event_name else ""
    return (prefix + "data: " + json.dumps(data, ensure_ascii=False) + "\n\n").encode()


def chat_events(model: str, fragments: tuple[str, str] = FRAGMENTS) -> list[bytes]:
    metadata = {
        "id": "chatcmpl-parity", "object": "chat.completion.chunk", "created": 1, "model": model,
    }

    def chunk(delta, finish=None):
        return sse({**metadata, "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})

    return [
        chunk({"role": "assistant", "content": fragments[0]}),
        chunk({"content": fragments[1]}),
        chunk({}, "stop"),
        sse({**metadata, "choices": [], "usage": {
            "prompt_tokens": INPUT_TOKENS, "completion_tokens": OUTPUT_TOKENS,
            "total_tokens": INPUT_TOKENS + OUTPUT_TOKENS,
        }}),
        b"data: [DONE]\n\n",
    ]


def anthropic_events(model: str) -> list[bytes]:
    def event(event_type, **payload):
        return sse({"type": event_type, **payload}, event_type)

    return [
        event("message_start", message={
            "id": "msg_parity", "type": "message", "role": "assistant", "content": [],
            "model": model, "stop_reason": None, "stop_sequence": None,
            "usage": {"input_tokens": INPUT_TOKENS, "output_tokens": 0},
        }),
        event("content_block_start", index=0, content_block={"type": "text", "text": ""}),
        *(event("content_block_delta", index=0, delta={"type": "text_delta", "text": part})
          for part in FRAGMENTS),
        event("content_block_stop", index=0),
        event("message_delta", delta={"stop_reason": "end_turn", "stop_sequence": None},
              usage={"output_tokens": OUTPUT_TOKENS}),
        event("message_stop"),
    ]


def content_text(content) -> str:
    if content is None:
        return ""
    if isinstance(content, str):
        return content
    return "".join(part["text"] for part in content if part.get("type") == "text")


def wire_request(body) -> dict:
    """Keep observable request semantics when the two SDKs use different wire formats."""
    messages = [
        [message["role"], content_text(message.get("content"))]
        for message in body["messages"]
    ]
    system = content_text(body["system"]) if body.get("system") else None
    if system is not None:
        messages.insert(0, ["system", system])
    return {
        "model": body["model"],
        "messages": messages,
        "stream": body["stream"],
        "temperature": body.get("temperature"),
        "max_tokens": body.get("max_completion_tokens", body.get("max_tokens")),
    }


class FixtureHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    received: list[dict] = []
    gates: dict[tuple[str, str], threading.Event] = {}
    structured_steps: dict[tuple[str, str, str], int] = {}
    lock = threading.Lock()

    def log_message(self, _format, *_args) -> None:
        pass

    def do_GET(self) -> None:
        if self.path != "/captures":
            self.send_error(404)
            return
        with self.lock:
            captures = json.dumps(self.received).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(captures)))
        self.end_headers()
        self.wfile.write(captures)

    def serve_decision(self, runtime: str, leg: str, operation: str) -> None:
        if operation != decisions.ENDPOINTS[leg]:
            self.send_error(404)
            return
        if self.headers.get("Authorization") != f"Bearer {PROVIDER_KEY}":
            self.send_error(401)
            return
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        case, status, content_type, payload = decisions.provider_reply(leg, body)
        with self.lock:
            self.received.append({
                "runtime": runtime, "decision": case.prompt, "leg": leg,
                "operation": operation, "model": body["model"],
            })
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(payload)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(payload)
        self.close_connection = True

    def serve_embedding(self, runtime: str, name: str, operation: str) -> None:
        if operation != embeddings.OPERATION:
            self.send_error(404)
            return
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        authorized = self.headers.get("Authorization") == f"Bearer {PROVIDER_KEY}"
        with self.lock:
            self.received.append({
                "runtime": runtime, "embedding": name, "operation": operation,
                "authorized": authorized, "request": body,
            })
        if not authorized:
            self.send_error(401)
            return
        payload = json.dumps(embeddings.provider_reply(name)).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_POST(self) -> None:
        components = self.path.strip("/").split("/")
        if len(components) == 3 and components[0] == "release":
            _, runtime, name = components
            with self.lock:
                gate = self.gates.pop((runtime, name), None)
            if gate is None:
                self.send_error(404)
                return
            gate.set()
            self.send_response(204)
            self.end_headers()
            return
        if len(components) < 4:
            self.send_error(404)
            return
        runtime, name, api_version, *operation = components
        endpoint = "/" + "/".join(components[2:])
        if runtime in PORTS and name == decisions.NATIVE_LEG and endpoint == catalog_text.CASES["openrouter"].operation:
            self.serve_catalog_text(runtime, "openrouter", endpoint)
            return
        if runtime in PORTS and name in decisions.ENDPOINTS:
            self.serve_decision(runtime, name, endpoint.removeprefix("/"))
            return
        if runtime in PORTS and name in embeddings.PROVIDERS:
            self.serve_embedding(runtime, name, endpoint)
            return
        if runtime in PORTS and name.startswith("catalog-"):
            self.serve_catalog_text(runtime, name.removeprefix("catalog-"), endpoint)
            return
        if runtime in PORTS and name == browser_image.PROVIDER and api_version == "v1" and operation == ["responses"]:
            self.serve_image(runtime)
            return
        if runtime not in PORTS or name not in (*MODELS, browser_chat.PROVIDER) or api_version != "v1":
            self.send_error(404)
            return
        if operation not in (["chat", "completions"], ["messages"]):
            self.send_error(404)
            return
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        wire = wire_request(body)
        native = operation == ["messages"]
        credential = self.headers.get("x-api-key") if native else self.headers.get("Authorization")
        authorized = credential == (PROVIDER_KEY if native else f"Bearer {PROVIDER_KEY}")
        case = structured.identify_case(body)
        interrupted = wire["messages"][-1] == ["user", INTERRUPT_PROMPT]
        browser_fallback = name == browser_chat.PROVIDER and any(
            role == "user" and browser_chat.FALLBACK_PROMPT in prompt for role, prompt in wire["messages"]
        )
        rejected = browser_fallback and body["model"] == browser_chat.MODEL
        with self.lock:
            step = 0
            if case is not None:
                key = (runtime, name, case.prompt)
                step = self.structured_steps.get(key, 0) + 1
                self.structured_steps[key] = step
            self.received.append({
                "runtime": runtime, "provider": name, "operation": "/".join(operation),
                "authorized": authorized, "structured": case.prompt if case else None, "step": step,
                "interrupted": interrupted, "request": wire,
            })
            gate = None if rejected or interrupted or case is not None else self.gates.setdefault(
                (runtime, name), threading.Event(),
            )
        if not authorized:
            self.send_error(401)
            return
        if rejected:
            error = b'{"error":{"message":"Synthetic provider rejected the primary model","code":"rate_limit_exceeded"}}'
            self.send_response(429)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(error)))
            self.send_header("x-should-retry", "false")
            self.end_headers()
            self.wfile.write(error)
            return
        if case is not None:
            structured.assert_wire(body, case, step, native=native)
            events = structured.provider_events(
                body, case, step, native=native, input_tokens=INPUT_TOKENS, output_tokens=OUTPUT_TOKENS,
            )
        elif native:
            events = anthropic_events(body["model"])
        else:
            events = chat_events(body["model"], browser_chat.FALLBACK_FRAGMENTS if browser_fallback else FRAGMENTS)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(sum(map(len, events))))
        self.send_header("Connection", "close")
        self.end_headers()
        # Advertise the full stream and close early to produce an actual transport
        # interruption after useful text, independent of SDK EOF heuristics.
        first_fragment_index = None if case is not None else (2 if native else 0)
        for index, event in enumerate(events):
            self.wfile.write(event)
            self.wfile.flush()
            if index == first_fragment_index and (gate is None or not gate.wait(timeout=10)):
                break
        self.close_connection = True

    def serve_image(self, runtime: str) -> None:
        if self.headers.get("Authorization") != f"Bearer {PROVIDER_KEY}":
            self.send_error(401)
            return
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        capture, events = browser_image.provider_reply(body)
        with self.lock:
            self.received.append({
                "runtime": runtime, "provider": browser_image.PROVIDER, "operation": "responses",
                "authorized": True, "request": capture,
            })
        self.send_event_stream(b"".join(sse(event, event["type"]) for event in events))

    def serve_catalog_text(self, runtime: str, name: str, operation: str) -> None:
        case = catalog_text.CASES.get(name)
        if case is None:
            self.send_error(404)
            return
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        expected_credential = f"Bearer {PROVIDER_KEY}" if case.bearer else None
        credential = self.headers.get("Authorization")
        authorized = credential == expected_credential
        capture = {
            "runtime": runtime, "catalog_text": name, "operation": operation,
            "authorized": authorized, "request": catalog_text.capture_request(body),
        }
        with self.lock:
            self.received.append(capture)
        if operation != case.operation:
            self.send_error(404)
            return
        if not authorized:
            self.send_error(401)
            return
        if case.responses:
            events = catalog_text.responses_events(body["model"], FRAGMENTS, INPUT_TOKENS, OUTPUT_TOKENS)
            payload = b"".join(sse(event, event["type"]) for event in events)
        else:
            payload = b"".join(chat_events(body["model"]))
        self.send_event_stream(payload)

    def send_event_stream(self, payload: bytes) -> None:
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(payload)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(payload)
        self.close_connection = True


def receive_event_stream(
    client: httpx.Client, path: str, *, after_sequence: int = 0,
    release: tuple[str, str] | None = None,
) -> list[dict]:
    with client.stream("GET", path + "/events", params={"after_sequence": after_sequence}) as response:
        response.raise_for_status()
        assert response.headers["Content-Type"].startswith("text/event-stream")
        events = []
        fields = {}
        for line in response.iter_lines():
            if line:
                field, _, value = line.partition(":")
                if field in {"id", "event", "data"}:
                    fields[field] = value.lstrip()
            elif "data" in fields:
                event = json.loads(fields["data"])
                assert event["kind"] == fields["event"]
                assert event["sequence"] == int(fields["id"])
                if (
                    release is not None and event["kind"] == "message"
                    and event["message"]["type"] == "text" and event["message"]["content"]
                ):
                    runtime, provider = release
                    httpx.post(
                        f"http://127.0.0.1:{PROVIDER_PORT}/release/{runtime}/{provider}",
                        trust_env=False,
                    ).raise_for_status()
                    release = None
                events.append(event)
                fields.clear()
        return events


def streamed_text(events: list[dict]) -> str:
    fragments = {}
    for event in events:
        message = event["message"]
        if message["type"] != "text":
            continue
        key = message.get("stream_id") or event["sequence"]
        previous = "" if message.get("stream_mode") == "snapshot" else fragments.get(key, "")
        fragments[key] = previous + message["content"]
    return "".join(fragments.values())


def wait_for_backend(port: int) -> None:
    with httpx.Client(base_url=f"http://127.0.0.1:{port}", timeout=2, trust_env=False) as client:
        deadline = time.monotonic() + 90
        while time.monotonic() < deadline:
            try:
                # The actual requests below verify the DB and inference worker. The
                # full readiness check also waits for unrelated background services.
                if client.get("/api/health/live").is_success:
                    return
            except httpx.TransportError:
                pass
            time.sleep(0.25)
    raise AssertionError(f"Test API on port {port} did not start responding")


def text_parameters(provider: str, *, interrupted: bool) -> dict[str, int | float]:
    # Exercise the REST default on GPT-4.1, and retain explicit sampling cases.
    if provider == "chat" and not interrupted:
        return {"max_tokens": LIMIT}
    return {"temperature": 0.2, "max_tokens": LIMIT}


def exercise(runtime: str, models: dict[str, int]) -> dict:
    port = PORTS[runtime]
    wait_for_backend(port)
    with httpx.Client(
        base_url=f"http://127.0.0.1:{port}/api/llm/openai",
        headers={"Authorization": f"Bearer {TOKEN}"},
        timeout=30, trust_env=False,
    ) as client:
        results = {}
        for name in MODELS:
            for interrupted in (False, True):
                prompt = INTERRUPT_PROMPT if interrupted else PROMPT
                payload = {
                    "schema_version": "galaris.text-inference-request/v1",
                    "llm_id": models[f"{runtime}/{name}"], "prompt": prompt,
                    "system_prompt": SYSTEM_PROMPT, "purpose": "lab.mechanism_run",
                    "parameters": text_parameters(name, interrupted=interrupted),
                    "request_limit": 1, "count_tokens_before_request": False,
                }
                if not interrupted and name == "chat":
                    origin_field = "work_id" if runtime == "rust" else "task_id"
                    rejected = {**payload, origin_field: "00000000-0000-0000-0000-000000000001"}
                    assert client.post("/inferences", json=rejected).status_code == 403
                    assert client.post("/inferences", json=payload, headers={
                        "Authorization": f"Bearer {DENIED_TOKEN}"
                    }).status_code == 403
                    assert client.post("/inferences", json=payload, headers={
                        "Authorization": ""
                    }).status_code == 401
                submitted = client.post("/inferences", json=payload)
                assert submitted.status_code == 202, (runtime, submitted.text)
                path = "/inferences/" + submitted.json()["id"]
                events = receive_event_stream(
                    client, path, release=None if interrupted else (runtime, name),
                )
                sequences = [event["sequence"] for event in events]
                assert sequences == sorted(set(sequences)), (runtime, sequences)
                assert [event["kind"] for event in events].count("result") == 1
                assert events[-1]["kind"] == "result"
                expected_stream = FRAGMENTS[0] if interrupted else EXPECTED_TEXT
                assert streamed_text(events[:-1]) == expected_stream, (runtime, name, interrupted, events)
                terminal = events[-1]["result"]
                snapshot = client.get(path).raise_for_status().json()
                assert snapshot["request"]["parameters"] == payload["parameters"]
                expected_status = "failed" if interrupted else "completed"
                assert snapshot["status"] == expected_status, (runtime, snapshot)
                assert len(snapshot["attempts"]) == 1
                assert snapshot["attempts"][0]["result"] == terminal
                assert terminal["success"] is (not interrupted)
                assert receive_event_stream(client, path, after_sequence=sequences[-2]) == events[-1:]
                assert receive_event_stream(client, path, after_sequence=sequences[-1]) == []
                if not interrupted:
                    assert terminal["result"] == EXPECTED_TEXT
                    usage = terminal["usage"]
                    assert usage["input_tokens"] == INPUT_TOKENS
                    assert usage["output_tokens"] == OUTPUT_TOKENS
                    assert math.isclose(terminal["cost"], EXPECTED_COST, abs_tol=1e-10)
                    assert math.isclose(snapshot["cost"], EXPECTED_COST, abs_tol=1e-10)
                    results[name] = (
                        terminal["result"], usage["input_tokens"], usage["output_tokens"],
                    )
                forbidden = client.get(path, headers={"Authorization": f"Bearer {OTHER_TOKEN}"})
                assert forbidden.status_code == 404, (runtime, forbidden.text)
        for name in ("chat", "anthropic"):
            structured.verify(
                client, models[f"{runtime}/{name}"], receive_event_stream,
                input_tokens=INPUT_TOKENS, output_tokens=OUTPUT_TOKENS, cost=EXPECTED_COST,
                include_corrections=name == "chat",
            )
        return results


def exercise_catalog_text(runtime: str, ids: dict[str, int]) -> list[tuple[str, str]]:
    failures = []
    with httpx.Client(
        base_url=f"http://127.0.0.1:{PORTS[runtime]}/api/llm/openai",
        headers={"Authorization": f"Bearer {TOKEN}"},
        timeout=30, trust_env=False,
    ) as client:
        for name, case in catalog_text.CASES.items():
            payload = {
                "schema_version": "galaris.text-inference-request/v1",
                "llm_id": ids[f"{runtime}/{catalog_text.slug(name)}"],
                "prompt": PROMPT, "system_prompt": SYSTEM_PROMPT, "purpose": "lab.mechanism_run",
                "parameters": {"temperature": 0.2, "max_tokens": LIMIT},
                "request_limit": 1, "count_tokens_before_request": False,
            }
            if case.effort is not None:
                payload["reasoning_effort"] = case.effort
            try:
                submitted = client.post("/inferences", json=payload).raise_for_status()
                assert submitted.status_code == 202, submitted.text
                path = "/inferences/" + submitted.json()["id"]
                events = receive_event_stream(client, path)
                assert events and events[-1]["kind"] == "result", events
                assert sum(event["kind"] == "result" for event in events) == 1, events
                result = events[-1]["result"]
                assert result["success"] and result["result"] == EXPECTED_TEXT, result
                assert streamed_text(events[:-1]) == EXPECTED_TEXT, events
                usage = result["usage"]
                assert (usage["input_tokens"], usage["output_tokens"]) == (INPUT_TOKENS, OUTPUT_TOKENS), usage
                assert math.isclose(result["cost"], EXPECTED_COST, abs_tol=1e-10), result
                snapshot = client.get(path).raise_for_status().json()
                assert snapshot["status"] == "completed" and len(snapshot["attempts"]) == 1, snapshot
                assert snapshot["attempts"][0]["result"] == result, snapshot
            except (AssertionError, httpx.HTTPError) as error:
                failures.append((runtime, f"{name}: {error}"))
    return failures


def verify(reference_only: bool) -> None:
    chosen = ["python"] if reference_only else list(PORTS)
    if not reference_only:
        # Both disposable databases were converged by their own DbAdmin before
        # startup. Compare their active schema before exercising the APIs.
        asyncio.run(verify_database_inventories())
    ids = asyncio.run(model_ids(chosen))
    actual = {runtime: exercise(runtime, ids) for runtime in chosen}
    if not reference_only:
        for scenario in ("chat", "claude-chat"):
            assert actual["python"][scenario] == actual["rust"][scenario]
    catalog_failures = [failure for runtime in chosen for failure in exercise_catalog_text(runtime, ids)]
    for runtime in chosen:
        with httpx.Client(
            base_url=f"http://127.0.0.1:{PORTS[runtime]}",
            headers={"Authorization": f"Bearer {TOKEN}"},
            timeout=30, trust_env=False,
        ) as client:
            results = decisions.exercise(client)
        asyncio.run(verify_decision_journal(runtime, results))
    browser_results = {runtime: asyncio.run(verify_browser_chat(runtime)) for runtime in chosen}
    image_results = {runtime: asyncio.run(verify_browser_image(runtime)) for runtime in chosen}
    embedding_results = {runtime: asyncio.run(verify_profile_embeddings(runtime)) for runtime in chosen}
    if not reference_only:
        assert browser_results["python"] == browser_results["rust"], browser_results
        assert image_results["python"] == image_results["rust"], image_results
        assert embedding_results["python"] == embedding_results["rust"], embedding_results
    captures = httpx.get(
        f"http://127.0.0.1:{PROVIDER_PORT}/captures", trust_env=False,
    ).raise_for_status().json()
    embedding_captures = [record for record in captures if "embedding" in record]
    embeddings.verify_wire(embedding_captures, chosen)
    captures = [record for record in captures if "embedding" not in record]
    total_calls = len(captures)
    catalog_captures = [record for record in captures if "catalog_text" in record]
    catalog_failures.extend(catalog_text.verify_wire(
        catalog_captures, chosen, system_prompt=SYSTEM_PROMPT, prompt=PROMPT, max_tokens=LIMIT,
    ))
    assert not catalog_failures, "\n" + "\n".join(f"{runtime} {failure}" for runtime, failure in catalog_failures)
    captures = [record for record in captures if "catalog_text" not in record]
    decisions.verify_wire([record for record in captures if "decision" in record], chosen)
    captures = [record for record in captures if "decision" not in record]
    browser_chat.verify_wire([record for record in captures if record["provider"] == browser_chat.PROVIDER], chosen)
    captures = [record for record in captures if record["provider"] != browser_chat.PROVIDER]
    browser_image.verify_wire([record for record in captures if record["provider"] == browser_image.PROVIDER], chosen)
    captures = [record for record in captures if record["provider"] != browser_image.PROVIDER]
    structured_captures = [record for record in captures if record["structured"]]
    expected_structured_calls = 2 * len(structured.CASES) + sum(case.calls for case in structured.CORRECTION_CASES)
    assert len(structured_captures) == len(chosen) * expected_structured_calls, structured_captures
    captures = [record for record in captures if not record["structured"]]
    assert len(captures) == len(chosen) * len(MODELS) * 2, captures
    for runtime in chosen:
        for name, model in MODELS.items():
            expected_operation = "messages" if runtime == "rust" and name == "anthropic" else "chat/completions"
            for interrupted in (False, True):
                [capture] = [
                    record for record in captures
                    if record["runtime"] == runtime and record["provider"] == name
                    and record["interrupted"] is interrupted
                ]
                prompt = INTERRUPT_PROMPT if interrupted else PROMPT
                assert capture["authorized"]
                assert capture["operation"] == expected_operation
                assert capture["request"] == {
                    "model": model, "messages": [["system", SYSTEM_PROMPT], ["user", prompt]],
                    "stream": True,
                    "temperature": text_parameters(name, interrupted=interrupted).get("temperature", 0.0),
                    "max_tokens": LIMIT,
                }, (runtime, name, capture)
            if name in ("chat", "anthropic"):
                cases = (*structured.CASES, *structured.CORRECTION_CASES) if name == "chat" else structured.CASES
                for case in cases:
                    case_captures = [
                        record for record in structured_captures
                        if record["runtime"] == runtime and record["provider"] == name
                        and record["structured"] == case.prompt
                    ]
                    assert [record["step"] for record in case_captures] == list(range(1, case.calls + 1)), case_captures
                    assert all(record["authorized"] and record["operation"] == expected_operation for record in case_captures)
                    if name == "chat":
                        assert all(record["request"]["temperature"] == 0.0 for record in case_captures), case_captures
    print(f"Verified {total_calls} physical calls, including {len(catalog_text.CASES)} catalog text routes per runtime.")
    print(f"Verified {len(embedding_captures)} additional profile embedding calls over OpenAI-compatible and Ollama routes.")
    if reference_only:
        print("Pydantic AI reference passed the synthetic inference corpus.")
        print("Python passed the published Chat PNG/JPEG, usage, and file authorization checks.")
    else:
        print("Pydantic AI and Rust matched over Chat Completions, including a Claude model.")
        print("Rust also passed the same inference guarantees over native Anthropic Messages.")
        print("Both runtimes validated fragmented structured output and rejected malformed schema or output.")
        print("Both runtimes recovered from structured validation errors and honored the physical request limit.")
        print("Both runtimes matched native profile decisions, text fallback, and refusal without fallback.")
        print("Both runtimes opened a private Chat room and showed one streamed reply in its history.")
        print("Both runtimes recovered a private Chat turn on its secondary model after a primary 429.")
        print("Both runtimes matched published Chat PNG/JPEG fingerprints, replies, usage, and file authorization.")


async def verify_decision_journal(runtime: str, results: dict[str, dict]) -> None:
    db = await connect_database(runtime)
    try:
        await decisions.verify_journal(db, results, rust=runtime == "rust")
    finally:
        await db.close()


async def verify_profile_embeddings(runtime: str) -> dict:
    db = await connect_database(runtime)
    try:
        with httpx.Client(
            base_url=f"http://127.0.0.1:{PORTS[runtime]}",
            headers={"Authorization": f"Bearer {TOKEN}"},
            timeout=30, trust_env=False,
        ) as client:
            results = await asyncio.to_thread(embeddings.exercise, client, DENIED_TOKEN)
        return {"responses": [result for _, result in results],
                "journal": await embeddings.verify_journal(db, results)}
    finally:
        await db.close()


async def verify_browser_chat(runtime: str) -> dict:
    db = await connect_database(runtime)
    try:
        token, agent_id, user_id = await browser_chat.credentials(db)

        def release() -> None:
            httpx.post(
                f"http://127.0.0.1:{PROVIDER_PORT}/release/{runtime}/{browser_chat.PROVIDER}",
                trust_env=False,
            ).raise_for_status()

        with httpx.Client(
            base_url=f"http://127.0.0.1:{PORTS[runtime]}",
            headers={"Authorization": f"Bearer {token}"},
            timeout=30, trust_env=False,
        ) as client:
            round_id, result = await asyncio.to_thread(
                browser_chat.exercise, client, agent_id, release,
                partial_text=FRAGMENTS[0], reply_text=EXPECTED_TEXT,
            )
            fallback_id, fallback_result = await asyncio.to_thread(
                browser_chat.exercise, client, agent_id, release,
                prompt=browser_chat.FALLBACK_PROMPT, label="Private parity fallback conversation",
                partial_text=browser_chat.FALLBACK_FRAGMENTS[0],
                reply_text="".join(browser_chat.FALLBACK_FRAGMENTS),
            )
        await browser_chat.verify_journal(db, round_id)
        await browser_chat.verify_fallback_journal(
            db, fallback_id, agent_id, user_id, rust=runtime == "rust",
            input_tokens=INPUT_TOKENS, output_tokens=OUTPUT_TOKENS,
        )
        return {"direct": result, "fallback": fallback_result}
    finally:
        await db.close()


async def verify_browser_image(runtime: str) -> dict:
    db = await connect_database(runtime)
    try:
        return await browser_image.exercise(db, PORTS[runtime])
    finally:
        await db.close()


async def verify_database_inventories() -> None:
    async def inventory(runtime: str) -> schema_inventory.Inventory:
        db = await connect_database(runtime)
        try:
            return await schema_inventory.read(db)
        finally:
            await db.close()

    python, rust = await asyncio.gather(inventory("python"), inventory("rust"))
    schema_inventory.compare(python, rust)


if __name__ == "__main__":
    command = sys.argv[1]
    match command:
        case "version":
            check_reference_version()
        case "seed":
            asyncio.run(seed(sys.argv[2]))
        case "provider":
            ThreadingHTTPServer(("127.0.0.1", PROVIDER_PORT), FixtureHandler).serve_forever()
        case "verify":
            verify(sys.argv[2] == "true")
        case _:
            raise SystemExit(f"Unknown parity command: {command}")
