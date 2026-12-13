"""Negative controls: the gates must reject plausible but insufficient evidence."""

import json
from configparser import ConfigParser
from fnmatch import fnmatch
import sys
from pathlib import Path

import pytest

from pydantic import TypeAdapter

from scripts.check_critical_coverage import Domain, check_source_inventory, source_owners, main as coverage_main


def test_all_backend_sources_belong_to_one_declared_coverage_domain():
    root = Path(__file__).resolve().parents[1]
    domains = TypeAdapter(dict[str, Domain]).validate_json((root / "coverage-all-domains.json").read_text())
    check_source_inventory(root, domains)
    configuration = ConfigParser()
    configuration.read(root / "coverage-critical.ini")
    sources = [path for layer in ("app", "bridge", "core") for path in (root / layer).rglob("*.py")
               if not {"tests", "default-agent"} & set(path.relative_to(root).parts)]
    selected: set[str] = set()
    for pattern in configuration.get("run", "include").split():
        matches = [path.relative_to(root).as_posix() for path in sources if fnmatch(path.as_posix(), pattern)]
        assert matches, f"Critical coverage pattern points to no production source: {pattern}"
        selected.update(matches)
    critical = TypeAdapter(dict[str, Domain]).validate_json((root / "coverage-domains.json").read_text())
    assert all(len(source_owners(filename, critical)) == 1 for filename in selected)
    for name in critical:
        assert any(name in source_owners(filename, critical) for filename in selected), f"Critical domain has no selected source: {name}"


@pytest.mark.parametrize("fault", [None, "missing_domain", "overlapping_domain", "filename_prefix", "missing_root"])
def test_coverage_inventory_checks_sources_independently_of_reports(tmp_path, monkeypatch, fault):
    # A checkout under a directory named tests must still inspect production files.
    source_root = tmp_path / "tests/checkout"
    source = source_root / "app/critical/service.py"
    source.parent.mkdir(parents=True)
    source.write_text("value = 1\n")
    # Test support and embedded external runtimes are outside production coverage.
    for relative in ("core/tests/helper.py", "bridge/example/default-agent/main.py"):
        ignored = source_root / relative
        ignored.parent.mkdir(parents=True)
        ignored.write_text("value = 1\n")
    domains = {"critical": {"prefixes": ["app/critical/"], "line_min": 80, "branch_min": 60}}
    if fault == "missing_domain":
        domains.clear()
    elif fault == "overlapping_domain":
        domains["duplicate"] = domains["critical"]
    elif fault == "filename_prefix":
        domains["critical"]["prefixes"] = ["app/critical/service.py"]
        source.rename(source.with_name("service.py_extra.py"))
    config = tmp_path / "domains.json"
    config.write_text(json.dumps(domains))
    if fault == "missing_root":
        source_root = tmp_path / "absent"
    monkeypatch.setattr(sys, "argv", ["coverage", "--check-inventory", "--source-root", str(source_root),
                                     "--config", str(config)])
    if fault:
        with pytest.raises(ValueError, match="source directory is missing|exactly one explicit coverage floor"):
            coverage_main()
    else:
        coverage_main()


@pytest.mark.parametrize("fault", ["branch_gap", "missing_domain", "unassigned_source", "xml_entity"])
def test_coverage_gate_rejects_hidden_gaps(tmp_path, monkeypatch, fault):
    config = tmp_path / "domains.json"
    config.write_text(json.dumps({
        "critical-fixture": {"prefixes": ["app/critical/"], "line_min": 100, "branch_min": 100},
        "easy": {"prefixes": ["core/easy/"], "line_min": 100, "branch_min": 100},
    }))
    critical = '<class filename="app/critical/service.py"><lines><line number="1" hits="1" branch="true" condition-coverage="100% (2/2)"/></lines></class>'
    if fault == "branch_gap":
        critical = critical.replace("100% (2/2)", "50% (1/2)")
    elif fault == "missing_domain":
        critical = ""
    elif fault == "unassigned_source":
        critical = critical.replace("app/critical/", "app/new/")
    report = tmp_path / "coverage.xml"
    report.write_text('<coverage><packages><package><classes>' + critical +
                      '<class filename="core/easy/service.py"><lines><line number="1" hits="1"/></lines></class>' +
                      '</classes></package></packages></coverage>')
    if fault == "xml_entity":
        report.write_text('<!DOCTYPE coverage [<!ENTITY hits "1">]>' +
                          report.read_text().replace('hits="1"', 'hits="&hits;"'))
    monkeypatch.setattr(sys, "argv", ["coverage", "--xml", str(report), "--config", str(config),
                                     "--report", str(tmp_path / "result.json")])
    from defusedxml.common import DefusedXmlException

    with pytest.raises((SystemExit, ValueError, DefusedXmlException)) as failure:
        coverage_main()
    if fault == "missing_domain":
        assert "critical-fixture" in str(failure.value)


