"""
FastAPI application entry point.

This module composes the public API and runtime services.
"""

import asyncio
from contextlib import asynccontextmanager
from typing import AsyncGenerator
from fastapi import FastAPI
from core.api import create_app, setup_public_docs, setup_api_routers
from core import websocket
from modules import (
    configure_development_plugin_samples, configure_dream_media, configure_plugin_presets,
    load_llm_provider_modules,
)
from plugin_composition import configure_plugin_runtime
from scripts.process_worker import ProcessWorker

process_worker = ProcessWorker()


# Provider bridges register immutable profiles and optional service adapters.
# Loading them is a composition concern; application domains never import bridge code.
load_llm_provider_modules()
configure_plugin_presets()
configure_development_plugin_samples()
configure_plugin_runtime()

# Cross-cutting execution domains emit through a core port; the composition root
# binds its PostgreSQL implementation without creating reverse domain imports.
from app.incident import register_runtime as register_incident_runtime

register_incident_runtime()


@asynccontextmanager
async def lifespan(app: FastAPI) -> AsyncGenerator[None, None]:
    """Manage application startup and shutdown."""
    from app.agent import register_dispatcher_output_contracts
    from core.util import prepare_contact_detection

    register_dispatcher_output_contracts()
    prepare_contact_detection()
    # Wait for database availability before the first query so a transient DNS
    # or remote startup delay cannot terminate Uvicorn permanently.
    from core.database import get_db_session, wait_for_db
    await wait_for_db()

    # Database-backed application parameters must be loaded before runtime
    # services start reading their typed in-memory view.
    from core.params import params_service
    async with get_db_session():
        from app.plugin.facade import (
            RUNTIME_RECONCILE_INTERVAL, publish_python_host, reconcile_executable_plugins,
            refresh_catalogue_revocations, restore_executable_plugins,
        )

        await restore_executable_plugins()
        await asyncio.to_thread(publish_python_host)
        # The deployment has already reconciled persistent datasets with Rust DbAdmin.
        # Runtime startup only hydrates the process-local parameter cache.
        await params_service.load_params()
        from core.observability import configure_runtime_observability
        await configure_runtime_observability()
        from app.process import configure_default_engine, register_trace_retention
        from app.llm import register_scheduler_jobs as register_llm_scheduler_jobs
        from app.goal import register_scheduler_jobs as register_goal_jobs
        from app.lab import register_scheduler_jobs as register_lab_jobs
        from app.voice import register_scheduler_jobs as register_voice_jobs
        from app.calendar import sync_external_calendars, sync_native_calendars, prune_calendar_cache
        from bridge.mail import retry_approval_notifications
        from app.work import register_runtime_settings, scheduler as work_scheduler
        from app.chat import reconcile_storage, register_scheduler_jobs as register_chat_jobs
        from app.agent.planner_service import register_clarification_interaction
        from app.messenger import deliver_choice_reminders
        from app.code import reconcile_sessions as reconcile_code_sessions
        from app.incident import prune_traces as prune_incident_traces
        from core.user.refresh_session_service import purge_expired_sessions
        from core.observability import record_runtime_pressure
        from core.database.storage import record_storage_metrics
        from app.process.progress import record_progress_metrics as record_process_progress
        from app.work.progress import record_progress_metrics as record_work_progress
        from app.conversation.progress import record_progress_metrics as record_conversation_progress

        configure_default_engine()
        register_trace_retention()
        work_scheduler.register_periodic_job(
            "plugins-reconcile", reconcile_executable_plugins, interval=RUNTIME_RECONCILE_INTERVAL, timeout=30.0,
        )
        work_scheduler.register_periodic_job(
            "plugin-catalogue-revocations", refresh_catalogue_revocations, interval=60.0, timeout=30.0,
        )
        params_service.register_change_listener(process_worker.reload_settings)
        register_runtime_settings()
        register_clarification_interaction()
        work_scheduler.register_periodic_job("messenger-choice-reminders", deliver_choice_reminders, interval=60.0)
        from app.contact.facade import register_contact_runtime, process_contact_discovery
        register_contact_runtime()
        work_scheduler.register_periodic_job("contact-discovery", process_contact_discovery, interval=1.0, timeout=150.0)
        from app.work import reconcile_replacements, register_replacement_blocker, register_replacement_coordinator
        from app.process import replacement_blocked_work_ids, coordinate_replacement
        register_replacement_blocker("process", replacement_blocked_work_ids)
        register_replacement_coordinator("process", coordinate_replacement)
        work_scheduler.register_periodic_job("work-replacements", reconcile_replacements, interval=2.0)
        from app.work.facade import process_work_file_links
        work_scheduler.register_periodic_job("work-file-links", process_work_file_links, interval=2.0)
        register_llm_scheduler_jobs(work_scheduler.register_periodic_job)
        from app.services.authorization_notifications import deliver_authorization_notifications, reconcile_authorizations
        work_scheduler.register_periodic_job("action-authorization-notifications", deliver_authorization_notifications, interval=2.0)
        work_scheduler.register_periodic_job("action-authorization-reconciliation", reconcile_authorizations, interval=30.0)
        from app.services import prune_desktop_relay_requests
        work_scheduler.register_periodic_job("desktop-mcp-relay-expiry", prune_desktop_relay_requests, interval=30.0)
        from app.services.documentation_service import refresh_documentation_index
        work_scheduler.register_periodic_job(
            "documentation-index", refresh_documentation_index, interval=30.0, timeout=90.0,
        )
        from app.file_share import repair_tick, prune_index_history, refresh_known_tick
        work_scheduler.register_periodic_job("file-index-repair", repair_tick, interval=2.0, timeout=90.0)
        work_scheduler.register_periodic_job("file-index-history", prune_index_history, interval=3600.0)
        work_scheduler.register_periodic_job("file-index-known", refresh_known_tick, interval=2.0, timeout=90.0)
        register_goal_jobs(work_scheduler.register_periodic_job)
        register_lab_jobs(work_scheduler.register_periodic_job)
        register_voice_jobs(work_scheduler.register_periodic_job)
        from app.multimedia import generation_tick
        work_scheduler.register_periodic_job("multimedia-generations", generation_tick, interval=1.0, timeout=720.0)
        register_chat_jobs(work_scheduler.register_periodic_job)
        work_scheduler.register_periodic_job("code-sessions", reconcile_code_sessions, interval=10.0, timeout=90.0)
        work_scheduler.register_periodic_job(
            "mail-approval-notifications", retry_approval_notifications, interval=30.0, timeout=450.0,
        )
        for name, observer in (
            ("runtime-pressure", record_runtime_pressure), ("process-progress", record_process_progress),
            ("work-progress", record_work_progress), ("notification-progress", record_conversation_progress),
        ):
            work_scheduler.register_periodic_job(name, observer, interval=10.0, timeout=10.0)
        work_scheduler.register_periodic_job(
            "database-storage", record_storage_metrics, interval=3_600.0,
        )
        work_scheduler.register_periodic_job(
            "incident-trace-retention", prune_incident_traces, interval=3_600.0,
        )
        work_scheduler.register_periodic_job(
            "expired-browser-sessions", purge_expired_sessions, interval=3_600.0,
        )
        work_scheduler.register_periodic_job(
            "calendar-sync", sync_external_calendars, interval=60.0
        )
        work_scheduler.register_periodic_job("agenda-reminders", sync_native_calendars, interval=10.0)
        work_scheduler.register_periodic_job("calendar-cache", prune_calendar_cache, interval=86400.0)
        work_scheduler.register_periodic_job(
            "chat-storage-reconciliation",
            reconcile_storage,
            interval=3_600.0,
        )

    # The native provider has no remote listener able to redeliver a message
    # interrupted between journal persistence and conversation admission.
    from app.messenger import reconcile_internal_admissions
    await reconcile_internal_admissions()

    # Root services retain their domain-owned recovery logic. The generic
    # supervisor only observes and restarts their in-memory root work_items.
    from sqlalchemy import text
    from core.runtime import (
        RuntimeComponent,
        RuntimeProbe,
        runtime_supervisor,
    )
    from app.messenger import start_listeners, stop_listeners, listeners_running, relay_chat_read_marker
    from app.llm.facade import (
        start_inference_worker,
        stop_inference_worker,
        inference_worker_running,
    )
    from app.document.automation import start_document_automation, stop_document_automation, document_automation_running
    from app.lab import wake_queued_run
    from app.memory import coexist_events
    from app.memory.automation import (
        memory_automation_running,
        start_memory_automation,
        stop_memory_automation,
    )
    from app.dream import (
        is_running as dream_is_running,
        start as start_dream,
        stop as stop_dream,
    )
    configure_dream_media()
    from app.dream.interface import register_file_catalogue
    from app.file_share import FileCatalogueEnrichmentPort
    register_file_catalogue(FileCatalogueEnrichmentPort(shared_index=True))
    from app.file_share.resource_index import register_resource_index_embedding, register_resource_index_topics
    from app.llm.embedding_facade import configured_embedding_model
    from app.topic import match_indexed_topic
    register_resource_index_embedding(configured_embedding_model)
    register_resource_index_topics(match_indexed_topic)
    from app.work import scheduler as work_scheduler
    from app.conversation import deep_running, register_controller, register_runtime, start_deep, stop_deep
    from app.conversation import scheduler as conversation_scheduler
    from app.harness.conversation import HarnessConversationController
    from app.voice import (
        start_voice_call_listeners,
        stop_voice_call_listeners,
        voice_call_listeners_running,
    )

    async def start_work_scheduler() -> None:
        work_scheduler.start()

    async def start_conversation_scheduler() -> None:
        conversation_scheduler.start()

    register_controller(HarnessConversationController())
    register_runtime()

    async def database_ready() -> bool:
        from core.database import engine

        async with engine.connect() as connection:
            await connection.execute(text("SELECT 1"))
        return True

    runtime_supervisor.configure(
        (
            RuntimeComponent(
                name="websocket_sessions",
                start=websocket.start_session_monitor,
                stop=websocket.stop_session_monitor,
                is_running=websocket.session_monitor_running,
            ),
            RuntimeComponent(
                name="contact_event_relay",
                start=lambda: coexist_events.start(read_marker=relay_chat_read_marker, lab_wake=wake_queued_run),
                stop=coexist_events.stop,
                is_running=coexist_events.running,
                critical=False,
            ),
            RuntimeComponent(
                name="llm_inference_worker",
                start=start_inference_worker,
                stop=stop_inference_worker,
                is_running=inference_worker_running,
            ),
            RuntimeComponent(
                name="work_scheduler",
                start=start_work_scheduler,
                stop=work_scheduler.stop,
                is_running=work_scheduler.is_running,
            ),
            RuntimeComponent(
                name="process_worker",
                start=process_worker.start,
                stop=process_worker.stop,
                is_running=process_worker.is_running,
                start_timeout=30.0,
                stop_timeout=20.0,
            ),
            RuntimeComponent(
                name="conversation_scheduler",
                start=start_conversation_scheduler,
                stop=conversation_scheduler.stop,
                is_running=conversation_scheduler.is_running,
                stop_timeout=30.0,
            ),
            RuntimeComponent(name="deep_scheduler", start=start_deep, stop=stop_deep, is_running=deep_running),
            RuntimeComponent(
                name="messenger_listeners",
                start=start_listeners,
                stop=stop_listeners,
                is_running=listeners_running,
                critical=False,
            ),
            RuntimeComponent(name="document_classification",start=start_document_automation,stop=stop_document_automation,is_running=document_automation_running,critical=False),
            RuntimeComponent(
                name="memory_automation",
                start=start_memory_automation,
                stop=stop_memory_automation,
                is_running=memory_automation_running,
                critical=False,
            ),
            RuntimeComponent(
                name="voice_listeners",
                start=start_voice_call_listeners,
                stop=stop_voice_call_listeners,
                is_running=voice_call_listeners_running,
                critical=False,
            ),
            RuntimeComponent(
                name="dream_scheduler",
                start=start_dream,
                stop=stop_dream,
                is_running=dream_is_running,
                critical=False,
            ),
        ),
        probes=(RuntimeProbe(name="database", check=database_ready),),
    )

    try:
        await runtime_supervisor.start()
        yield
    finally:
        # Shut down runtime services in reverse order.
        await runtime_supervisor.stop()
        websocket.stop()
        # Dispose the pool before reload/shutdown so asyncpg connections do not
        # reach garbage collection while still open.
        from core.database import engine
        await engine.dispose()


