"""Resolve the packaged Rust process interface during the backend migration."""

import asyncio
import json
import subprocess
from collections.abc import AsyncGenerator
from contextlib import asynccontextmanager
from enum import IntEnum
from pathlib import Path
from typing import Any

from loguru import logger

from core.util import as_dict


class RuntimeFeature(IntEnum):
    """First compatible revision of the historical development executables."""

    TEXT_CONFIRMATION = 1
    CHAT = 2
    TASK_READ = 3
    TASK_STREAM = 4
    CHAT_STREAM_EVENTS = 5
    PROTOCOL = 6
    CONVERSATION_READ = 7
    CONVERSATION_COMPARE = 8
    CONVERSATION_CREATE = 9
    TASK_OBJECTIVE = 10
    DISPATCH = 11
    PLANNER = 12
    TASK_TOOL_LOOP = 13
    RESPONSES_CODEC = 14
    STRUCTURED_WIRE = 15
    NATIVE_TURN = 16
    CONVERSATION_TOOLS = 17
    TASK_MCP_EFFECTS = 18
    CORE_FOUNDATIONS = 19
    INFERENCE_RECOVERY = 20
    USER_REFRESH_ROTATION = 21
    MFA_AND_ROLE_ASSIGNMENTS = 22
    HARNESS_SKILLS = 23
    DBADMIN_RUN_JOURNAL = 24
    HARNESS_EXTERNAL_READS = 25
    USER_SESSION_RETENTION = 26
    MCP_HTTP_TRANSPORT = 27
    DBADMIN_ATLAS_TARGET = 28
    DBADMIN_CATALOG_TYPES = 29
    DBADMIN_ATLAS_EXECUTION = 30
    MCP_TOOL_DISCOVERY = 31
    MCP_TOOL_INVOCATION = 32
    PLUGIN_VERIFICATION = 33
    PLUGIN_REGISTRY = 34
    PLUGIN_REGISTRY_READ = 35
    PLUGIN_WASM_PREVIEW = 36
    PLUGIN_PROVIDER_PROFILE = 37
    PLUGIN_FILE_PROVIDER = 38
    DOCUMENT_CODEC = 39
    PLUGIN_WASM_DOCUMENT = 40
    PLUGIN_REMOTE_CATALOGUE = 41
    PLUGIN_MANIFEST = 42
    PLUGIN_NATIVE_EXECUTION = 43
    PLUGIN_PUBLICATION = 44
    SERVICE_CATALOG_YAML = 45
    INFERENCE_JOURNAL = 46
    INFERENCE_CURSOR = 47
    INFERENCE_LIFECYCLE = 48
    INFERENCE_ADMISSION = 49
    PHYSICAL_CALL_LIFECYCLE = 50
    PHYSICAL_CALL_INCIDENTS = 51
    PHYSICAL_CALL_ADMISSION = 52
    SCOPED_CALL_ADMISSION = 53
    CONVERSATION_CALL_ADMISSION = 54
    CONVERSATION_CHECKPOINT_CODEC = 55
    CONVERSATION_CHECKPOINT_WRITE = 56
    TASK_RUN_WRITE = 57
    TASK_RUN_CONTROL = 58
    TASK_LIVE_PROJECTION = 59
    TASK_SCHEDULER = 60
    TASK_SCHEDULER_OUTCOME = 61
    TASK_WORKFLOW_OPERATION = 62
    TASK_TREE_CONTROL = 63
    TASK_MANUAL_RETRY = 64
    TASK_CHECKPOINT_POLICY = 65
    HARNESS_CHECKPOINT_POLICY = 66
    HARNESS_LOOP_REPLAY = 67
    TASK_PRIVATE_CHECKPOINT = 68
    TASK_EFFECT_CONTROL = 69
    CONVERSATION_EFFECT_CONTROL = 70
    CONVERSATION_REPLY_PROJECTION = 71
    CONVERSATION_TURN_ADMISSION = 72
    CONVERSATION_SCHEDULER = 73
    CONVERSATION_SCHEDULER_CHECKPOINTS = 74
    MESSENGER_CONTACT_AUTHORITY = 75
    MESSENGER_INHERITED_IDENTITY = 76
    MAIL_INBOUND_RECEIPTS = 77
    MAIL_COMMITTED_FUNCTION_POLICY = 78
    SERVICE_AUTHORIZATION_STORAGE = 79
    DEFERRED_AUTHORIZATION_CLAIM = 80
    DEFERRED_CONFIGURATION_REVISION = 81
    SERVICE_AUTHORIZATION_OUTBOX = 82
    DURABLE_PROTOCOL_CODEC = 83
    TEXT_WIRE = 84
    STRUCTURED_OUTPUT = 85
    SCOPED_STRUCTURED_OUTPUT = 86
    RECORDING_TOOL_LOOP = 87
    CONVERSATION_PROCESS_EVIDENCE = 88
    CONVERSATION_PROFILE_FALLBACK = 89
    CONVERSATION_REPLY_PROFILE = 90
    OPENAI_RESPONSES_TURNS = 91
    OPENAI_WIRE_PROFILE = 92
    PROVIDER_WIRE_PROFILE = 93
    PROVIDER_ENDPOINT_PROFILES = 94
    INFERENCE_TRANSCRIPT = 95
    SKILL_GUIDE = INFERENCE_TRANSCRIPT
    MCP_PINNED_DISCOVERY = INFERENCE_TRANSCRIPT
    PRODUCTION_EMBEDDED_HARNESS = 96
    INTERNAL_CHECKPOINT_REPAIR = PRODUCTION_EMBEDDED_HARNESS
    PROCESS_CONVERGENCE = PRODUCTION_EMBEDDED_HARNESS
    TASK_PLAN_INSTALL = PRODUCTION_EMBEDDED_HARNESS
    TASK_PROTOCOL_FALLBACK = PRODUCTION_EMBEDDED_HARNESS
    LLM_PROFILE_BOOTSTRAP = PRODUCTION_EMBEDDED_HARNESS
    TASK_PLAN_LEAF_ACTIVATION = PRODUCTION_EMBEDDED_HARNESS
    PARAMETER_BOOTSTRAP_IDENTITY = PRODUCTION_EMBEDDED_HARNESS
    AUTHORIZE_ROLE_PRIVILEGES = PRODUCTION_EMBEDDED_HARNESS
    LIVE_CHAT_PROVIDER_TRANSPORT = PRODUCTION_EMBEDDED_HARNESS
    PROFILED_CHAT_LOOP = PRODUCTION_EMBEDDED_HARNESS
    STORAGE_RECONCILERS = PRODUCTION_EMBEDDED_HARNESS
    TASK_CALL_RECOVERY = PRODUCTION_EMBEDDED_HARNESS
    BRIDGED_RESPONSES_TRANSPORT = PRODUCTION_EMBEDDED_HARNESS
    POSTGRES_NOTIFICATIONS = PRODUCTION_EMBEDDED_HARNESS
    PARAMS_LIST = PRODUCTION_EMBEDDED_HARNESS
    RECORDING_STRUCTURED_OUTPUT = PRODUCTION_EMBEDDED_HARNESS
    MCP_HTTP_SESSIONS = PRODUCTION_EMBEDDED_HARNESS
    PORTABLE_RESPONSES_REPLAY = PRODUCTION_EMBEDDED_HARNESS
    TASK_PROFILE_FALLBACK = PRODUCTION_EMBEDDED_HARNESS
    SOCKET_AVATAR_STREAM = PRODUCTION_EMBEDDED_HARNESS
    AUTHORIZE_ASSIGNMENT_DELETE = PRODUCTION_EMBEDDED_HARNESS
    USER_BROWSER_SESSIONS = PRODUCTION_EMBEDDED_HARNESS
    MCP_SSE_TRANSPORT = PRODUCTION_EMBEDDED_HARNESS
    STORAGE_DERIVATIVE_PUBLICATION = PRODUCTION_EMBEDDED_HARNESS
    LEGACY_TASK_COMPLETION = PRODUCTION_EMBEDDED_HARNESS
    TASK_SECONDARY_PROTOCOL_FALLBACK = 97
    PARAMETER_BOOTSTRAP_DECLARATIONS = TASK_SECONDARY_PROTOCOL_FALLBACK
    MCP_STDIO_TRANSPORT = TASK_SECONDARY_PROTOCOL_FALLBACK
    TASK_PLAN_MATERIALIZATION = TASK_SECONDARY_PROTOCOL_FALLBACK
    DOCUMENT_EFFECTIVE_ACCESS = TASK_SECONDARY_PROTOCOL_FALLBACK
    BUILTIN_SERVICE_DATASETS = TASK_SECONDARY_PROTOCOL_FALLBACK
    TASK_PLAN_GROUP_BOOTSTRAP = TASK_SECONDARY_PROTOCOL_FALLBACK
    DOCUMENT_SHARING_INHERITANCE = TASK_SECONDARY_PROTOCOL_FALLBACK
    NATIVE_DBADMIN_CATALOGUES = 98
    PROCESS_TECHNICAL_RETIREMENT = NATIVE_DBADMIN_CATALOGUES
    DOCUMENT_SHARING_CATALOGUE = NATIVE_DBADMIN_CATALOGUES
    BUILTIN_SERVICE_CONNECTIONS = NATIVE_DBADMIN_CATALOGUES
    SKILL_BOOTSTRAP = NATIVE_DBADMIN_CATALOGUES
    TASK_PLAN_RECURSIVE_BOOTSTRAP = 99
    TASK_PLAN_DESCENDANT_MATERIALIZATION = 100
    SERVICE_NAMING_MIGRATION = 101
    TASK_PLAN_INITIAL_COLLECTION_WAVE = 102
    TASK_PLAN_NEXT_COLLECTION_WAVE = 103
    LEGACY_TEXT_TASK_ADMISSION_CAS = 104
    TASK_PLAN_FINALIZE_SUCCESS = 105
    LEGACY_LOCAL_READ_TASK_ADMISSION_CAS = 106
    PROCESS_DOCUMENT_ANALYSIS_MIGRATION = 107
    TASK_PLAN_ADVANCE_LEAF = 108
    SKILL_LEARNING_FILE_WRITER = 109
    FILE_SHARE_ROOT_TITLE_PUBLICATION = 110
    TASK_EDITORIAL_PLAIN = 111
    TASK_PLAN_BLOCKED_RECOVERY = 112
    LEGACY_PNG_TASK_COMPLETION = 113
    PROCESS_LEGACY_DEFINITION_STORAGE = 114
    SKILL_LEARNING_TRANSFER = 115
    VOICE_SECONDARY_PROTOCOL_FALLBACK = 116
    LEGACY_PNG_GROUP_TASK_COMPLETION = 117
    LEGACY_PLAN_LEAF_TASK_ADMISSION = 118
    LEGACY_MIXED_DOCUMENT_IMAGE_TASK_COMPLETION = 119
    AGENT_EDITORIAL_HTML = 120
    LEGACY_DIRECT_DISPATCH_ADMISSION = 121
    MESSENGER_CONTACT_REPLAY = 122
    LEGACY_GALARIS_SKILL_TASK_ADMISSION = 123
    LEGACY_GALARIS_SKILL_PLAN_LEAF = 124
    MESSENGER_MAIL_CONTACT_REPLAY = 125
    LEGACY_GALARIS_SKILL_LOCAL_READ_TASK_ADMISSION = 126
    MESSENGER_TELEGRAM_CONTACT_REPLAY = 127
    LEGACY_GALARIS_SKILL_LOCAL_READ_PLAN_LEAF = 128
    SKILL_LEARNING_NATIVE_VALIDATOR = 129
    MESSENGER_OPAQUE_CONTACT_REPLAY = 130
    MESSENGER_PROVEN_INSTANCE_CONTACT_REPLAY = 131
    LEGACY_GALARIS_SKILL_FULL_LOCAL_READ_PLAN_LEAF = 132
    LEGACY_TASK_READ_COMPLETION = 133
    LEGACY_CHAT_TASK_READ_COMPLETION = 134
    LEGACY_DOCUMENT_TASK_READ_COMPLETION = 135
    LEGACY_DOCUMENT_TASK_READ_PAGE_COMPLETION = 136
    LEGACY_GALARIS_SKILL_CHAT_TASK = 137
    LEGACY_GALARIS_SKILL_CHAT_READS = 138
    REPLY_SECONDARY_PROTOCOL_FALLBACK = 139
    REPLY_RESPONSES_TO_CHAT_FALLBACK = 140


