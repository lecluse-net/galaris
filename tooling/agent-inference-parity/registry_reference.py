"""Export the Python code-owned output schemas for the Rust migration."""

import argparse
import json
from pathlib import Path

from app.agent.dispatcher import register_dispatcher_output_contracts
from app.contact.discovery_contracts import ContactOwnerEvidence
from app.conversation import process_inputs as _process_inputs
from app.document.summary_service import GeneratedSummary
from app.llm import output_registry
from app.llm.decision_contracts import DecisionSelection
from app.llm.decision_service import _validator
from app.process import llm_decisions as _llm_decisions


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", type=Path, help="Compare against the Rust snapshot")
    args = parser.parse_args()

    register_dispatcher_output_contracts()
    output_registry.register("galaris.contact.owner/v1", ContactOwnerEvidence)
    output_registry.register("galaris.decision.selection/v1", DecisionSelection, validator_factory=_validator)
    output_registry.register("galaris.document.generated-summary/v1", GeneratedSummary)

    schemas = {
        key: output_registry.specification(key).json_schema
        for key in sorted(output_registry._contracts)
    }
    if args.check is not None:
        expected = json.loads(args.check.read_text())
        mismatches = sorted(schemas.keys() ^ expected.keys())
        mismatches.extend(key for key in schemas.keys() & expected.keys() if schemas[key] != expected[key])
        if mismatches:
            parser.exit(1, f"Structured output schema differences: {', '.join(sorted(mismatches))}\n")
        print(f"Verified {len(schemas)} registered Pydantic output schemas.")
    else:
        print(json.dumps(schemas, indent=2, ensure_ascii=False))


if __name__ == "__main__":
    main()