def lab_run():
    from datetime import datetime, timezone
    from uuid import uuid4
    from app.lab.schemas import EvaluationRunDetail, EvaluationRunCaseRead

    run_id, dataset_id, case_id = uuid4(), uuid4(), uuid4()
    now = datetime.now(timezone.utc)
    results = [EvaluationRunCaseRead(
        id=uuid4(), run_id=run_id, case_id=case_id, repetition=index,
        case_snapshot={"id": str(case_id), "categories": ["nominal", "security", "robustness"],
                       "input_data": {"objective": "Check the original resource"}, "expected_output": {}},
        actual_output={"result": "Verified"}, verdict="pass", score_percent=90,
        score_details={"checks": [{"code": "resource", "passed": True}]},
        structured_score_percent=100, cost=0.01, duration=1, created_at=now,
    ) for index in range(1, 4)]
    return EvaluationRunDetail(
        id=run_id, dataset_id=dataset_id, llm_id=1, judge_llm_id=2, status="completed", phase="finished",
        configuration_snapshot={"dataset_purpose": "validation"}, repetitions=3, max_cost=1,
        total_cases=3, completed_cases=3, judged_cases=3, cost=0.03, score_version="1",
        llm_snapshot={"model": "candidate"}, judge_llm_snapshot={"model": "judge"},
        cancel_requested=False, created_at=now, results=results,
    )


@pytest.mark.parametrize("fault", [None, "same_run", "critical_failure", "category_drop", "missing_repeat", "changed_corpus", "changed_judge", "missing_budget"])
def test_lab_qualification_cannot_hide_a_critical_or_incomparable_result(fault):
    from uuid import uuid4
    from scripts.qualify_lab import Policy, compare

    baseline = lab_run()
    candidate = baseline.model_copy(deep=True)
    if fault != "same_run":
        candidate.id = uuid4()
        for result in candidate.results:
            result.run_id = candidate.id
    if fault == "critical_failure":
        candidate.results[0].score_details["checks"][0]["passed"] = False
    elif fault == "category_drop":
        candidate.results[0].score_percent = 50
    elif fault == "missing_repeat":
        candidate.results.pop()
    elif fault == "changed_corpus":
        candidate.results[0].case_snapshot["input_data"] = {"objective": "Easier question"}
    elif fault == "changed_judge":
        candidate.judge_llm_snapshot = {"model": "different"}
    elif fault == "missing_budget":
        candidate.max_cost = None
    result = compare(baseline, candidate, Policy())
    assert result["qualified"] == (fault is None), result


@pytest.mark.asyncio
@pytest.mark.parametrize("fault", [None, "mixed_revision", "duplicate_run", "missing_check",
    "different_output", "wrong_evidence", "failed_run", "incomplete_campaign", "changed_page"])
async def test_process_campaign_qualification_checks_all_pages_without_exporting_run_data(fault):
    from uuid import uuid4

    import httpx

    from scripts.qualify_lab import report_process_campaign

    identifier = uuid4()
    cases = []
    for position in range(51):
        run = str(uuid4())
        cases.append({"id": str(uuid4()), "position": position, "status": "success", "run_id": run,
            "evidence": {"id": run, "status": "success", "definition_revision": 7,
                "duration_seconds": float(position + 1), "exact_check": True,
                "output": {"result": "synthetic private output"}, "data": {"input": "synthetic private input"}}})
    last = cases[-1]
    if fault == "mixed_revision":
        last["evidence"]["definition_revision"] = 8
    elif fault == "duplicate_run":
        last["run_id"] = last["evidence"]["id"] = cases[0]["run_id"]
    elif fault == "missing_check":
        last["evidence"]["exact_check"] = None
    elif fault == "different_output":
        last["evidence"]["exact_check"] = False
    elif fault == "wrong_evidence":
        last["evidence"]["id"] = str(uuid4())
    elif fault == "failed_run":
        last["status"] = last["evidence"]["status"] = "error"

    observed_pages = []

    def respond(request: httpx.Request) -> httpx.Response:
        assert request.method == "GET"
        assert request.url.path == f"/api/evaluation/process-campaigns/{identifier}"
        page = int(request.url.params["page"])
        observed_pages.append(page)
        return httpx.Response(200, json={"id": str(identifier), "page": page, "page_size": 50,
            "status": "running" if fault == "incomplete_campaign" else "completed",
            "total": 52 if fault == "changed_page" and page == 2 else 51,
            "items": cases[(page - 1) * 50:page * 50]})

    async with httpx.AsyncClient(base_url="https://qualification.invalid", transport=httpx.MockTransport(respond)) as client:
        if fault == "changed_page":
            with pytest.raises(ValueError, match="changed during inspection"):
                await report_process_campaign(client, identifier)
            assert observed_pages == [1, 2]
            return
        report = await report_process_campaign(client, identifier)
    assert observed_pages == [1, 2]
    assert report["qualified"] == (fault is None), report
    assert report["case_count"] == 51 and report["median_seconds"] == 26 and report["p95_seconds"] == 49
    assert "synthetic private" not in json.dumps(report)
    assert last["run_id"] not in json.dumps(report)


