"""Revalidate a physical provider fallback against the admitted Task's profile."""

from core.database import release_db_transaction
from . import llm_service, model_usages
from .contracts import ProtocolInferenceRequest
from .embedded_runtime import EmbeddedTaskInference
from .provider_facade import ReasoningEffort
from .provider_models import LLM


async def task_execution_fallback(origin: EmbeddedTaskInference) -> tuple[int, LLM, ReasoningEffort | None] | None:
    field = (model_usages.EXECUTOR_HIGH if origin.executor_profile_effort == "high"
             else model_usages.EXECUTOR if origin.executor_profile_effort == "standard" else None)
    return await llm_service.get_agent_fallback_model(
        origin.agent_id, origin.model_id, model_field=field, purpose=origin.purpose,
    )


async def require_task_fallback_authority(request: ProtocolInferenceRequest, llm: LLM) -> None:
    origin = request.embedded_origin
    if (not request.profile_fallback_resolved or not isinstance(origin, EmbeddedTaskInference)
            or request.purpose != origin.purpose
            or llm.id == origin.model_id):
        return
    route = request.profile_fallback
    fallback = await task_execution_fallback(origin)
    if (route is None or fallback is None or route.from_llm_id != origin.model_id or not route.reason
            or (route.profile_id, llm.id, request.reasoning_effort) != (fallback[0], fallback[1].id, fallback[2])
            or request.body.get("model") != fallback[1].code):
        raise PermissionError("The provider is not the admitted Task profile fallback.")
    await release_db_transaction()