NATIVE_RUNTIME_BINARY = Path("/opt/galaris/runtime-v126/galaris-runtime")
_MAX_CORE_FRAME_BYTES = 16 * 1024 * 1024

# Keep historical development executables usable until the image is rebuilt.
_COMPATIBLE_REVISIONS: dict[Path, int] = {
    NATIVE_RUNTIME_BINARY: RuntimeFeature.REPLY_RESPONSES_TO_CHAT_FALLBACK,
    Path("/opt/galaris/runtime-v125/galaris-runtime"): RuntimeFeature.REPLY_SECONDARY_PROTOCOL_FALLBACK,
    Path("/opt/galaris/runtime-v124/galaris-runtime"): RuntimeFeature.LEGACY_GALARIS_SKILL_CHAT_READS,
    Path("/opt/galaris/runtime-v123/galaris-runtime"): RuntimeFeature.LEGACY_GALARIS_SKILL_CHAT_TASK,
    Path("/opt/galaris/runtime-v122/galaris-runtime"): RuntimeFeature.LEGACY_DOCUMENT_TASK_READ_PAGE_COMPLETION,
    Path("/opt/galaris/runtime-v121/galaris-runtime"): RuntimeFeature.LEGACY_DOCUMENT_TASK_READ_COMPLETION,
    Path("/opt/galaris/runtime-v120/galaris-runtime"): RuntimeFeature.LEGACY_CHAT_TASK_READ_COMPLETION,
    Path("/opt/galaris/runtime-v119/galaris-runtime"): RuntimeFeature.LEGACY_TASK_READ_COMPLETION,
    Path("/opt/galaris/runtime-v118/galaris-runtime"): RuntimeFeature.LEGACY_GALARIS_SKILL_FULL_LOCAL_READ_PLAN_LEAF,
    Path("/opt/galaris/runtime-v117/galaris-runtime"): RuntimeFeature.MESSENGER_PROVEN_INSTANCE_CONTACT_REPLAY,
    Path("/opt/galaris/runtime-v116/galaris-runtime"): RuntimeFeature.MESSENGER_OPAQUE_CONTACT_REPLAY,
    Path("/opt/galaris/runtime-v115/galaris-runtime"): RuntimeFeature.LEGACY_GALARIS_SKILL_LOCAL_READ_PLAN_LEAF,
    Path("/opt/galaris/runtime-v114/galaris-runtime"): RuntimeFeature.MESSENGER_TELEGRAM_CONTACT_REPLAY,
    Path("/opt/galaris/runtime-v113/galaris-runtime"): RuntimeFeature.LEGACY_GALARIS_SKILL_LOCAL_READ_TASK_ADMISSION,
    Path("/opt/galaris/runtime-v112/galaris-runtime"): RuntimeFeature.MESSENGER_MAIL_CONTACT_REPLAY,
    Path("/opt/galaris/runtime-v111/galaris-runtime"): RuntimeFeature.LEGACY_GALARIS_SKILL_PLAN_LEAF,
    Path("/opt/galaris/runtime-v110/galaris-runtime"): RuntimeFeature.LEGACY_GALARIS_SKILL_TASK_ADMISSION,
    Path("/opt/galaris/runtime-v109/galaris-runtime"): RuntimeFeature.MESSENGER_CONTACT_REPLAY,
    Path("/opt/galaris/runtime-v108/galaris-runtime"): RuntimeFeature.LEGACY_DIRECT_DISPATCH_ADMISSION,
    Path("/opt/galaris/runtime-v107/galaris-runtime"): RuntimeFeature.AGENT_EDITORIAL_HTML,
    Path("/opt/galaris/runtime-v106/galaris-runtime"): RuntimeFeature.LEGACY_MIXED_DOCUMENT_IMAGE_TASK_COMPLETION,
    Path("/opt/galaris/runtime-v105/galaris-runtime"): RuntimeFeature.LEGACY_PNG_GROUP_TASK_COMPLETION,
    Path("/opt/galaris/runtime-v104/galaris-runtime"): RuntimeFeature.SKILL_LEARNING_TRANSFER,
    Path("/opt/galaris/runtime-v103/galaris-runtime"): RuntimeFeature.PROCESS_LEGACY_DEFINITION_STORAGE,
    Path("/opt/galaris/runtime-v102/galaris-runtime"): RuntimeFeature.LEGACY_PNG_TASK_COMPLETION,
    Path("/opt/galaris/runtime-v101/galaris-runtime"): RuntimeFeature.TASK_PLAN_BLOCKED_RECOVERY,
    Path("/opt/galaris/runtime-v100/galaris-runtime"): RuntimeFeature.FILE_SHARE_ROOT_TITLE_PUBLICATION,
    Path("/opt/galaris/runtime-v99/galaris-runtime"): RuntimeFeature.SKILL_LEARNING_FILE_WRITER,
    Path("/opt/galaris/runtime-v98/galaris-runtime"): RuntimeFeature.TASK_PLAN_ADVANCE_LEAF,
    Path("/opt/galaris/runtime-v97/galaris-runtime"): RuntimeFeature.PROCESS_DOCUMENT_ANALYSIS_MIGRATION,
    Path("/opt/galaris/runtime-v96/galaris-runtime"): RuntimeFeature.LEGACY_LOCAL_READ_TASK_ADMISSION_CAS,
    Path("/opt/galaris/runtime-v95/galaris-runtime"): RuntimeFeature.TASK_PLAN_FINALIZE_SUCCESS,
    Path("/opt/galaris/runtime-v94/galaris-runtime"): RuntimeFeature.LEGACY_TEXT_TASK_ADMISSION_CAS,
    Path("/opt/galaris/runtime-v93/galaris-runtime"): RuntimeFeature.TASK_PLAN_NEXT_COLLECTION_WAVE,
    Path("/opt/galaris/runtime-v92/galaris-runtime"): RuntimeFeature.TASK_PLAN_INITIAL_COLLECTION_WAVE,
    Path("/opt/galaris/runtime-v91/galaris-runtime"): RuntimeFeature.SERVICE_NAMING_MIGRATION,
    Path("/opt/galaris/runtime-v90/galaris-runtime"): RuntimeFeature.TASK_PLAN_DESCENDANT_MATERIALIZATION,
    Path("/opt/galaris/runtime-v89/galaris-runtime"): RuntimeFeature.TASK_PLAN_RECURSIVE_BOOTSTRAP,
    Path("/opt/galaris/runtime-v88/galaris-runtime"): RuntimeFeature.NATIVE_DBADMIN_CATALOGUES,
    Path("/opt/galaris/runtime-v87/galaris-runtime"): RuntimeFeature.TASK_SECONDARY_PROTOCOL_FALLBACK,
    Path("/opt/galaris/runtime-v86/galaris-runtime"): RuntimeFeature.PRODUCTION_EMBEDDED_HARNESS,
    Path("/opt/galaris/runtime-v85/galaris-runtime"): RuntimeFeature.INFERENCE_TRANSCRIPT,
    Path("/opt/galaris/runtime-v84/galaris-runtime"): RuntimeFeature.PROVIDER_ENDPOINT_PROFILES,
    Path("/opt/galaris/runtime-v83/galaris-runtime"): RuntimeFeature.PROVIDER_WIRE_PROFILE,
    Path("/opt/galaris/runtime-v82/galaris-runtime"): RuntimeFeature.OPENAI_WIRE_PROFILE,
    Path("/opt/galaris/runtime-v81/galaris-runtime"): RuntimeFeature.OPENAI_RESPONSES_TURNS,
    Path("/opt/galaris/runtime-v80/galaris-runtime"): RuntimeFeature.CONVERSATION_REPLY_PROFILE,
    Path("/opt/galaris/runtime-v79/galaris-runtime"): RuntimeFeature.CONVERSATION_PROFILE_FALLBACK,
    Path("/opt/galaris/runtime-v78/galaris-runtime"): RuntimeFeature.CONVERSATION_PROCESS_EVIDENCE,
    Path("/opt/galaris/runtime-v77/galaris-runtime"): RuntimeFeature.RECORDING_TOOL_LOOP,
    Path("/opt/galaris/runtime-v76/galaris-runtime"): RuntimeFeature.SCOPED_STRUCTURED_OUTPUT,
    Path("/opt/galaris/runtime-v75/galaris-runtime"): RuntimeFeature.STRUCTURED_OUTPUT,
    Path("/opt/galaris/runtime-v74/galaris-runtime"): RuntimeFeature.TEXT_WIRE,
    Path("/opt/galaris/runtime-v73/galaris-runtime"): RuntimeFeature.DURABLE_PROTOCOL_CODEC,
    Path("/opt/galaris/runtime-v72/galaris-runtime"): RuntimeFeature.SERVICE_AUTHORIZATION_OUTBOX,
    Path("/opt/galaris/runtime-v71/galaris-runtime"): RuntimeFeature.DEFERRED_CONFIGURATION_REVISION,
    Path("/opt/galaris/runtime-v70/galaris-runtime"): RuntimeFeature.DEFERRED_AUTHORIZATION_CLAIM,
    Path("/opt/galaris/runtime-v69/galaris-runtime"): RuntimeFeature.SERVICE_AUTHORIZATION_STORAGE,
    Path("/opt/galaris/runtime-v68/galaris-runtime"): RuntimeFeature.MAIL_COMMITTED_FUNCTION_POLICY,
    Path("/opt/galaris/runtime-v67/galaris-runtime"): RuntimeFeature.MAIL_INBOUND_RECEIPTS,
    Path("/opt/galaris/runtime-v66/galaris-runtime"): RuntimeFeature.MESSENGER_INHERITED_IDENTITY,
    Path("/opt/galaris/runtime-v65/galaris-runtime"): RuntimeFeature.MESSENGER_CONTACT_AUTHORITY,
    Path("/opt/galaris/runtime-v64/galaris-runtime"): RuntimeFeature.CONVERSATION_SCHEDULER_CHECKPOINTS,
    Path("/opt/galaris/runtime-v63/galaris-runtime"): RuntimeFeature.CONVERSATION_SCHEDULER,
    Path("/opt/galaris/runtime-v62/galaris-runtime"): RuntimeFeature.CONVERSATION_TURN_ADMISSION,
    Path("/opt/galaris/runtime-v61/galaris-runtime"): RuntimeFeature.CONVERSATION_REPLY_PROJECTION,
    Path("/opt/galaris/runtime-v60/galaris-runtime"): RuntimeFeature.CONVERSATION_EFFECT_CONTROL,
    Path("/opt/galaris/runtime-v59/galaris-runtime"): RuntimeFeature.TASK_EFFECT_CONTROL,
    Path("/opt/galaris/runtime-v58/galaris-runtime"): RuntimeFeature.TASK_PRIVATE_CHECKPOINT,
    Path("/opt/galaris/runtime-v57/galaris-runtime"): RuntimeFeature.HARNESS_LOOP_REPLAY,
    Path("/opt/galaris/runtime-v56/galaris-runtime"): RuntimeFeature.HARNESS_CHECKPOINT_POLICY,
    Path("/opt/galaris/runtime-v55/galaris-runtime"): RuntimeFeature.TASK_CHECKPOINT_POLICY,
    Path("/opt/galaris/runtime-v54/galaris-runtime"): RuntimeFeature.TASK_MANUAL_RETRY,
    Path("/opt/galaris/runtime-v53/galaris-runtime"): RuntimeFeature.TASK_TREE_CONTROL,
    Path("/opt/galaris/runtime-v52/galaris-runtime"): RuntimeFeature.TASK_WORKFLOW_OPERATION,
    Path("/opt/galaris/runtime-v51/galaris-runtime"): RuntimeFeature.TASK_SCHEDULER_OUTCOME,
    Path("/opt/galaris/runtime-v50/galaris-runtime"): RuntimeFeature.TASK_SCHEDULER,
    Path("/opt/galaris/runtime-v49/galaris-runtime"): RuntimeFeature.TASK_LIVE_PROJECTION,
    Path("/opt/galaris/runtime-v48/galaris-runtime"): RuntimeFeature.TASK_RUN_CONTROL,
    Path("/opt/galaris/runtime-v47/galaris-runtime"): RuntimeFeature.TASK_RUN_WRITE,
    Path("/opt/galaris/runtime-v46/galaris-runtime"): RuntimeFeature.CONVERSATION_CHECKPOINT_WRITE,
    Path("/opt/galaris/runtime-v45/galaris-runtime"): RuntimeFeature.CONVERSATION_CHECKPOINT_CODEC,
    Path("/opt/galaris/runtime-v44/galaris-runtime"): RuntimeFeature.CONVERSATION_CALL_ADMISSION,
    Path("/opt/galaris/runtime-v43/galaris-runtime"): RuntimeFeature.SCOPED_CALL_ADMISSION,
    Path("/opt/galaris/runtime-v42/galaris-runtime"): RuntimeFeature.PHYSICAL_CALL_ADMISSION,
    Path("/opt/galaris/runtime-v41/galaris-runtime"): RuntimeFeature.PHYSICAL_CALL_INCIDENTS,
    Path("/opt/galaris/runtime-v40/galaris-runtime"): RuntimeFeature.PHYSICAL_CALL_LIFECYCLE,
    Path("/opt/galaris/runtime-v39/galaris-runtime"): RuntimeFeature.INFERENCE_ADMISSION,
    Path("/opt/galaris/runtime-v38/galaris-runtime"): RuntimeFeature.INFERENCE_LIFECYCLE,
    Path("/opt/galaris/runtime-v37/galaris-runtime"): RuntimeFeature.INFERENCE_CURSOR,
    Path("/opt/galaris/runtime-v36/galaris-runtime"): RuntimeFeature.INFERENCE_JOURNAL,
    Path("/opt/galaris/runtime-v35/galaris-runtime"): RuntimeFeature.SERVICE_CATALOG_YAML,
    Path("/opt/galaris/runtime-v34/galaris-runtime"): RuntimeFeature.PLUGIN_PUBLICATION,
    Path("/opt/galaris/runtime-v33/galaris-runtime"): RuntimeFeature.PLUGIN_NATIVE_EXECUTION,
    Path("/opt/galaris/runtime-v32/galaris-runtime"): RuntimeFeature.PLUGIN_MANIFEST,
    Path("/opt/galaris/runtime-v31/galaris-runtime"): RuntimeFeature.PLUGIN_REMOTE_CATALOGUE,
    Path("/opt/galaris/runtime-v30/galaris-runtime"): RuntimeFeature.PLUGIN_WASM_DOCUMENT,
    Path("/opt/galaris/runtime-v29/galaris-runtime"): RuntimeFeature.DOCUMENT_CODEC,
    Path("/opt/galaris/runtime-v28/galaris-runtime"): RuntimeFeature.PLUGIN_FILE_PROVIDER,
    Path("/opt/galaris/runtime-v27/galaris-runtime"): RuntimeFeature.PLUGIN_PROVIDER_PROFILE,
    Path("/opt/galaris/runtime-v26/galaris-runtime"): RuntimeFeature.PLUGIN_WASM_PREVIEW,
    Path("/opt/galaris/runtime-v25/galaris-runtime"): RuntimeFeature.PLUGIN_REGISTRY_READ,
    Path("/opt/galaris/runtime-v24/galaris-runtime"): RuntimeFeature.PLUGIN_REGISTRY,
    Path("/opt/galaris/runtime-v23/galaris-runtime"): RuntimeFeature.PLUGIN_VERIFICATION,
    Path("/opt/galaris/runtime-v22/galaris-runtime"): RuntimeFeature.MCP_TOOL_INVOCATION,
    Path("/opt/galaris/runtime-v21/galaris-runtime"): RuntimeFeature.MCP_TOOL_DISCOVERY,
    Path("/opt/galaris/runtime-v20/galaris-runtime"): RuntimeFeature.DBADMIN_ATLAS_EXECUTION,
    Path("/opt/galaris/runtime-v19/galaris-runtime"): RuntimeFeature.DBADMIN_CATALOG_TYPES,
    Path("/opt/galaris/runtime-v18/galaris-runtime"): RuntimeFeature.DBADMIN_ATLAS_TARGET,
    Path("/opt/galaris/runtime-v17/galaris-runtime"): RuntimeFeature.MCP_HTTP_TRANSPORT,
    Path("/opt/galaris/runtime-v16/galaris-runtime"): RuntimeFeature.USER_SESSION_RETENTION,
    Path("/opt/galaris/runtime-v15/galaris-runtime"): RuntimeFeature.HARNESS_EXTERNAL_READS,
    Path("/opt/galaris/runtime-v14/galaris-runtime"): RuntimeFeature.DBADMIN_RUN_JOURNAL,
    Path("/opt/galaris/runtime-v13/galaris-runtime"): RuntimeFeature.HARNESS_SKILLS,
    Path("/opt/galaris/runtime-v12/galaris-runtime"): RuntimeFeature.MFA_AND_ROLE_ASSIGNMENTS,
    Path("/opt/galaris/runtime-v11/galaris-runtime"): RuntimeFeature.USER_REFRESH_ROTATION,
    Path("/opt/galaris/runtime-v10/galaris-runtime"): RuntimeFeature.INFERENCE_RECOVERY,
    Path("/opt/galaris/runtime-v9/galaris-runtime"): RuntimeFeature.CORE_FOUNDATIONS,
    Path("/opt/galaris/runtime-v8/galaris-runtime"): RuntimeFeature.TASK_MCP_EFFECTS,
    Path("/opt/galaris/runtime-v7/galaris-runtime"): RuntimeFeature.CONVERSATION_TOOLS,
    Path("/opt/galaris/runtime-v6/galaris-runtime"): RuntimeFeature.NATIVE_TURN,
    Path("/opt/galaris/runtime-v5/galaris-runtime"): RuntimeFeature.STRUCTURED_WIRE,
    Path("/opt/galaris/runtime-v4/galaris-runtime"): RuntimeFeature.RESPONSES_CODEC,
    Path("/opt/galaris/runtime-v3/galaris-runtime"): RuntimeFeature.TASK_TOOL_LOOP,
    Path("/opt/galaris/runtime-v2/galaris-runtime"): RuntimeFeature.PLANNER,
    Path("/opt/galaris/runtime-v1/galaris-runtime"): RuntimeFeature.DISPATCH,
    **{Path(f"/opt/galaris-rust-task-pilot-v{revision}"): revision for revision in range(11, 1, -1)},
    Path("/opt/galaris-rust-task-pilot"): 1,
}


