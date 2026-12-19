"""Check durable Galaris architecture and repository knowledge contracts."""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import tomllib
from pathlib import Path
from typing import cast

from corpus.corpus import bmad_status, publication_path
from rust_inventory import rust_inventory
from frontend_architecture_contracts import (
    FRONTEND_BASELINE_PATH,
    build_frontend_architecture_baseline,
    check_frontend_architecture_contracts,
    serialize_frontend_architecture_baseline,
)
from docs_i18n_check import check_documentation_locales
from project_context import (
    backend_modules,
    frontend_module_names,
    relative,
)

REQUIRED_ARCHITECTURE_DOCS = (
    "docs/fr/architecture/README.md",
    "docs/fr/architecture/invariants.md",
    "docs/fr/architecture/state-machines.md",
    "docs/fr/architecture/flows/agent-execution.md",
    "docs/fr/architecture/flows/messaging.md",
    "docs/fr/architecture/flows/process.md",
    "docs/fr/architecture/flows/media-resources.md",
    "docs/fr/architecture/flows/llm-provider-bridges.md",
    "docs/fr/architecture/generated/project-map.json",
    "docs/fr/architecture/generated/project-map.md",
    "docs/en/architecture/README.md",
    "docs/en/architecture/invariants.md",
    "docs/en/architecture/state-machines.md",
    "docs/en/architecture/flows/agent-execution.md",
    "docs/en/architecture/flows/messaging.md",
    "docs/en/architecture/flows/process.md",
    "docs/en/architecture/flows/media-resources.md",
    "docs/en/architecture/flows/llm-provider-bridges.md",
    "docs/en/architecture/generated/project-map.json",
    "docs/en/architecture/generated/project-map.md",
    "front/architecture-baseline.json",
    "_bmad-output/decisions/0001-postgresql-source-of-truth.md",
    "_bmad-output/decisions/0002-agent-driver-boundary.md",
    "_bmad-output/decisions/0003-canonical-messaging-bridges.md",
    "_bmad-output/decisions/0004-declarative-atlas-schema.md",
    "_bmad-output/decisions/0014-llm-provider-bridges.md",
    "_bmad-output/decisions/0042-progressive-module-coupling-contracts.md",
    "_bmad-output/README.md",
    "_bmad-output/initiative-galaris/initiative-galaris.md",
    "_bmad-output/regressions.json",
)


def check_declared_modules(root: Path) -> list[str]:
    errors: list[str] = []
    for module in backend_modules(root):
        if not module["exists"]:
            errors.append(f"backend module {module['name']} has no package at {module['path']}")
    for name in frontend_module_names(root):
        path = root / "front" / Path(*name.split("/"))
        if not path.is_dir():
            errors.append(f"frontend module {name} has no directory at {relative(path, root)}")
    return errors


def skill_frontmatter(path: Path) -> tuple[dict[str, str], str] | None:
    content = path.read_text(encoding="utf-8")
    lines = content.splitlines()
    if not lines or lines[0] != "---":
        return None
    try:
        end = lines.index("---", 1)
    except ValueError:
        return None
    values: dict[str, str] = {}
    for line in lines[1:end]:
        match = re.fullmatch(r"([a-zA-Z_][a-zA-Z0-9_-]*):\s*(.*)", line)
        if match:
            values[match.group(1)] = match.group(2).strip().strip("\"'")
        elif line.strip():
            values["<invalid>"] = line
    return values, content


def _contains_versioned_path(
    root: Path,
    path: str,
    *,
    allowed_local_files: frozenset[str] = frozenset(),
) -> bool:
    """Return whether Git tracks a file below ``path``.

    Developer-local ignored settings must not make the repository architecture gate depend on
    the workstation. Outside a Git checkout, retain the conservative filesystem check used by
    isolated fixtures and source archives.
    """

    def contains_unapproved_local_file() -> bool:
        candidate = root / path
        if not candidate.is_dir() or not allowed_local_files:
            return candidate.exists()
        local_files = {
            item.relative_to(candidate).as_posix()
            for item in candidate.rglob("*")
            if item.is_file() or item.is_symlink()
        }
        return bool(local_files - allowed_local_files)

    manifest = root / ".documentation-tracked-paths"
    if manifest.is_file():
        paths = manifest.read_text(encoding="utf-8").split("\0")
        return any(item == path or item.startswith(f"{path}/") for item in paths)

    try:
        result = subprocess.run(
            ["git", "-C", str(root), "ls-files", "--", path],
            check=False,
            capture_output=True,
            text=True,
        )
    except OSError:
        return contains_unapproved_local_file()
    if result.returncode != 0:
        return contains_unapproved_local_file()
    return bool(result.stdout.strip())


