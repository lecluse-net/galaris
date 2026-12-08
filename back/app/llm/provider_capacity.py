"""Shared admission budget for personal ChatGPT connections."""

from sqlalchemy import func, select
from sqlalchemy.dialects.postgresql import insert

from core.database import get_db

from .provider_models import LLMChatGPTSettings, LLMProvider
from .provider_scheduler import default_concurrency, get_scheduler
from .subscription_policy import CHATGPT_CATALOG_CODE

# Positive keys identify actual provider rows. This key is only a queue/notification key.
CHATGPT_CAPACITY_KEY = 0


async def chatgpt_limit() -> int:
    limit = await get_db().scalar(select(LLMChatGPTSettings.max_concurrent_calls).where(LLMChatGPTSettings.id == 1))
    if limit is not None:
        return limit
    # Preserve the oldest explicitly configured limit on an updated installation.
    legacy = await get_db().scalar(
        select(LLMProvider.max_concurrent_calls)
        .where(LLMProvider.catalog_code == CHATGPT_CATALOG_CODE, LLMProvider.max_concurrent_calls.is_not(None))
        .order_by(LLMProvider.id).limit(1),
    )
    return legacy if legacy is not None else default_concurrency("openai_codex", CHATGPT_CATALOG_CODE)


async def lock_chatgpt_capacity() -> None:
    await get_db().execute(select(func.pg_advisory_xact_lock(5497933, 1)))


async def configure_chatgpt_limit(limit: int) -> None:
    from .capacity_notifications import CHANNEL
    from .inference_notifications import notify

    await lock_chatgpt_capacity()
    db = get_db()
    statement = insert(LLMChatGPTSettings).values(id=1, max_concurrent_calls=limit)
    await db.execute(statement.on_conflict_do_update(
        index_elements=[LLMChatGPTSettings.id], set_={"max_concurrent_calls": limit},
    ))
    await db.execute(select(func.pg_notify(CHANNEL, str(CHATGPT_CAPACITY_KEY))))
    await db.commit()
    get_scheduler().configure(CHATGPT_CAPACITY_KEY, limit)
    notify("work")
