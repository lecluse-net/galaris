"""Replay individual Service contributions without the retired Python updater."""

from app.services.builtin_merge import (
    merge_builtin_services,
    merge_conversation_into_chat,
    merge_media_and_search_services,
    rename_chat_tools,
    rename_domain_tools,
)
from app.services.dbadmin import datasets, move_galaris_function_policies
from core.database import get_db
from core.dbadmin import reconcile_dataset


async def sync_mandatory_services() -> None:
    db = get_db()
    for dataset in datasets():
        await reconcile_dataset(db, dataset)
    await move_galaris_function_policies(db)
    await merge_builtin_services(db)
    await merge_conversation_into_chat(db)
    await rename_chat_tools(db)
    await rename_domain_tools(db)
    await merge_media_and_search_services(db)
    await db.flush()