def check_skills(root: Path) -> list[str]:
    errors: list[str] = []
    if not (root / "AGENTS.md").is_file():
        errors.append("AGENTS.md is missing")
    if _contains_versioned_path(root, "CLAUDE.md"):
        errors.append("legacy CLAUDE.md must not exist")
    if _contains_versioned_path(
        root,
        ".claude",
        allowed_local_files=frozenset({"settings.local.json"}),
    ):
        errors.append("legacy .claude directory must not exist")
    if _contains_versioned_path(root, ".codex/skills"):
        errors.append("legacy .codex/skills links must not exist; use .agents/skills")

    skills_root = root / ".agents" / "skills"
    if not skills_root.is_dir():
        return errors + ["missing .agents/skills"]

    seen_names: set[str] = set()
    for directory in sorted(path for path in skills_root.iterdir() if path.is_dir()):
        skill_file = directory / "SKILL.md"
        if not skill_file.is_file():
            errors.append(f"{relative(directory, root)} has no SKILL.md")
            continue
        parsed = skill_frontmatter(skill_file)
        if parsed is None:
            errors.append(f"{relative(skill_file, root)} has invalid frontmatter delimiters")
            continue
        frontmatter, content = parsed
        if set(frontmatter) != {"name", "description"}:
            errors.append(
                f"{relative(skill_file, root)} frontmatter must contain only name and description"
            )
        name = frontmatter.get("name", "")
        description = frontmatter.get("description", "")
        if not re.fullmatch(r"[a-z0-9]+(?:-[a-z0-9]+)*", name):
            errors.append(f"{relative(skill_file, root)} has invalid skill name {name!r}")
        if name != directory.name:
            errors.append(f"skill directory {directory.name!r} must match frontmatter name {name!r}")
        if name in seen_names:
            errors.append(f"duplicate skill name {name!r}")
        seen_names.add(name)
        if len(description) < 20:
            errors.append(f"skill {name!r} needs a more informative description")
        if "TODO" in content:
            errors.append(f"skill {name!r} still contains TODO placeholders")
        openai_yaml = directory / "agents" / "openai.yaml"
        if openai_yaml.is_file() and f"${name}" not in openai_yaml.read_text(encoding="utf-8"):
            errors.append(f"{relative(openai_yaml, root)} default prompt must mention ${name}")
    return errors


