use crate::core::dbadmin::model::{Column as C, Index as I, Model};

macro_rules! models {
    ($providers:ident $(, $extra:ident)*) => { &[
        &LLM_CALL_EVENTS,
        &LLM_CALLS,
        &LLM_CREDIT_GRANTS,
        &LLM_CREDIT_REQUESTS,
        &LLM_DOCUMENT_ANALYSES,
        &LLM_INFERENCE_ATTEMPTS,
        &LLM_INFERENCE_COMMANDS,
        &LLM_INFERENCES,
        &LLM_PROFILES,
        &LLM_PROVIDER_PERMITS,
        &$providers,
        &LLM_USER_BUDGETS,
        &LLMS,
        &USER_LLM_PREFERENCES,
        $(&$extra,)*
    ] };
}

pub(super) const MODELS: &[&Model] = models!(LLM_PROVIDERS);
pub(super) const PYTHON_COEXIST_MODELS: &[&Model] =
    models!(PYTHON_COEXIST_PROVIDERS, PYTHON_COEXIST_CHATGPT_SETTINGS);

const LLM_CALL_EVENTS: Model = Model {
    table: "llm_call_events",
    columns: &[
        C::required("id", "uuid"),
        C::required("call_id", "uuid"),
        C::required("sequence", "integer"),
        C::optional("inference_id", "uuid"),
        C::optional("inference_sequence", "integer"),
        C::required("payload", "jsonb"),
        C::required("created_at", "timestamptz"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "UNIQUE (call_id, sequence)",
        "UNIQUE (inference_id, inference_sequence)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (call_id) REFERENCES llm_calls (id) ON DELETE CASCADE",
        "FOREIGN KEY (inference_id) REFERENCES llm_inferences (id)",
    ],
    indexes: &[
        I::sql(
            "ix_llm_call_events_call_created",
            false,
            "(call_id, created_at) WHERE payload ->> 'kind' = 'message' AND (\n    (payload -> 'message' ->> 'type' = 'text'\n     AND length(regexp_replace(payload -> 'message' ->> 'content', '[[:space:]]', '', 'g')) > 0)\n    OR (payload -> 'message' ->> 'type' = 'tool'\n        AND length(btrim(payload -> 'message' ->> 'tool_name')) > 0)\n)",
        ),
        I::new("ix_llm_call_events_call_id", &["call_id"]),
        I::new("ix_llm_call_events_inference_id", &["inference_id"]),
        I::new("ix_llm_call_events_retention", &["created_at"]),
    ],
};

const LLM_CALLS: Model = Model {
    table: "llm_calls",
    columns: &[
        C::required("id", "uuid"),
        C::optional("inference_attempt_id", "uuid"),
        C::optional("deep_session_id", "uuid"),
        C::optional("deep_submission_id", "uuid"),
        C::optional("work_id", "uuid"),
        C::optional("work_attempt_id", "uuid"),
        C::optional("agent_run_id", "uuid"),
        C::optional("conversation_round_id", "uuid"),
        C::optional("process_run_id", "uuid"),
        C::optional("media_generation_id", "uuid"),
        C::optional("requester_user_id", "integer"),
        C::optional("user_id", "integer"),
        C::optional("correlation_ref", "varchar(300)"),
        C::optional("api_token_label", "text"),
        C::optional("purpose", "varchar(120)"),
        C::optional("agent_id", "integer"),
        C::optional("llm_id", "integer"),
        C::required("provider_name", "varchar(200)"),
        C::optional("fallback_profile_id", "integer"),
        C::optional("fallback_from_llm_id", "integer"),
        C::optional("fallback_reason", "text"),
        C::optional("provider_code", "varchar(100)"),
        C::required("requested_model", "varchar(300)"),
        C::required("effective_model", "varchar(300)"),
        C::optional("reasoning_effort", "varchar(20)"),
        C::required("status", "varchar(30)"),
        C::required("stream", "boolean"),
        C::required("request_messages", "jsonb"),
        C::required("prompt", "text"),
        C::required("system_prompt", "text"),
        C::required("response_text", "text"),
        C::required("reasoning", "text"),
        C::required("tool_calls", "jsonb"),
        C::required("raw_response", "text").default("''"),
        C::optional("finish_reason", "varchar(100)"),
        C::required("usage", "jsonb"),
        C::required("input_tokens", "integer"),
        C::required("output_tokens", "integer"),
        C::required("total_tokens", "integer"),
        C::required("cache_read_tokens", "integer"),
        C::required("cache_write_tokens", "integer"),
        C::required("reasoning_tokens", "integer"),
        C::required("cost", "float").default("0"),
        C::required("inference_cost", "float").default("0"),
        C::required("cost_estimated", "boolean").default("true"),
        C::required("is_subscription", "boolean").default("false"),
        C::optional("upstream_request_id", "varchar(300)"),
        C::optional("error", "text"),
        C::required("started_at", "timestamptz"),
        C::optional("first_token_at", "timestamptz"),
        C::optional("first_output_at", "timestamptz"),
        C::optional("completed_at", "timestamptz"),
        C::required("duration", "float"),
        C::required("created_at", "timestamptz"),
        C::required("updated_at", "timestamptz"),
        C::optional("created_by", "integer"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id) ON DELETE SET NULL",
        "FOREIGN KEY (conversation_round_id) REFERENCES conversation_rounds (id) ON DELETE SET NULL",
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deep_session_id) REFERENCES deep_sessions (id) ON DELETE SET NULL",
        "FOREIGN KEY (deep_submission_id) REFERENCES deep_submissions (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (fallback_from_llm_id) REFERENCES llms (id) ON DELETE SET NULL",
        "FOREIGN KEY (fallback_profile_id) REFERENCES llm_profiles (id) ON DELETE SET NULL",
        "FOREIGN KEY (inference_attempt_id) REFERENCES llm_inference_attempts (id)",
        "FOREIGN KEY (llm_id) REFERENCES llms (id) ON DELETE SET NULL",
        "FOREIGN KEY (media_generation_id) REFERENCES multimedia_generations (id) ON DELETE SET NULL",
        "FOREIGN KEY (process_run_id) REFERENCES process_runs (id) ON DELETE SET NULL",
        "FOREIGN KEY (requester_user_id) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (work_attempt_id) REFERENCES work_attempts (id) ON DELETE SET NULL",
        "FOREIGN KEY (work_id) REFERENCES work (id) ON DELETE SET NULL",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_llm_calls_agent_id", &["agent_id"]),
        I::new("ix_llm_calls_agent_run_id", &["agent_run_id"]),
        I::new(
            "ix_llm_calls_conversation_round_id",
            &["conversation_round_id"],
        ),
        I::new("ix_llm_calls_correlation_ref", &["correlation_ref"]),
        I::new("ix_llm_calls_deep_session_id", &["deep_session_id"]),
        I::new("ix_llm_calls_deep_submission_id", &["deep_submission_id"]),
        I::new("ix_llm_calls_id", &["id"]),
        I::new(
            "ix_llm_calls_inference_attempt_id",
            &["inference_attempt_id"],
        ),
        I::new("ix_llm_calls_llm_id", &["llm_id"]),
        I::new("ix_llm_calls_media_generation_id", &["media_generation_id"]),
        I::new("ix_llm_calls_process_run_id", &["process_run_id"]),
        I::new("ix_llm_calls_purpose", &["purpose"]),
        I::new("ix_llm_calls_requester_user_id", &["requester_user_id"]),
        I::new("ix_llm_calls_started_at", &["started_at"]),
        I::new("ix_llm_calls_status", &["status"]),
        I::new("ix_llm_calls_work_attempt_id", &["work_attempt_id"]),
        I::new("ix_llm_calls_work_id", &["work_id"]),
        I::new("ix_llm_calls_user_id", &["user_id"]),
        I::sql(
            "ix_llm_calls_user_running",
            false,
            "(user_id) WHERE user_id IS NOT NULL AND status = 'running'",
        ),
        I::sql(
            "ix_llm_calls_user_started",
            false,
            "(user_id, started_at) WHERE user_id IS NOT NULL",
        ),
    ],
};