@pytest.mark.parametrize("fault", [None, "missing_test", "skipped_test", "surviving_mutation", "xml_entity"])
def test_regression_links_require_executed_tests_and_detected_faults(tmp_path, fault):
    from scripts.check_regression_evidence import check

    manifest = tmp_path / "regressions.json"
    manifest.write_text(json.dumps([{"id": "incident", "guarantee": "No duplicate effect", "evidence": "audit.md",
                                    "test": "app/work/tests/test_budget.py::test_budget", "mutation": "budget"}]))
    junit = tmp_path / "junit.xml"
    case = '<testcase classname="app.work.tests.test_budget" name="test_budget" time="0.1">'
    if fault == "skipped_test":
        case += "<skipped/>"
    case += "</testcase>"
    junit.write_text("<testsuites><testsuite>" + ("" if fault == "missing_test" else case) + "</testsuite></testsuites>")
    if fault == "xml_entity":
        junit.write_text('<!DOCTYPE testsuites [<!ENTITY duration "0.1">]>' +
                         junit.read_text().replace('time="0.1"', 'time="&duration;"'))
    mutations = tmp_path / "mutations.json"
    mutations.write_text(json.dumps({"expected": 1, "mutations": [{"name": "budget", "detected": fault != "surviving_mutation"}]}))
    if fault:
        from defusedxml.common import DefusedXmlException

        with pytest.raises((ValueError, DefusedXmlException)):
            check(manifest, junit, mutations)
    else:
        assert check(manifest, junit, mutations)["linked_regressions"] == 1


def test_changed_branch_gate_checks_new_lines_without_flagging_untouched_debt():
    from scripts.check_critical_coverage import changed_branches

    diff = '''diff --git a/back-python/app/work/budget.py b/back-python/app/work/budget.py
--- a/back-python/app/work/budget.py
+++ b/back-python/app/work/budget.py
@@ -9,0 +10,2 @@
+if guarded:
+    return False
@@ -29 +31 @@
-old()
+new()
'''
    assert changed_branches(diff, {"app/work/budget.py": {2, 10, 31, 90}}) == [
        "back-python/app/work/budget.py:10", "back-python/app/work/budget.py:31",
    ]
    assert changed_branches(diff, {"app/work/budget.py": {2, 90}}) == []


def test_full_coverage_reports_unexecuted_bridges_and_separates_lines_from_branches(tmp_path):
    from scripts.report_full_coverage import report

    xml = tmp_path / "full.xml"
    xml.write_text('''<coverage><packages><package><classes>
      <class filename="bridge/unused/__init__.py"><lines/></class>
      <class filename="bridge/unused/client.py"><lines>
        <line number="1" hits="0" branch="true" condition-coverage="0% (0/2)"/>
      </lines></class>
      <class filename="app/chat/service.py"><lines>
        <line number="1" hits="1" branch="true" condition-coverage="50% (1/2)"/>
      </lines></class>
    </classes></package></packages></coverage>''')
    output = tmp_path / "report.json"
    report(xml, output)
    domains = json.loads(output.read_text())["domains"]
    assert domains["bridge/unused/"]["lines"] == 0
    assert domains["bridge/unused/"]["missing_branches"] == 2
    assert domains["app/chat/"]["lines"] == 100
    assert domains["app/chat/"]["branches"] == 50