# Create the FastAPI application and middleware stack.
app = create_app(lifespan)

from core import settings
if settings.is_dev:
    from plugins.sample.fixtures import mount as mount_sample_fixtures

    mount_sample_fixtures(app)

# Configure public documentation.
setup_public_docs(app)

# Include public API routers; discovery also registers bridges.
setup_api_routers(app)
from app.dataset import register_dataset, register_dataset_usage_source
register_dataset()
from app.document import find_dataset_document_usages
from app.process.facade import find_dataset_run_usages
from app.llm.facade import find_dataset_agent_usages
register_dataset_usage_source("documents", "documents", find_dataset_document_usages)
from app.process.facade import find_dataset_definition_usages
register_dataset_usage_source("processes", "definitions", find_dataset_definition_usages)
register_dataset_usage_source("processes", "runs", find_dataset_run_usages)
register_dataset_usage_source("agents", "agents", find_dataset_agent_usages)

# The composition root, not core, mounts bridge-specific routes.
from bridge.one_bot import onebot_router
app.include_router(onebot_router)

# Scan @authorize routes only after all routers are registered; otherwise the
# global guard would treat unseen routes as unprotected.
from core.authorize import AuthorizeService
AuthorizeService().start(app)

# Register messaging resolution after every bridge is available.
from app.messenger import register_messaging
register_messaging()
from app.voice import register_runtime_settings as register_voice_settings

