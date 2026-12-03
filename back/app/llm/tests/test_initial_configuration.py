"""Installation proposals belong to administrators after their first creation."""

import json
from pathlib import Path

import pytest
from sqlalchemy import delete, select, text, update
from sqlalchemy.ext.asyncio import AsyncSession

from app.llm import llm_provider_service, llm_service, profile_service
from app.llm.dbadmin import register_dbadmin
from app.llm.profile_models import LlmProfile, PROFILE_MODEL_FIELDS
from app.llm.provider_catalog import get_provider_profile
from app.llm.provider_models import LLM, LLMProvider
from core.dbadmin import DbAdminActionStatus, DbAdminNativeDataset, DbAdminPhase, DbAdminRegistry, SchemaTransitionSet
from core.dbadmin.actions import run_actions, run_datasets
from core.params import Param, Params, params_service


FRESH = SchemaTransitionSet(added_tables=frozenset({"llm_providers", "llms", "llm_profiles"}))
SEED = json.loads((Path(__file__).parents[1] / "bootstrap_catalogue.json").read_text(encoding="utf-8"))


def _registry() -> DbAdminRegistry:
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    from core.params.dbadmin import register_dbadmin as register_params
    from core.authorize.dbadmin import register_dbadmin as register_authorize
    register_authorize(registry)
    register_params(registry)
    return registry


async def _clear_references(db):
    await db.execute(delete(LlmProfile))
    await db.execute(delete(LLM))
    await db.execute(delete(LLMProvider))
    await db.commit()


@pytest.mark.asyncio
async def test_existing_installations_are_not_eligible_even_without_a_provider(dbadmin_db):
    db = dbadmin_db
    await _clear_references(db)
    registry = _registry()
    for tables in [(), ("llm_profiles",), ("llms",), ("llm_providers", "llms")]:
        partial = SchemaTransitionSet(added_tables=frozenset(tables))
        results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, partial)
        assert not results and not issues
    assert not await db.scalar(select(LLMProvider.id).limit(1))


@pytest.mark.asyncio
async def test_installation_selects_models_without_credentials_and_preserves_edits(dbadmin_db: AsyncSession):
    db = dbadmin_db
    # The real test database bootstrap has already run DbAdmin on a fresh schema.
    provider = (await db.scalars(select(LLMProvider))).one()
    profile = (await db.scalars(select(LlmProfile))).one()
    models = {model.code: model for model in await db.scalars(select(LLM))}
    assert provider.catalog_code == "openrouter"
    reference = get_provider_profile("openrouter")
    assert reference is not None
    assert (provider.name, provider.provider_type, provider.base_url) == (
        reference.display_name, reference.provider_type, reference.base_url,
    )
    assert provider.api_key is None and provider.oauth_credentials is None
    assert provider.api_key_configured is False
    assert len(models) == 9
    assert {model.llm_provider_id for model in models.values()} == {provider.id}
    assert await profile_service.get_current_profile_id() == profile.id
    for field, code in SEED["selections"].items():
        selected = await llm_service.get_profile_llm(field)
        assert selected is not None and selected.id == models[code].id
    for field in (
        "text_ultra_low_llm_id", "text_low_llm_id", "text_standard_llm_id",
        "text_high_llm_id", "vision_llm_id",
    ):
        selected = await llm_service.get_profile_llm(field)
        assert selected is not None
        assert selected.llm_name == "deepseek/deepseek-v4.1-flash-1017"
        assert selected.context_length == 1048576
        assert selected.input_text and selected.input_image and selected.output_text
    assert profile.sound_generation_llm_id is None
    assert [getattr(profile, f"text_{tier}_reasoning_effort")
            for tier in ("ultra_low", "low", "standard", "high")] == ["none", "low", "medium", "high"]

    await profile_service.update_profile(profile.id, label="Custom setup", values={"text_high_reasoning_effort": "low"})
    provider.name = "Custom connection"
    provider.is_active = False
    await db.commit()
    registry = _registry()
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, FRESH)
    assert not issues and [result.status for result in results] == [DbAdminActionStatus.ALREADY_SATISFIED]
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, SchemaTransitionSet())
    assert not results and not issues
    assert not await run_datasets(registry)
    await db.refresh(profile)
    await db.refresh(provider)
    assert profile.label == "Custom setup" and profile.text_high_reasoning_effort == "low"
    assert provider.name == "Custom connection" and provider.is_active is False
    assert len((await db.scalars(select(LLM))).all()) == 9


@pytest.mark.asyncio
async def test_deleted_defaults_stay_deleted_after_synchronization(dbadmin_db: AsyncSession):
    db = dbadmin_db
    provider = (await db.scalars(select(LLMProvider))).one()
    profile = (await db.scalars(select(LlmProfile))).one()
    replacement = await profile_service.create_profile("My empty profile")
    assert await llm_service.delete_llm(profile.text_high_llm_id)
    registry = _registry()
    await run_actions(registry, DbAdminPhase.AFTER_EXPAND, SchemaTransitionSet())
    assert not await run_datasets(registry)
    await db.refresh(profile)
    assert profile.text_high_llm_id is None
    assert len((await db.scalars(select(LLM))).all()) == 8
    assert await llm_provider_service.delete_provider(provider.id)
    assert await profile_service.delete_profile(profile.id)
    await db.commit()
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, FRESH)
    assert not issues and [result.status for result in results] == [DbAdminActionStatus.ALREADY_SATISFIED]
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, SchemaTransitionSet())
    assert not results and not issues
    assert not await run_datasets(registry)
    assert not (await db.scalars(select(LLMProvider))).all()
    assert not (await db.scalars(select(LLM))).all()
    assert [row.id for row in await db.scalars(select(LlmProfile))] == [replacement.id]
    await db.refresh(replacement)
    assert all(getattr(replacement, field) is None for field in PROFILE_MODEL_FIELDS)