def runtime_supports(binary: Path, feature: RuntimeFeature) -> bool:
    return _COMPATIBLE_REVISIONS.get(binary, 0) >= feature


def runtime_binary(feature: RuntimeFeature = RuntimeFeature.TEXT_CONFIRMATION) -> Path | None:
    return next((
        binary for binary in _COMPATIBLE_REVISIONS
        if runtime_supports(binary, feature) and binary.is_file()
    ), None)


def run_core_rule(
    command: str, payload: dict[str, Any], *, feature: RuntimeFeature = RuntimeFeature.CORE_FOUNDATIONS,
    binary_inputs: tuple[bytes, ...] = (),
    timeout: float = 5,
    max_attachment_bytes: int = _MAX_CORE_FRAME_BYTES,
) -> bytes:
    """Run a bounded command of the packaged core runtime."""
    binary = runtime_binary(feature)
    if binary is None:
        raise RuntimeError(f"Native core runtime unavailable for {command}")
    frame = json.dumps(payload, ensure_ascii=False).encode() + b"\n"
    if len(frame) > _MAX_CORE_FRAME_BYTES:
        raise RuntimeError(f"Native core command {command} input exceeds the frame limit")
    if sum(map(len, binary_inputs)) > max_attachment_bytes:
        raise RuntimeError(f"Native core command {command} attachments exceed the byte limit")
    try:
        result = subprocess.run(
            (str(binary), command), input=b"".join((frame, *binary_inputs)),
            capture_output=True, timeout=timeout, env={}, check=False,
        )
    except subprocess.TimeoutExpired as exc:
        raise RuntimeError(f"Native core command {command} timed out") from exc
    if result.returncode:
        diagnostic = result.stderr.decode(errors="replace").strip()[-1000:]
        raise RuntimeError(f"Native core command {command} exited {result.returncode}: {diagnostic}")
    return result.stdout


