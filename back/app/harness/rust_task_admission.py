"""Discover the positively qualified SDK-free lane for a fresh legacy Task."""

import hashlib
import json
from collections.abc import Mapping
from pathlib import Path
from typing import Literal
from uuid import UUID

from app.agent.contracts import (
    LEGACY_TASK_LOCAL_READS, LegacyTaskCatalogue, LegacyTaskSurface, ResolvedModel, legacy_plan_local_read_names,
)
from app.console import resolve_ssh_connection
from app.file_share import ResourceContext
from app.llm import LLM, ReasoningEffort, llm_service, model_usages
from app.llm.facade import (
    portable_responses_profile, rust_openai_stateless, rust_task_protocol_fallback_statuses,
    rust_task_turn_protocol, rust_task_uses_chat_gateway,
)
from app.services.facade import local_task_read_names
from core.native_runtime import RuntimeFeature, runtime_supports

from .skills import list_runtime_skills
from .mcp_toolset import MountedMcpTools, build_mounted_mcp_client
from .rust_profile import direct_provider_endpoint, qualified_direct_text_chat
from .rust_skills import legacy_galaris_skill
from .rust_task_attachments import admitted_task_png_manifest, require_task_png_access, task_png_delivery_fingerprint


def plan_local_read_feature(names: tuple[str, ...]) -> RuntimeFeature:
    return (
        RuntimeFeature.LEGACY_GALARIS_SKILL_LOCAL_READ_PLAN_LEAF if names == ("task_get",)
        else RuntimeFeature.LEGACY_GALARIS_SKILL_FULL_LOCAL_READ_PLAN_LEAF
    )


def task_catalogue(mounted: MountedMcpTools) -> LegacyTaskCatalogue:
    definitions = mounted.definitions
    full_wire = [{
        "name": name, "description": tool.description or "", "parameters": tool.input_schema,
    } for name, tool in sorted(definitions.items())]
    canonical = json.dumps(full_wire, ensure_ascii=False, sort_keys=True, separators=(",", ":"), allow_nan=False)
    return LegacyTaskCatalogue(names=tuple(sorted(definitions)), sha256=hashlib.sha256(canonical.encode()).hexdigest())


def is_exact_local_mount(mounted: MountedMcpTools, names: tuple[str, ...]) -> bool:
    return (
        set(names) <= LEGACY_TASK_LOCAL_READS and mounted.native_names == mounted.definitions.keys() == set(names)
        and mounted.effects == dict.fromkeys(names, "read") and not mounted.external_reads
    )


async def _qualify_read_catalogue(agent_id: int, task_id: UUID, names: tuple[str, ...]) -> LegacyTaskCatalogue | None:
    mounted = await build_mounted_mcp_client(
        agent_id, task_id=task_id, allowed_tool_names=names, include_external=False,
    )
    return task_catalogue(mounted) if is_exact_local_mount(mounted, names) else None


def task_fallback_fingerprint(
    profile_id: int, model_id: int, model_code: str, model_name: str,
    provider_id: int, provider_url: str, effort: ReasoningEffort | None, protocol: Literal["chat", "responses"],
) -> str:
    """Bind the effective executor profile and one qualified native endpoint."""
    identity = ("native-task-profile/v1", profile_id, model_id, model_code, model_name, provider_id,
                provider_url, effort, protocol)
    return hashlib.sha256(json.dumps(identity, ensure_ascii=False, separators=(",", ":")).encode()).hexdigest()


def qualified_task_responses(llm: LLM, binary: Path) -> bool:
    return (
        llm.provider.catalog_code == "openai-api" and rust_openai_stateless(llm)
        and rust_task_turn_protocol(llm, binary) == "responses"
        and not rust_task_protocol_fallback_statuses(llm, binary)
    )


def qualified_direct_task_protocol(
    llm: LLM, binary: Path, effort: ReasoningEffort | None, *, allow_inactive_standby: bool = False,
) -> Literal["chat", "responses"] | None:
    """Qualify the wire for direct Tasks and ordinary unscoped PLAN leaves."""
    provider = llm.provider
    if (provider.catalog_code not in {"deepseek", "gemini", "groq", "mistral", "anthropic-api"}
            or not (provider.is_active or allow_inactive_standby and provider.catalog_code in {"mistral", "anthropic-api"})
            or rust_task_uses_chat_gateway(llm, binary) or rust_task_protocol_fallback_statuses(llm, binary)):
        return None
    protocol = rust_task_turn_protocol(llm, binary)
    if protocol == "chat":
        return "chat" if qualified_direct_text_chat(llm, binary, effort) else None
    if (protocol == "responses" and provider.catalog_code == "groq" and llm.llm_name == "openai/gpt-oss-20b"
            and effort == "low" and runtime_supports(binary, RuntimeFeature.PORTABLE_RESPONSES_REPLAY)
            and runtime_supports(binary, RuntimeFeature.PROVIDER_ENDPOINT_PROFILES)
            and direct_provider_endpoint(provider.base_url, "api.groq.com", "/openai/v1")):
        profile = portable_responses_profile(llm, effort)
        if profile is not None and profile.store is None and not profile.encrypted_reasoning and not profile.reasoning_fields:
            return "responses"
    return None