@pytest.mark.asyncio
async def test_initialization_rolls_back_and_can_be_retried(dbadmin_db: AsyncSession):
    db = dbadmin_db
    await _clear_references(db)
    await db.execute(text("""
        ALTER TABLE public.llm_profiles ADD CONSTRAINT ck_synthetic_reject_initial_selection
        CHECK (text_high_llm_id IS NULL)
    """))
    await db.commit()
    registry = _registry()
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, FRESH)
    assert results[0].status is DbAdminActionStatus.FAILED
    assert issues and issues[0].fatal
    assert not (await db.scalars(select(LLMProvider))).all()
    assert not (await db.scalars(select(LLM))).all()
    assert "23514" in issues[0].message
    # The remaining DbAdmin datasets still run after a failed AFTER_EXPAND action.
    assert not await run_datasets(registry)
    empty_profile = (await db.scalars(select(LlmProfile))).one()
    assert empty_profile.text_high_llm_id is None
    await db.execute(text("ALTER TABLE public.llm_profiles DROP CONSTRAINT ck_synthetic_reject_initial_selection"))
    await db.commit()
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, SchemaTransitionSet())
    assert not issues and results[0].status is DbAdminActionStatus.APPLIED
    assert len((await db.scalars(select(LLMProvider))).all()) == 1
    assert len((await db.scalars(select(LLM))).all()) == 9
    await db.refresh(empty_profile)
    assert empty_profile.text_high_llm_id is not None
    assert len((await db.scalars(select(LlmProfile))).all()) == 1


@pytest.mark.asyncio
async def test_older_unfinished_initialization_keeps_operator_profile(dbadmin_db: AsyncSession):
    db = dbadmin_db
    await _clear_references(db)
    custom = await profile_service.create_profile("Synthetic operator selection")
    await profile_service.update_profile(custom.id, values={"text_high_reasoning_effort": "low"})
    await db.execute(text("""
        INSERT INTO public.dbadmin_actions (key, phase, checksum, status)
        VALUES ('app.llm.initial_configuration', 'after_expand', 'openrouter-reference-v1', 'failed')
        ON CONFLICT (key) DO UPDATE SET status = excluded.status, checksum = excluded.checksum, finished_at = NULL
    """))
    await db.commit()
    results, issues = await run_actions(_registry(), DbAdminPhase.AFTER_EXPAND, SchemaTransitionSet())
    assert not issues and [result.status for result in results] == [DbAdminActionStatus.APPLIED]
    profile = (await db.scalars(select(LlmProfile).execution_options(populate_existing=True))).one()
    assert profile.id == custom.id and profile.label == "Synthetic operator selection"
    assert profile.text_high_llm_id is None and profile.text_high_reasoning_effort == "low"
    assert len((await db.scalars(select(LLM))).all()) == 9


@pytest.mark.asyncio
@pytest.mark.parametrize("selection", ["valid_custom", "valid_unicode", "stale", "missing", "invalid"])
async def test_native_profile_selection_preserves_valid_choices_and_refreshes_the_committed_cache(
    dbadmin_db: AsyncSession, selection,
):
    db = dbadmin_db
    original = (await db.scalars(select(LlmProfile))).one()
    custom = await profile_service.create_profile("Synthetic administrator profile")
    if selection == "missing":
        await db.execute(delete(Param).where(Param.name == Params.LLM_PROFILE_ID))
    else:
        legacy_unicode = str(custom.id).translate(str.maketrans("0123456789", "٠١٢٣٤٥٦٧٨٩"))
        raw = {
            "valid_custom": f" +00{custom.id} ",
            "valid_unicode": f" +٠٠_{legacy_unicode} ",
            "stale": str(custom.id + 100_000),
            "invalid": "synthetic-not-a-profile",
        }[selection]
        await db.execute(update(Param).where(Param.name == Params.LLM_PROFILE_ID).values(value=raw))
    await db.commit()
    expected = custom.id if selection.startswith("valid_") else original.id

    registry = _registry()
    profile_datasets = [dataset for dataset in registry.datasets if dataset.key.startswith("app.llm.")]
    assert [dataset.key for dataset in profile_datasets] == ["app.llm.default_profile", "app.llm.current_profile"]
    assert all(isinstance(dataset, DbAdminNativeDataset) for dataset in profile_datasets)
    assert not await run_datasets(registry)
    assert await params_service.get(Params.LLM_PROFILE_ID) == str(expected)
    assert await profile_service.get_current_profile_id() == expected
    assert (await db.scalars(select(LlmProfile.id).order_by(LlmProfile.id))).all() == [original.id, custom.id]
    query = text("SELECT value, xmin::text FROM public.params WHERE name = :name")
    row = (await db.execute(query, {"name": Params.LLM_PROFILE_ID})).one()
    assert row.value == str(expected)

    assert not await run_datasets(registry)
    assert (await db.execute(query, {"name": Params.LLM_PROFILE_ID})).one() == row