register_voice_settings()

# Goal consumes the canonical Contact directory through its own injected port,
# keeping both application domains independent outside this composition root.
from app.contact import list_reachable_humans
from app.goal import GoalHumanContact, register_goal_contact_directory


class GoalContactDirectoryAdapter:
    async def list_humans(
        self, *, agent_id: int, query: str
    ) -> tuple[GoalHumanContact, ...]:
        contacts = await list_reachable_humans(agent_id=agent_id, query=query)
        return tuple(
            GoalHumanContact(
                connection_id=contact.connection_id,
                service_id=contact.service_id,
                platform=contact.platform,
                user_id=contact.user_id,
                display_name=contact.display_name,
                galaris_user_id=contact.galaris_user_id,
            )
            for contact in contacts
        )


register_goal_contact_directory(GoalContactDirectoryAdapter())

from app.process import ProcessHumanContact, register_process_human_directory


class ProcessHumanDirectoryAdapter:
    async def list_humans(self, *, agent_id: int) -> tuple[ProcessHumanContact, ...]:
        contacts = await list_reachable_humans(agent_id=agent_id)
        return tuple(ProcessHumanContact(user_id=contact.galaris_user_id, display_name=contact.display_name,
            connection_id=contact.connection_id, external_user=contact.user_id)
            for contact in contacts)