def qualified_chat_task_with_standby(llm: LLM, binary: Path, effort: ReasoningEffort | None) -> bool:
    return (
        llm.provider.catalog_code in {"mistral", "anthropic-api"}
        and qualified_direct_task_protocol(llm, binary, effort, allow_inactive_standby=True) == "chat"
    )


def single_text_task_scope(data: Mapping[str, object], *, plan_leaf: bool) -> bool:
    """Match a direct Task or an ordinary PLAN leaf with no selected tools."""
    if "resource_uris" in data or "plan_tools" in data:
        return False
    if not plan_leaf:
        return "plan_depth" not in data
    depth = data.get("plan_depth")
    return type(depth) is int and depth == 1


def profiled_task_read_scope(
    llm: LLM, binary: Path, protocol: Literal["chat", "responses"] | None, data: Mapping[str, object],
) -> bool:
    """Use the existing exact read catalogue only with a qualified native Chat profile."""
    return (protocol == "chat" and llm.provider.catalog_code == "gemini"
            and single_text_task_scope(data, plan_leaf=False)
            and runtime_supports(binary, RuntimeFeature.LEGACY_LOCAL_READ_TASK_ADMISSION_CAS))


def profiled_task_skill_scope(
    llm: LLM, binary: Path, protocol: Literal["chat", "responses"] | None, effort: ReasoningEffort | None,
    data: Mapping[str, object], *, plan_leaf: bool, names: tuple[str, ...],
) -> bool:
    """Keep the deferred guide and its exact local read scope on the qualified Chat route."""
    if protocol != "chat" or not runtime_supports(binary, RuntimeFeature.LEGACY_GALARIS_SKILL_CHAT_TASK):
        return False
    provider = llm.provider.catalog_code
    if not names:
        return (provider == "gemini" or (provider == "deepseek" and effort == "none")) and single_text_task_scope(
            data, plan_leaf=plan_leaf,
        )
    if provider != "gemini" or not runtime_supports(binary, RuntimeFeature.LEGACY_GALARIS_SKILL_CHAT_READS):
        return False
    if not plan_leaf:
        return single_text_task_scope(data, plan_leaf=False)
    depth = data.get("plan_depth")
    return (type(depth) is int and depth == 1 and "resource_uris" not in data
            and names == legacy_plan_local_read_names(data.get("plan_tools"))
            and runtime_supports(binary, plan_local_read_feature(names)))


def qualified_task_standby(llm: LLM, binary: Path) -> Literal["chat", "responses"] | None:
    if qualified_task_responses(llm, binary):
        return "responses"
    if (llm.provider.catalog_code == "gemini" and not llm.is_subscription
            and rust_task_turn_protocol(llm, binary) == "chat" and not rust_task_uses_chat_gateway(llm, binary)
            and not rust_task_protocol_fallback_statuses(llm, binary)):
        return "chat"
    return None


def _task_standby_surface(
    fallback: tuple[int, LLM, ReasoningEffort | None], binary: Path, *, responses_only: bool = False,
) -> LegacyTaskSurface | None:
    profile_id, standby, effort = fallback
    protocol = qualified_task_standby(standby, binary)
    if (protocol is None or responses_only and protocol != "responses"
            or not standby.provider.is_active or not runtime_supports(binary, RuntimeFeature.TASK_PROFILE_FALLBACK)):
        return None
    return LegacyTaskSurface(fallback_sha256=task_fallback_fingerprint(
        profile_id, standby.id, standby.code, standby.llm_name, standby.provider.id, standby.provider.base_url,
        effort, protocol,
    ))