def kill_native_process(process: asyncio.subprocess.Process) -> None:
    if process.returncode is not None:
        return
    try:
        process.kill()
    except ProcessLookupError:
        pass


async def stop_native_process(process: asyncio.subprocess.Process) -> None:
    if process.returncode is not None:
        return
    kill_native_process(process)
    # Drain the bounded pipe after killing the child. Waiting first can
    # block when asyncio paused reads while the consumer was behind.
    await process.communicate()


async def capture_native_command(
    binary: str | Path, command: str, frame: bytes, *,
    env: dict[str, str], timeout: float | None, termination_grace: float = 0.0,
) -> tuple[int, bytes, bytes]:
    """Run a native command with one input frame and capture both output streams."""
    process = await asyncio.create_subprocess_exec(
        str(binary), command,
        stdin=asyncio.subprocess.PIPE,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE,
        env=env,
    )
    try:
        async with asyncio.timeout(timeout):
            output, stderr = await process.communicate(frame)
    finally:
        try:
            if termination_grace and process.returncode is None:
                # Commands that own a child can reap it before the forced stop.
                try:
                    process.terminate()
                    async with asyncio.timeout(termination_grace):
                        await process.communicate()
                except (ProcessLookupError, TimeoutError):
                    pass
                except OSError as exc:
                    logger.error("Native {} graceful termination failed: {}", command, exc)
        finally:
            try:
                await stop_native_process(process)
            except OSError as exc:
                logger.error("Native {} process cleanup failed: {}", command, exc)
    assert process.returncode is not None
    return process.returncode, output, stderr


