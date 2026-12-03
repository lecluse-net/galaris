"""LLM configuration, execution, proxying, and tracing."""

from core.scheduling import PeriodicJobRegistrar

from .embedding_events import register_embedding_change_listener
from .models import LLMCall
from .budget_models import InferenceBudget as InferenceBudget
from .budget import (
    BudgetUnavailable as BudgetUnavailable,
    automatic_budget_blocked as automatic_budget_blocked,
    budget_blocked as budget_blocked,
    budget_limited as budget_limited,
)
from .retention import prune_call_events, prune_traces
from . import model_usages
from .profile_models import LlmProfile
from .provider_models import LLM, LLMProvider
from .purposes import LLMCallPurpose
from .thinking import thinking_content
from .provider_schemas import LLMProviderCreate, LLMProviderResponse, LLMProviderUpdate
from .provider_facade import (
    CHAT_PARAMETERS,
    RESPONSES_PARAMETERS,
    SAMPLING_PARAMETERS,
    RequestParameterPolicy,
    register_request_parameter_policy,
    compatible_parameter_policy,
    ImageDimensionsError,
    ImageGenerationProviderError,
    NativeImageSize,
    nearest_image_size,
    resolve_image_size,
    ImageGenerationResult,
    ManagedRuntimeCredential,
    PreparedChatRequest,
    ProviderConnection,
    ReasoningEffort,
    ResponsesOperation,
)
from . import (
    llm_call_service,
    llm_provider_service,
    llm_service,
    profile_service,
    transcription_service,
    tts_service,
)
from .llm_service import (
    MediaCaps,
    caps_for_llm,
    get_audio_llm,
    get_document_llm,
    get_image_llm,
    get_llm_for_agent,
    get_transcription_llm,
    get_video_llm,
    get_vision_llm,
)
from .correlation import deep_inference_scope, llm_correlation_scope
from .native_media import normalized_media_type, supports_native_input
from .runtime_correlation import resolve_runtime_process_run_id
from .subscription_policy import LLMExecutionAuthority, current_execution_authority, llm_execution_scope
from .facade import (
    AgentRunUsage,
    aggregate_agent_run_usage,
    get_managed_runtime_credential,
)
from .embedding_facade import (
    rank_texts_by_semantic_similarity, configured_embedding_model, ConfiguredEmbeddingModel,
    require_configured_embedding_model, EmbeddingNotConfiguredError,
)
from .embedding_service import EmbeddingError
from .image_generation_service import generate_image_native
from .handlers import get_handler_for_url
from .recording_tool import RecordingTool
from .contracts import StructuredInferenceResult
from .structured_service import (
    StructuredOutputRetry,
    run_prompted,
    run_structured,
    run_text,
    run_text_with_tools,
    reasoning_effort_scope,
)
from .events import register_events as _register_events

_register_events()


def register_scheduler_jobs(register: PeriodicJobRegistrar) -> None:
    """Register LLM trace reconciliation in the durable Task scheduler."""

    register("llm-trace-retention", prune_traces, interval=60.0, timeout=30.0)
    register("llm-call-event-retention", prune_call_events, interval=10.0, timeout=30.0)
    register(
        "llm-running-call-reconciliation",
        llm_call_service.reconcile_stale_running_calls,
        interval=60.0,
    )
    from .document_service import analysis_tick

    register(
        "llm-document-analysis", analysis_tick, interval=1.0, timeout=1250.0,
    )
    from .pricing_sync import refresh_pricing

    register("llm-nightly-pricing", refresh_pricing, interval=60.0)


from .media_contracts import (
    MediaArtifact,
    MediaOperation,
    MediaProvider,
    MediaRequest,
    MediaResult,
    MusicComposition,
    register_media_provider,
)
from .media_facade import available_media_functions, resolve_media_resource

from .retention import register_trace_release

__all__ = [
    "LLMExecutionAuthority", "current_execution_authority",
    "configured_embedding_model", "ConfiguredEmbeddingModel", "EmbeddingError",
    "require_configured_embedding_model", "EmbeddingNotConfiguredError",
    "normalized_media_type", "supports_native_input", "thinking_content",
    "CHAT_PARAMETERS",
    "RESPONSES_PARAMETERS",
    "SAMPLING_PARAMETERS",
    "RequestParameterPolicy",
    "register_request_parameter_policy",
    "compatible_parameter_policy",
    "register_trace_release",
    "register_embedding_change_listener",
    "prune_traces",
    "MediaArtifact",
    "MediaOperation",
    "MediaProvider",
    "MediaRequest",
    "MediaResult",
    "MusicComposition",
    "register_media_provider",
    "available_media_functions",
    "resolve_media_resource",
    "ImageDimensionsError",
    "ImageGenerationProviderError",
    "NativeImageSize",
    "nearest_image_size",
    "resolve_image_size",
    "ImageGenerationResult",
    "generate_image_native",
    "AgentRunUsage",
    "LLM",
    "LLMCall",
    "LLMCallPurpose",
    "LLMProvider",
    "LLMProviderCreate",
    "LLMProviderResponse",
    "LLMProviderUpdate",
    "LlmProfile",
    "MediaCaps",
    "ManagedRuntimeCredential",
    "PreparedChatRequest",
    "ProviderConnection",
    "ReasoningEffort",
    "RecordingTool",
    "ResponsesOperation",
    "StructuredOutputRetry",
    "aggregate_agent_run_usage",
    "caps_for_llm",
    "get_audio_llm",
    "get_document_llm",
    "get_handler_for_url",
    "get_image_llm",
    "get_managed_runtime_credential",
    "get_llm_for_agent",
    "get_transcription_llm",
    "get_video_llm",
    "get_vision_llm",
    "llm_call_service",
    "llm_correlation_scope",
    "deep_inference_scope",
    "llm_execution_scope",
    "llm_provider_service",
    "llm_service",
    "model_usages",
    "profile_service",
    "rank_texts_by_semantic_similarity",
    "resolve_runtime_process_run_id",
    "run_prompted",
    "run_structured",
    "run_text",
    "run_text_with_tools",
    "StructuredInferenceResult",
    "reasoning_effort_scope",
    "register_scheduler_jobs",
    "transcription_service",
    "tts_service",
]