const LLM_CREDIT_GRANTS: Model = Model {
    table: "llm_credit_grants",
    columns: &[
        C::required("id", "uuid"),
        C::optional("request_id", "uuid"),
        C::required("user_id", "integer"),
        C::optional("granted_by_user_id", "integer"),
        C::required("period", "varchar(12)"),
        C::required("amount", "numeric(18, 6)"),
        C::optional("window_start", "timestamptz"),
        C::required("created_at", "timestamptz").default("now()"),
    ],
    constraints: &[
        "CONSTRAINT ck_llm_credit_grant_amount CHECK (amount > 0)",
        "CONSTRAINT ck_llm_credit_grant_period CHECK (period IN ('session', 'weekly', 'monthly'))",
        "PRIMARY KEY (id)",
        "UNIQUE (request_id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (granted_by_user_id) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (request_id) REFERENCES llm_credit_requests (id) ON DELETE SET NULL",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[I::new(
        "ix_llm_credit_grant_window",
        &["user_id", "period", "window_start"],
    )],
};

const LLM_CREDIT_REQUESTS: Model = Model {
    table: "llm_credit_requests",
    columns: &[
        C::required("id", "uuid"),
        C::required("user_id", "integer"),
        C::optional("reviewer_user_id", "integer"),
        C::required("period", "varchar(12)"),
        C::required("amount", "numeric(18, 6)"),
        C::required("status", "varchar(12)").default("'pending'"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("reviewed_at", "timestamptz"),
    ],
    constraints: &[
        "CONSTRAINT ck_llm_credit_request_amount CHECK (amount > 0)",
        "CONSTRAINT ck_llm_credit_request_period CHECK (period IN ('session', 'weekly', 'monthly'))",
        "CONSTRAINT ck_llm_credit_request_status CHECK (status IN ('pending', 'approved', 'rejected'))",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (reviewer_user_id) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_llm_credit_requests_user_id", &["user_id"]),
        I::sql(
            "uq_llm_credit_pending",
            true,
            "(user_id, period) WHERE status = 'pending'",
        ),
    ],
};

const LLM_DOCUMENT_ANALYSES: Model = Model {
    table: "llm_document_analyses",
    columns: &[
        C::required("id", "uuid"),
        C::required("agent_id", "integer"),
        C::optional("work_id", "uuid"),
        C::optional("idempotency_key", "varchar(255)"),
        C::required("input", "jsonb"),
        C::required("checkpoint", "jsonb").default("'{}'::jsonb"),
        C::required("authority", "jsonb").default("'{}'::jsonb"),
        C::required("dispatch", "jsonb").default("'{}'::jsonb"),
        C::required("authorization_settled", "boolean").default("false"),
        C::required("status", "varchar(20)"),
        C::optional("output", "jsonb"),
        C::optional("error", "jsonb"),
        C::optional("lease_token", "uuid"),
        C::optional("lease_expires_at", "timestamptz"),
        C::required("created_at", "timestamptz"),
        C::required("updated_at", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (agent_id, idempotency_key)"],
    foreign_keys: &[
        "FOREIGN KEY (agent_id) REFERENCES agents (id)",
        "FOREIGN KEY (work_id) REFERENCES work (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_llm_document_analyses_agent_id", &["agent_id"]),
        I::new(
            "ix_llm_document_analyses_lease_expires_at",
            &["lease_expires_at"],
        ),
        I::new("ix_llm_document_analyses_status", &["status"]),
        I::new("ix_llm_document_analyses_work_id", &["work_id"]),
    ],
};

const LLM_INFERENCE_ATTEMPTS: Model = Model {
    table: "llm_inference_attempts",
    columns: &[
        C::required("id", "uuid"),
        C::required("inference_id", "uuid"),
        C::required("number", "integer"),
        C::required("status", "varchar(20)"),
        C::optional("lease_token", "uuid"),
        C::optional("lease_expires_at", "timestamptz"),
        C::optional("started_at", "timestamptz"),
        C::optional("completed_at", "timestamptz"),
        C::optional("result", "jsonb"),
        C::optional("final_sequence", "integer"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (inference_id, number)"],
    foreign_keys: &["FOREIGN KEY (inference_id) REFERENCES llm_inferences (id)"],
    indexes: &[
        I::new("ix_llm_inference_attempts_inference_id", &["inference_id"]),
        I::new(
            "ix_llm_inference_attempts_lease_expires_at",
            &["lease_expires_at"],
        ),
    ],
};

const LLM_INFERENCE_COMMANDS: Model = Model {
    table: "llm_inference_commands",
    columns: &[
        C::required("id", "uuid"),
        C::required("inference_id", "uuid"),
        C::required("attempt_id", "uuid"),
        C::required("action", "varchar(20)"),
        C::optional("expected_revision", "integer"),
        C::optional("applied_at", "timestamptz"),
        C::optional("replay_id", "uuid"),
        C::required("created_at", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (attempt_id) REFERENCES llm_inference_attempts (id)",
        "FOREIGN KEY (inference_id) REFERENCES llm_inferences (id)",
        "FOREIGN KEY (replay_id) REFERENCES llm_inferences (id)",
    ],
    indexes: &[
        I::new("ix_llm_inference_commands_attempt_id", &["attempt_id"]),
        I::new("ix_llm_inference_commands_inference_id", &["inference_id"]),
    ],
};

const LLM_INFERENCES: Model = Model {
    table: "llm_inferences",
    columns: &[
        C::required("id", "uuid"),
        C::optional("replay_of_id", "uuid"),
        C::required("request", "jsonb"),
        C::optional("requester_user_id", "integer"),
        C::required("authority", "jsonb").default("'{}'::jsonb"),
        C::required("status", "varchar(20)"),
        C::required("generation", "integer"),
        C::required("revision", "integer").default("1"),
        C::optional("deadline_at", "timestamptz"),
        C::required("event_sequence", "integer"),
        C::required("created_at", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (replay_of_id) REFERENCES llm_inferences (id)",
        "FOREIGN KEY (requester_user_id) REFERENCES users (id)",
    ],
    indexes: &[
        I::new("ix_llm_inferences_replay_of_id", &["replay_of_id"]),
        I::new(
            "ix_llm_inferences_requester_user_id",
            &["requester_user_id"],
        ),
        I::new("ix_llm_inferences_status", &["status"]),
    ],
};

const LLM_PROFILES: Model = Model {
    table: "llm_profiles",
    columns: &[
        C::required("decision_fallback_policy", "varchar(24)").default("'text_on_failure'"),
        C::required("id", "serial"),
        C::required("code", "varchar(100)"),
        C::required("label", "varchar(100)"),
        C::required("is_default_fallback", "boolean").default("false"),
        C::required("created_at", "timestamptz"),
        C::required("updated_at", "timestamptz"),
        C::optional("text_ultra_low_llm_id", "integer"),
        C::optional("text_low_llm_id", "integer"),
        C::optional("text_standard_llm_id", "integer"),
        C::optional("text_high_llm_id", "integer"),
        C::optional("text_ultra_low_reasoning_effort", "varchar(20)"),
        C::optional("text_low_reasoning_effort", "varchar(20)"),
        C::optional("text_standard_reasoning_effort", "varchar(20)"),
        C::optional("text_high_reasoning_effort", "varchar(20)"),
        C::optional("vision_llm_id", "integer"),
        C::optional("document_llm_id", "integer"),
        C::optional("audio_llm_id", "integer"),
        C::optional("video_llm_id", "integer"),
        C::optional("image_llm_id", "integer"),
        C::optional("sound_generation_llm_id", "integer"),
        C::optional("music_generation_llm_id", "integer"),
        C::optional("video_generation_llm_id", "integer"),
        C::optional("transcription_llm_id", "integer"),
        C::optional("vector_llm_id", "integer"),
        C::optional("decision_llm_id", "integer"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (code)"],
    foreign_keys: &[
        "FOREIGN KEY (audio_llm_id) REFERENCES llms (id)",
        "FOREIGN KEY (decision_llm_id) REFERENCES llms (id)",
        "FOREIGN KEY (document_llm_id) REFERENCES llms (id)",
        "FOREIGN KEY (image_llm_id) REFERENCES llms (id)",
        "FOREIGN KEY (music_generation_llm_id) REFERENCES llms (id)",
        "FOREIGN KEY (sound_generation_llm_id) REFERENCES llms (id)",
        "FOREIGN KEY (text_high_llm_id) REFERENCES llms (id)",
        "FOREIGN KEY (text_low_llm_id) REFERENCES llms (id)",
        "FOREIGN KEY (text_standard_llm_id) REFERENCES llms (id)",
        "FOREIGN KEY (text_ultra_low_llm_id) REFERENCES llms (id)",
        "FOREIGN KEY (transcription_llm_id) REFERENCES llms (id)",
        "FOREIGN KEY (vector_llm_id) REFERENCES llms (id)",
        "FOREIGN KEY (video_generation_llm_id) REFERENCES llms (id)",
        "FOREIGN KEY (video_llm_id) REFERENCES llms (id)",
        "FOREIGN KEY (vision_llm_id) REFERENCES llms (id)",
    ],
    indexes: &[
        I::new("ix_llm_profiles_id", &["id"]),
        I::sql(
            "uq_llm_profiles_default_fallback",
            true,
            "(is_default_fallback) WHERE is_default_fallback",
        ),
    ],
};

const LLM_PROVIDER_PERMITS: Model = Model {
    table: "llm_provider_permits",
    columns: &[
        C::required("call_id", "uuid"),
        C::required("provider_id", "integer"),
        C::required("priority", "integer"),
        C::required("expires_at", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (call_id)"],
    foreign_keys: &[
        "FOREIGN KEY (call_id) REFERENCES llm_calls (id) ON DELETE CASCADE",
        "FOREIGN KEY (provider_id) REFERENCES llm_providers (id) ON DELETE CASCADE",
    ],
    indexes: &[
        I::new("ix_llm_provider_permits_expires_at", &["expires_at"]),
        I::new("ix_llm_provider_permits_provider_id", &["provider_id"]),
    ],
};

// Only the hybrid schema keeps the Python provider storage contract.
// Rust provider HTTP and workers are not started in coexistence mode.
const PYTHON_COEXIST_CHATGPT_SETTINGS: Model = Model {
    table: "llm_chatgpt_settings",
    columns: &[
        C::required("id", "integer"),
        C::required("max_concurrent_calls", "integer"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "CONSTRAINT ck_llm_chatgpt_settings_singleton CHECK (id = 1)",
        "CONSTRAINT ck_llm_chatgpt_settings_concurrency CHECK (max_concurrent_calls >= 0)",
    ],
    foreign_keys: &[],
    indexes: &[],
};

macro_rules! provider_model {
    (columns: [$($column:expr),*], indexes: [$($index:expr),*]) => { Model {
    table: "llm_providers",
    columns: &[
        C::required("id", "serial"),
        C::required("name", "varchar(100)"),
        C::optional("catalog_code", "varchar(100)"),
        C::required("provider_type", "varchar(50)").default("'openai_compatible'"),
        C::required("base_url", "varchar(500)"),
        C::optional("api_key", "varchar(500)"),
        C::optional("management_api_key", "text"),
        C::optional("user_id", "integer"),
        C::required("subscription_acknowledged", "boolean").default("false"),
        C::optional("oauth_credentials", "text"),
        $($column,)*
        C::required("configuration", "jsonb").default("'{}'::jsonb"),
        C::optional("transcription_base_url", "varchar(500)"),
        C::optional("max_concurrent_calls", "integer"),
        C::required("is_active", "boolean").default("true"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &[
        "CONSTRAINT ck_llm_provider_concurrency_nonnegative CHECK (max_concurrent_calls >= 0)",
        "PRIMARY KEY (id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_llm_providers_id", &["id"]),
        I::new("ix_llm_providers_user_id", &["user_id"]),
        $($index,)*
        I::sql(
            "uq_llm_provider_name",
            true,
            "(name) WHERE deleted_at IS NULL",
        ),
    ],
    } };
}

const LLM_PROVIDERS: Model = provider_model!(columns: [], indexes: [I::sql(
    "uq_llm_provider_catalog_code",
    true,
    "(catalog_code) WHERE deleted_at IS NULL",
)]);

const PYTHON_COEXIST_PROVIDERS: Model = provider_model!(
    columns: [
        C::required("chatgpt_configured", "boolean").default("false"),
        C::optional("oauth_device_challenge", "jsonb")
    ],
    indexes: [
        I::sql("uq_llm_provider_catalog_code", true,
            "(catalog_code) WHERE deleted_at IS NULL AND catalog_code <> 'openai-codex'"),
        I::sql("uq_llm_provider_chatgpt_owner", true,
            "(user_id) WHERE deleted_at IS NULL AND catalog_code = 'openai-codex'")
    ]
);

const LLM_USER_BUDGETS: Model = Model {
    table: "llm_user_budgets",
    columns: &[
        C::required("user_id", "integer"),
        C::optional("referrer_user_id", "integer"),
        C::optional("session_limit", "numeric(18, 6)"),
        C::optional("weekly_limit", "numeric(18, 6)"),
        C::optional("monthly_limit", "numeric(18, 6)"),
        C::required("weekly_reset_hour", "integer").default("'0'"),
        C::optional("session_started_at", "timestamptz"),
    ],
    constraints: &[
        "CONSTRAINT ck_llm_budget_nonnegative CHECK (session_limit >= 0 AND weekly_limit >= 0 AND monthly_limit >= 0)",
        "CONSTRAINT ck_llm_budget_other_referrer CHECK (referrer_user_id <> user_id)",
        "CONSTRAINT ck_llm_budget_reset_hour CHECK (weekly_reset_hour BETWEEN 0 AND 167)",
        "PRIMARY KEY (user_id)",
    ],
    foreign_keys: &[
        "FOREIGN KEY (referrer_user_id) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
    ],
    indexes: &[I::new(
        "ix_llm_user_budgets_referrer_user_id",
        &["referrer_user_id"],
    )],
};

const LLMS: Model = Model {
    table: "llms",
    columns: &[
        C::required("id", "serial"),
        C::required("llm_provider_id", "integer"),
        C::required("code", "varchar(100)"),
        C::required("llm_name", "varchar(200)"),
        C::required("label", "varchar(200)"),
        C::required("resource_type", "varchar(30)").default("'model'"),
        C::required("primary_capability", "varchar(50)").default("'chat'"),
        C::required("service_capabilities", "jsonb").default("'[\"chat\"]'::jsonb"),
        C::required("pricing", "jsonb").default("'{}'::jsonb"),
        C::optional("context_length", "integer"),
        C::optional("cost_per_input_token", "float"),
        C::optional("cost_per_cached_input_token", "float"),
        C::optional("cost_per_output_token", "float"),
        C::required("pricing_auto_update", "boolean").default("true"),
        C::optional("pricing_updated_at", "timestamptz"),
        C::optional("pricing_last_attempt_at", "timestamptz"),
        C::optional("pricing_refresh_error", "varchar(30)"),
        C::required("pricing_provenance", "jsonb").default("'{}'::jsonb"),
        C::required("is_subscription", "boolean").default("false"),
        C::required("input_text", "boolean").default("true"),
        C::required("input_image", "boolean").default("false"),
        C::required("input_file", "boolean").default("false"),
        C::required("input_video", "boolean").default("false"),
        C::required("input_audio", "boolean").default("false"),
        C::required("output_text", "boolean").default("true"),
        C::required("output_image", "boolean").default("false"),
        C::required("output_file", "boolean").default("false"),
        C::required("output_video", "boolean").default("false"),
        C::required("output_audio", "boolean").default("false"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (created_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (deleted_by) REFERENCES users (id) ON DELETE SET NULL",
        "FOREIGN KEY (llm_provider_id) REFERENCES llm_providers (id) ON DELETE CASCADE",
        "FOREIGN KEY (updated_by) REFERENCES users (id) ON DELETE SET NULL",
    ],
    indexes: &[
        I::new("ix_llms_code", &["code"]),
        I::new("ix_llms_id", &["id"]),
        I::new("ix_llms_llm_provider_id", &["llm_provider_id"]),
        I::new("ix_llms_primary_capability", &["primary_capability"]),
        I::sql("uq_llm_code", true, "(code) WHERE deleted_at IS NULL"),
        I::sql(
            "uq_llm_provider_model",
            true,
            "(llm_provider_id, llm_name) WHERE deleted_at IS NULL",
        ),
    ],
};

const USER_LLM_PREFERENCES: Model = Model {
    table: "user_llm_preferences",
    columns: &[
        C::required("id", "serial"),
        C::required("user_id", "integer"),
        C::optional("profile_id", "integer"),
        C::optional("voice_llm_id", "integer"),
        C::required("voice_mode", "varchar(20)").default("'tts'"),
        C::optional("voice_code", "varchar(300)"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[
        "FOREIGN KEY (profile_id) REFERENCES llm_profiles (id) ON DELETE SET NULL",
        "FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE",
        "FOREIGN KEY (voice_llm_id) REFERENCES llms (id) ON DELETE SET NULL",
    ],
    indexes: &[I::unique("ix_user_llm_preferences_user_id", &["user_id"])],
};
