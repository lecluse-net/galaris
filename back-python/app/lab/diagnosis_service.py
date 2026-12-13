"""Durable history of structured work diagnoses."""

from __future__ import annotations


from typing import cast
from uuid import UUID

from sqlalchemy import select

from core.database import get_db
from .transactions import publish
from core.i18n import tr

from . import evaluation_service
from .models import LabWorkDiagnosis
from .schemas import (
    AnalysisLanguage,
    EvidenceCoverage,
    WorkAnalysis,
    WorkAnalysisContent,
)


def to_schema(row: LabWorkDiagnosis) -> WorkAnalysis:
    content = WorkAnalysisContent.model_validate(row.content)
    evidence = EvidenceCoverage.model_validate(row.evidence_coverage)
    return WorkAnalysis(
        **content.model_dump(),
        id=row.id,
        work_id=row.work_id,
        work_revision=row.work_revision,
        language=cast(AnalysisLanguage, row.language),
        prompt_version=row.prompt_version,
        evidence=evidence,
        model=row.model,
        duration=float(row.duration or 0.0),
        cost=float(row.cost or 0.0),
        created_at=row.created_at,
        created_by=row.created_by,
    )


async def create_diagnosis(
    *,
    work_id: UUID,
    work_revision: int,
    language: AnalysisLanguage,
    prompt_version: str,
    content: WorkAnalysisContent,
    evidence: EvidenceCoverage,
    model: str,
    duration: float,
    cost: float,
) -> WorkAnalysis:
    """Append one diagnosis without retaining source evidence or context separately."""

    if not await evaluation_service.is_registered(work_id):
        raise LookupError(await tr("evaluation_api.errors.lab_work_not_found"))
    row = LabWorkDiagnosis(
        work_id=work_id,
        work_revision=work_revision,
        language=language,
        prompt_version=prompt_version,
        model=model,
        verdict=content.verdict,
        confidence=content.confidence,
        content=content.model_dump(mode="json"),
        evidence_coverage=evidence.model_dump(mode="json"),
        duration=duration,
        cost=cost,
    )
    db = get_db()
    db.add(row)
    await publish()
    await db.refresh(row)
    return to_schema(row)


async def list_diagnoses(
    work_id: UUID,
    *,
    limit: int = 50,
) -> list[WorkAnalysis]:
    """Return newest-first diagnoses for a work item currently selected in the Lab."""

    if not await evaluation_service.is_registered(work_id):
        raise LookupError(await tr("evaluation_api.errors.lab_work_not_found"))
    query = (
        select(LabWorkDiagnosis)
        .where(LabWorkDiagnosis.work_id == work_id)
        .order_by(
            LabWorkDiagnosis.created_at.desc(),
            LabWorkDiagnosis.id.desc(),
        )
        .limit(limit)
    )
    rows = list(
        (await get_db().scalars(LabWorkDiagnosis.histo_filter(query))).all()
    )
    return [to_schema(row) for row in rows]


__all__ = ["create_diagnosis", "list_diagnoses"]
