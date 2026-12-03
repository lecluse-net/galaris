LLM_PROVIDER_MODULES = [
    "bridge.openrouter",
    "bridge.mammouth",
    "bridge.openai",
    "bridge.anthropic",
    "bridge.deepseek",
    "bridge.fireworks",
    "bridge.groq",
    "bridge.mistral",
    "bridge.models_dev",
    "bridge.together",
    "bridge.cerebras",
    "bridge.google",
    "bridge.xai",
    "bridge.nvidia",
    "bridge.huggingface",
    "bridge.cohere",
    "bridge.perplexity",
    "bridge.elevenlabs",
    "bridge.sunoapi",
    "bridge.byteplus",
    "bridge.azure_speech",
    "bridge.ollama",
]

AGENT_DRIVER_MODULES = [
    "app.harness.rust_driver",
    "app.harnesses.agent_driver",
    "bridge.hermes.agent_driver",
]

HARNESS_PROVIDER_MODULES = [
    "bridge.codex.harness_provider",
    "bridge.deepseek_harness.harness_provider",
    "bridge.hermes.harness_provider",
]

RETIRED_HARNESS_PROVIDER_MODULES = [
    "bridge.claude_agent.harness_provider",
]

HARNESS_SUPERVISOR_MODULES = [
    "bridge.hermes.harness_supervisor",
]


MODULES = [
    "core.user",
    "core.team",
    "core.authorize",
    "core.params",
    "core.dbadmin",
    "core.storage",
    "app.incident",
    "app.services",
    "app.plugin",
    "app.documentation",
    "app.agent",
    "app.share",
    "app.harness",
    "app.harnesses",
    "app.connection",
    "app.calendar",
    "app.skill",
    # Historical translation code retained; its retired router exposes no routes.
    "app.webhook",
    "app.llm",
    "app.topic",
    "app.document",
    "app.memory",
    "app.contact",
    "app.dream",
    "app.task",
    "app.goal",
    "app.dashboard",
    "app.lab",
    "app.messenger",
    "app.chat",
    "app.conversation",
    "app.browser",
    "app.image",
    "app.audio",
    "app.onboarding",
    "app.voice",
    "app.file_share",
    "app.dataset",
    "app.console",
    "app.code",
    "app.process",
    "app.multimedia",
    "app.mcp",
    "bridge.harness",
    "bridge.claude_agent",
    "bridge.codex",
    "bridge.deepseek_harness",
    "bridge.n8n",
    "bridge.code_server",
    "bridge.mail",
    "bridge.calendar",
    "bridge.hermes",
    "bridge.one_bot",
    "bridge.matrix",
    "bridge.nextcloud",
    "bridge.samba",
    "bridge.telegram",
    "bridge.whatsapp",
    *LLM_PROVIDER_MODULES,
]


def load_llm_provider_modules() -> None:
    """Import provider bridge roots at the composition boundary."""

    import importlib

    for module_name in LLM_PROVIDER_MODULES:
        importlib.import_module(module_name)


def configure_plugin_presets() -> None:
    """Publish active plugin presets through the Services catalogue port."""
    from app.plugin.facade import active_presets
    from app.services.facade import register_preset_source

    register_preset_source(active_presets)


def configure_development_plugin_samples() -> None:
    """Compose reference source plugins in the development application."""
    from core import settings

    if settings.is_dev:
        from app.plugin.facade import development_sample_is_active
        from plugins.sample.drawing import CODE, register
        from plugins.sample.inventory import register as register_inventory

        register_inventory()
        register(available=lambda: development_sample_is_active(CODE))


def configure_dream_media() -> None:
    """Bind specialist services without adding media-domain dependencies to Dream."""
    from app.audio import normalize_for_transcription_chunks_isolated
    from app.dream.interface import register_attachment_media
    from app.image import describe_image

    register_attachment_media(image_reader=describe_image, audio_normalizer=normalize_for_transcription_chunks_isolated)


def load_dbadmin_contributions(registry: object) -> None:
    """Load optional DbAdmin contributions at the composition boundary."""

    import importlib

    load_llm_provider_modules()
    for module_name in MODULES:
        try:
            contribution = importlib.import_module(f"{module_name}.dbadmin")
        except ModuleNotFoundError as exc:
            if exc.name in {module_name, f"{module_name}.dbadmin"}:
                continue
            raise
        register = getattr(contribution, "register_dbadmin", None)
        if register is not None:
            register(registry)

    composition = importlib.import_module("dbadmin_composition")
    composition.register_dbadmin(registry)
