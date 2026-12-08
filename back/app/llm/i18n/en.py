"""English linguistic data for LLM routing."""

ACTION_KEYWORDS: tuple[str, ...] = (
    "analyze",
    "call",
    "check",
    "create",
    "delete",
    "deploy",
    "execute",
    "export",
    "fetch",
    "find",
    "fix",
    "import",
    "install",
    "publish",
    "run",
    "search",
    "summarize",
    "update",
)

default: dict[str, object] = {
    "personal_speech": {
        "user_unavailable": "This user is no longer available.",
        "profile_unavailable": "This LLM profile is no longer available.",
        "voice_unavailable": "Choose an active speech voice in your personal preferences.",
        "transcription_unavailable": "Configure an active transcription model in your LLM profile.",
        "empty_document": "This document contains no text to read.",
        "invalid_offset": "The reading offset is beyond the document text.",
        "invalid_audio": "The recording is empty or its audio format is unsupported.",
        "audio_too_large": "The recording exceeds the 20 MiB limit.",
        "provider_failed": "The voice service could not process the request. Check your voice configuration.",
    },
    "llm_api": {
        "unknown_provider": "Unknown",
        "model_installed": "Model ${model_name} installed successfully",
        "model_deleted": "Model ${model_name} deleted successfully",
        "client_disconnected": "Client disconnected during streaming",
        "errors": {
            "provider_quota_unsupported": "This provider does not expose readable quotas or credits.",
            "provider_quota_unavailable": "Usage unavailable. Check the connection and API key permissions.",
            "management_key_unsupported": "This provider does not support a separate management key.",
            "profile_selector_invalid": "Invalid profile model '${model}' for this endpoint. Use profile/usage/level.",
            "profile_selector_unavailable": "Profile model '${model}' is not configured or is unavailable.",
            "profile_selector_conflict": "Profile model '${model}' conflicts with the model frozen for this request.",
            "inference_not_found": "Inference not found.",
            "inference_attempt_not_found": "Inference attempt not found.",
            "inference_runtime_required": "Use the correlated runtime gateway for runtime work.",
            "inference_agent_not_found": "Agent not found.",
            "provider_not_found": "Provider ${provider_id} not found",
            "provider_inactive": "Provider ${provider_name} is inactive",
            "subscription_confirmation_required": "Explicit confirmation of personal ChatGPT subscription use is required before using or connecting this provider",
            "subscription_owner_required": "Select the Galaris user who owns the ChatGPT subscription before enabling or connecting this provider",
            "subscription_owner_invalid": "The ChatGPT subscription owner must be an active Galaris user",
            "subscription_owner_already_configured": "This owner already has a ChatGPT connection",
            "subscription_assignment_only": "Save the owner change separately from the account settings",
            "subscription_owner_unsupported": "A subscription owner can only be set for the ChatGPT provider",
            "subscription_connection_missing": "Connect your ChatGPT account in My profile to use a ChatGPT model",
            "subscription_connection_inactive": "Your personal ChatGPT connection is disabled",
            "subscription_user_mismatch": "This ChatGPT subscription is reserved for its Galaris owner. Use an OpenAI API provider for other users",
            "subscription_messenger_unlinked": "This Messenger identity is not linked to the ChatGPT subscription owner in My profile",
            "subscription_mail_background": "Automatic mail processing requires a model outside the ChatGPT subscription. Configure the same usage in the applicable fallback profile with an active API provider.",
            "subscription_requester_unknown": "This call cannot be attributed to the ChatGPT subscription owner. Use an OpenAI API provider or work linked to an authorized user",
            "provider_install_unsupported": "Provider ${provider_name} does not support model installation",
            "provider_delete_unsupported": "Provider ${provider_name} does not support model deletion",
            "model_id_required": "model_id is required",
            "metadata_fetch_failed": "Could not fetch model metadata: ${error}",
            "llm_not_found": "LLM ${llm_id} not found",
            "llm_code_not_found": "LLM '${llm_id}' not found",
            "models_fetch_failed": "Could not fetch provider models: ${error}",
            "transcription_models_fetch_failed": "Could not fetch transcription models: ${error}",
            "install_failed": "Could not install the model: ${error}",
            "delete_failed": "Could not delete the model: ${error}",
            "call_not_found": "LLM call not found",
            "call_stop_unavailable": "This call has no stop command. Use the controls of its associated work or process.",
            "inference_call_protected": "This call is running or its trace is still in use.",
            "invalid_llm_token": "Invalid or missing LLM token",
            "code_in_use": "LLM code '${code}' is already in use",
            "invalid_profile_model_id": "Invalid LLM ID in profile field '${model_field}': '${value}'. The ID must be an integer.",
            "code_required": "The LLM code is required",
            "model_required": "An LLM model is required",
            "provider_for_llm_not_found": "Provider for LLM '${llm_code}' not found",
            "invalid_proxy_model": (
                "The model must be a Galaris identifier in the form 'llm-<id>'"
            ),
            "work_not_found": "Work ${work_id} not found",
            "runtime_run_context_required": "This harness must provide its run context for LLM requests.",
            "runtime_run_context_invalid": "The harness run context is invalid, expired, or inconsistent.",
            "managed_runtime_work_required": (
                "A managed runtime LLM call must be attached to a Galaris Work"
            ),
            "work_wrong_runtime_agent": (
                "Work ${work_id} is not assigned to runtime agent ${agent_id}"
            ),
            "provider_connection_error": "Provider connection error: ${error}",
            "profile_not_found": "Profile ${profile_id} not found",
            "profile_label_required": "The profile label is required",
            "profile_label_too_long": "The profile label cannot exceed 100 characters",
            "profile_label_in_use": "A profile named '${label}' already exists",
            "last_profile_delete_forbidden": (
                "Cannot delete the last profile: at least one profile must always exist"
            ),
            "profile_param_invalid": (
                "Field '${parameter}' is not a model field of an LLM profile"
            ),
            "profile_value_invalid": (
                "Invalid model value for '${parameter}': ${value}"
            ),
        },
        "connection": {
            "success": "Connected successfully to ${provider_name}",
            "failed": "Connection failed",
            "http_error": "HTTP error ${status}",
            "invalid_key": "The API key is invalid or expired",
            "access_denied": "Access denied; check provider permissions",
            "endpoint_not_found": "Endpoint not found; check the URL",
            "server_error": "Provider server error",
            "cannot_connect": "Could not connect to the server; check the URL",
            "timeout": "The request timed out; the server did not respond",
        },
    },
    "inference_budget": {
        "grant_requires_active_window": "Credit can only be granted during an active window.",
    },
    "anthropic_api": {
        "errors": {
            "invalid_request": "Invalid Anthropic request",
            "messages_required": (
                "The \"messages\" array is required by the Anthropic API"
            ),
            "stream_interrupted": (
                "The provider stream was interrupted during generation"
            ),
            "provider_unavailable": "The model provider is unavailable",
            "provider_timed_out": "The model provider did not respond in time",
            "provider_rejected_request": "The model provider rejected the request",
        },
    },
}
