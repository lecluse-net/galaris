"""Evidence-based AI analysis and mechanism evaluation Lab."""

from core.scheduling import PeriodicJobRegistrar

from .models import (
    LabEvaluationCase,
    LabEvaluationDataset,
    LabEvaluationRun,
    LabEvaluationRunCase,
    LabWork,
    LabWorkDiagnosis,
)
from . import (
    analysis_service,
    diagnosis_service,
    dispatcher_evaluation_service,
    evaluation_service,
    evidence_service,
    executor_prompt_service,
    mechanism_evaluation_service,
)
from .judgment_service import wake_queued_run


def register_scheduler_jobs(register: PeriodicJobRegistrar) -> None:
    """Register durable Lab work in the work item scheduler composition root."""

    from .operation_worker import tick

    register("lab-operations", tick, interval=1.0, timeout=720.0)
    from .process_evaluation import tick as process_campaign_tick
    register("lab-process-campaigns", process_campaign_tick, interval=1.0)

    register(
        "lab-mechanism-evaluations",
        mechanism_evaluation_service.process_runs,
        interval=1.0,
    )




__all__ = [
    "LabWork",
    "LabWorkDiagnosis",
    "LabEvaluationDataset",
    "LabEvaluationCase",
    "LabEvaluationRun",
    "LabEvaluationRunCase",
    "analysis_service",
    "diagnosis_service",
    "dispatcher_evaluation_service",
    "evaluation_service",
    "evidence_service",
    "executor_prompt_service",
    "mechanism_evaluation_service",
    "register_scheduler_jobs",
    "wake_queued_run",
]