def check_bmad(root: Path) -> list[str]:
    output = root / "_bmad-output"
    initiative = output / "initiative-galaris"
    overview = initiative / "initiative-galaris.md"
    tickets = initiative / "tickets"
    manifest = tickets / "tickets.toml"
    if not overview.is_file() or not manifest.is_file():
        return ["BMAD initiative or ticket manifest is missing"]
    errors: list[str] = []
    text = overview.read_text(encoding="utf-8")
    if bmad_status(text) not in {"in-progress", "done", "dropped"}:
        errors.append("BMAD initiative has no valid published status")
    try:
        epics = tomllib.loads(manifest.read_text(encoding="utf-8")).get("epic", [])
    except tomllib.TOMLDecodeError as error:
        return [f"Invalid BMAD ticket manifest: {error}"]
    declared: set[str] = set()
    for epic in epics:
        slug = epic.get("slug", "")
        if not re.fullmatch(r"epic-[a-z0-9-]+", slug) or slug in declared:
            errors.append(f"Invalid or duplicate BMAD epic {slug!r}")
            continue
        declared.add(slug)
        if not (tickets / slug / f"{slug}.md").is_file():
            errors.append(f"Missing BMAD epic {slug}")
        breakdown = tickets / slug / "tickets/tickets.toml"
        if not breakdown.is_file():
            errors.append(f"Missing BMAD ticket breakdown for {slug}")
            continue
        try:
            entries = tomllib.loads(breakdown.read_text(encoding="utf-8")).get("entry")
        except tomllib.TOMLDecodeError as error:
            errors.append(f"Invalid BMAD ticket breakdown for {slug}: {error}")
            continue
        if not isinstance(entries, list) or not entries or not all(isinstance(item, dict) for item in entries):
            errors.append(f"Expected BMAD ticket entries for {slug}")
    links = re.findall(r"\]\(((?:tickets/epic-|\.\./backlog/)[^)]+\.md)\)", text)
    published: set[str] = set()
    published_links: set[str] = set()
    for path in [*tickets.glob("epic-*/*.md"), *(output / "backlog").glob("*.md")]:
        content = path.read_text(encoding="utf-8")
        if "documentation: true" not in content.partition("\n---\n")[0].splitlines():
            continue
        page = publication_path(path.relative_to(root).as_posix())
        status = bmad_status(content)
        is_epic = path.parent.parent == tickets
        if not page or not status or (is_epic and status not in {"in-progress", "done", "dropped"}):
            errors.append(f"Invalid published BMAD ticket {path.name}")
            continue
        if page in published:
            errors.append(f"Duplicate BMAD publication {page}")
        published.add(page)
        if is_epic and path.stem not in declared:
            errors.append(f"Undeclared BMAD epic {path.stem}")
        link = path.relative_to(initiative).as_posix() if is_epic else f"../backlog/{path.name}"
        published_links.add(link)
        if links.count(link) != 1:
            errors.append(f"Expected one initiative link to {link}")
    for link in set(links) - published_links:
        errors.append(f"Missing or unpublished BMAD ticket {link}")
    registry = output / "regressions.json"
    if registry.is_file():
        for case in json.loads(registry.read_text(encoding="utf-8")):
            if not (root / case["evidence"]).is_file():
                errors.append(f"Missing regression evidence for {case['id']}")
    return errors


def check_docs(root: Path) -> list[str]:
    errors = [
        f"missing architecture document {path}"
        for path in REQUIRED_ARCHITECTURE_DOCS
        if not (root / path).is_file()
    ]
    errors.extend(check_documentation_locales(root))
    return errors


def run_checks(root: Path) -> list[str]:
    errors: list[str] = []
    errors.extend(check_declared_modules(root))
    for edge in rust_inventory(root)["dependencies"]:
        source, target = edge["source"], edge["target"]
        if source.startswith("core.") and target.startswith(("app.", "bridge.")):
            errors.append(f"{source} must not depend on {target}")
        if source == "app.agent" and target == "app.work":
            errors.append("app.agent must use the Work port")
    errors.extend(check_frontend_architecture_contracts(root))
    errors.extend(check_skills(root))
    errors.extend(check_bmad(root))
    errors.extend(check_docs(root))
    return sorted(errors)


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", help="Repository root; defaults to the script's repository")
    parser.add_argument(
        "--update-baseline",
        action="store_true",
        help="Replace the progressive architecture baseline with the current graph",
    )
    parser.add_argument("--output", type=Path, help="Output root (defaults to --root)")
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    raw_root = cast(str | None, args.root)
    root = Path(raw_root).resolve() if raw_root else Path(__file__).resolve().parents[2]
    output_root = Path(args.output).resolve() if args.output else root
    if cast(bool, args.update_baseline):
        frontend_baseline = build_frontend_architecture_baseline(root)
        frontend_path = output_root / FRONTEND_BASELINE_PATH
        frontend_path.parent.mkdir(parents=True, exist_ok=True)
        frontend_path.write_text(
            serialize_frontend_architecture_baseline(frontend_baseline),
            encoding="utf-8",
        )
        print(f"updated {FRONTEND_BASELINE_PATH}")
        return 0
    errors = run_checks(root)
    if errors:
        for error in errors:
            print(f"architecture error: {error}")
        return 1
    print("architecture contracts are satisfied")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