register_process_human_directory(ProcessHumanDirectoryAdapter())

from app.process import project_creation_diagram, register_process_human_messenger
from app.conversation import ProcessHumanMessenger
from app.services.authorization_presentation import register_process_approval_diagram
register_process_human_messenger(ProcessHumanMessenger())
register_process_approval_diagram(project_creation_diagram)

# Context composition is driver-neutral: both internal and Hermes runs receive
# the same governed long-term and Messenger-session snapshots.
from app.document import register_document
register_document()
from goal_retrospective_composition import register_weekly_retrospective
register_weekly_retrospective()
from app.contact.facade import read_contact_resource, list_contact_resources, write_contact_resource
from app.file_share import register_contact_resource_provider, register_document_retriever, register_topic_resource_provider
from app.llm.facade import retrieve_prepared_document
from app.topic.resource_facade import read_topic_resource, list_topic_resources
register_contact_resource_provider(read_contact_resource, list_contact_resources, write_contact_resource)
from app.file_share import register_project_resource_provider
from app.project.facade import read_project_resource, list_project_resources
register_project_resource_provider(read_project_resource, list_project_resources)
register_topic_resource_provider(read_topic_resource, list_topic_resources)
# File Sharing owns source access; the LLM domain supplies its document reader.
register_document_retriever(retrieve_prepared_document)
from app.memory import register_indexed_resources
from app.file_share.resource_index_query import memory_index_graph, memory_index_search
register_indexed_resources(search=memory_index_search, graph=memory_index_graph)
from core.storage import register_file_derivative_cleanup
from app.file_share import purge_prepared_files
register_file_derivative_cleanup(purge_prepared_files)
from app.memory import register_memory
register_memory()
from app.agent import register_default_agent
register_default_agent()
from app.browser import capture_html_page_thumbnail, capture_public_page_thumbnail
from app.document import register_web_thumbnail_capture


from core.user import HumanActor


async def capture_document_web_thumbnail(
    agent_id: int | HumanActor,
    url: str,
    *, refresh: bool = False,
) -> tuple[bytes, str] | None:
    return await capture_public_page_thumbnail(agent_id=agent_id, url=url, refresh=refresh)


async def capture_document_html_thumbnail(
    agent_id: int | HumanActor,
    reference: str,
    content: bytes,
    *, refresh: bool = False,
) -> tuple[bytes, str] | None:
    return await capture_html_page_thumbnail(
        agent_id=agent_id, reference=reference, content=content, refresh=refresh,
    )


register_web_thumbnail_capture(
    capture_document_web_thumbnail, html_capture=capture_document_html_thumbnail,
)
from app.document.access import readable_document_labels, working_set_document_access
from app.work import register_working_set_context
from app.project.facade import project_for_user, project_request
from app.work.facade import register_project_reads
register_project_reads(project_request, project_for_user)
register_working_set_context(working_set_document_access, readable_document_labels)
from app.conversation import register_recent_conversation_document_context
register_recent_conversation_document_context()

from app.share import register_sharing_directory
from app.agent import sharing_directory
register_sharing_directory(sharing_directory)

# Mount Socket.IO as an ASGI application.
app = websocket.start(app)