class NativeProcess:
    def __init__(self, process: asyncio.subprocess.Process, binary: Path) -> None:
        assert process.stdin is not None and process.stdout is not None
        self.process, self.writer, self.reader = process, process.stdin, process.stdout
        self.binary = binary

    async def send(self, frame: dict[str, Any]) -> None:
        async with asyncio.timeout(5):
            self.writer.write(json.dumps(frame, ensure_ascii=False).encode() + b"\n")
            await self.writer.drain()

    async def receive(self, *kinds: str, timeout: float | None = 5) -> dict[str, Any]:
        async with asyncio.timeout(timeout):
            line = await self.reader.readline()
        if not line:
            raise RuntimeError("The Rust process closed without a response frame.")
        frame = as_dict(json.loads(line))
        if frame.get("kind") not in kinds:
            raise RuntimeError("Unexpected Rust process frame.")
        return frame

    async def wait(self) -> int:
        async with asyncio.timeout(5):
            return await self.process.wait()


@asynccontextmanager
async def native_process(
    binary: Path, command: str, *, env: dict[str, str] | None = None, inherit_stderr: bool = False,
) -> AsyncGenerator[NativeProcess, None]:
    process = await asyncio.create_subprocess_exec(
        str(binary), command, stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
        stderr=None if inherit_stderr else asyncio.subprocess.DEVNULL,
        env=env if env is not None else {}, limit=16 * 1024 * 1024,
    )
    try:
        yield NativeProcess(process, binary)
    finally:
        await stop_native_process(process)