async def qualify_legacy_task(
    agent_id: int, task_id: UUID, model: ResolvedModel, binary: Path | None, task_data: Mapping[str, object],
) -> LegacyTaskSurface | None:
    """Do not open a provider stream, external catalogue, or a Console session."""
    if binary is None or not all(runtime_supports(binary, feature) for feature in (
        RuntimeFeature.PRODUCTION_EMBEDDED_HARNESS, RuntimeFeature.TASK_TOOL_LOOP,
        RuntimeFeature.TASK_CALL_RECOVERY, RuntimeFeature.TASK_PRIVATE_CHECKPOINT,
        RuntimeFeature.DURABLE_PROTOCOL_CODEC,
        RuntimeFeature.LEGACY_TEXT_TASK_ADMISSION_CAS,
    )):
        return None
    llm = await llm_service.get_llm(model.id, fresh=True)
    if llm is None or llm.code != model.code or llm.llm_name != model.model_name:
        return None
    direct_protocol = qualified_direct_task_protocol(llm, binary, model.reasoning_effort, allow_inactive_standby=True)
    if direct_protocol is None and not qualified_task_responses(llm, binary):
        return None
    planned = task_data.get("plan_depth") == 1
    if direct_protocol is not None and "resource_uris" in task_data:
        return None
    model_field = model_usages.EXECUTOR_HIGH if model.requested_effort == "high" else model_usages.EXECUTOR
    fallback = await llm_service.get_agent_fallback_model(agent_id, model.id, model_field=model_field, purpose="agent.exec")
    names = await local_task_read_names(agent_id, task_id, qualified=LEGACY_TASK_LOCAL_READS, plan_receipts=planned)
    if names is None or await resolve_ssh_connection(agent_id) is not None:
        return None
    assigned_skills = await list_runtime_skills(agent_id)
    if direct_protocol is not None:
        if fallback is not None:
            if (names or assigned_skills or not qualified_chat_task_with_standby(llm, binary, model.reasoning_effort)
                    or not single_text_task_scope(task_data, plan_leaf=planned)):
                return None
            return _task_standby_surface(fallback, binary, responses_only=True)
        if not llm.provider.is_active:
            return None
        if assigned_skills:
            if not profiled_task_skill_scope(llm, binary, direct_protocol, model.reasoning_effort,
                                             task_data, plan_leaf=planned, names=names):
                return None
            skills = legacy_galaris_skill(assigned_skills)
            if skills is None:
                return None
            if not names:
                return LegacyTaskSurface(skill_sha256=skills[0])
            catalogue = await _qualify_read_catalogue(agent_id, task_id, names)
            return LegacyTaskSurface(reads=catalogue, skill_sha256=skills[0]) if catalogue is not None else None
        if not names:
            return LegacyTaskSurface() if single_text_task_scope(task_data, plan_leaf=planned) else None
        if not profiled_task_read_scope(llm, binary, direct_protocol, task_data):
            return None
        catalogue = await _qualify_read_catalogue(agent_id, task_id, names)
        return LegacyTaskSurface(reads=catalogue) if catalogue is not None else None
    if planned and (names or "plan_tools" in task_data):
        if (
            not assigned_skills or not names or names != legacy_plan_local_read_names(task_data.get("plan_tools"))
            or not runtime_supports(binary, plan_local_read_feature(names))
        ):
            return None
    if assigned_skills:
        if (fallback is not None or "resource_uris" in task_data
                or not runtime_supports(binary, RuntimeFeature.LEGACY_GALARIS_SKILL_TASK_ADMISSION)):
            return None
        skills = legacy_galaris_skill(assigned_skills)
        if skills is None:
            return None
        if not names:
            return LegacyTaskSurface(skill_sha256=skills[0])
        if not runtime_supports(binary, RuntimeFeature.LEGACY_GALARIS_SKILL_LOCAL_READ_TASK_ADMISSION):
            return None
        catalogue = await _qualify_read_catalogue(agent_id, task_id, names)
        return LegacyTaskSurface(reads=catalogue, skill_sha256=skills[0]) if catalogue is not None else None
    if "resource_uris" in task_data:
        manifest = admitted_task_png_manifest(task_data)
        if manifest is None or names or fallback is not None:
            return None
        try:
            await require_task_png_access(manifest, llm, ResourceContext(agent_id, "internal", task_id))
        except PermissionError:
            return None
        return LegacyTaskSurface(attachment_sha256=task_png_delivery_fingerprint(manifest))
    if fallback is not None:
        return None if names else _task_standby_surface(fallback, binary)
    if not names:
        return LegacyTaskSurface()
    if not runtime_supports(binary, RuntimeFeature.LEGACY_LOCAL_READ_TASK_ADMISSION_CAS):
        return None
    catalogue = await _qualify_read_catalogue(agent_id, task_id, names)
    return LegacyTaskSurface(reads=catalogue) if catalogue is not None else None
