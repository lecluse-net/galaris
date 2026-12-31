"""Generate a deterministic, code-derived map of the Galaris project.

The generator deliberately relies on the standard library and static analysis. It must not
import application modules: imports can require settings, a database, or external services.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from collections import defaultdict
from pathlib import Path
from typing import Literal, TypedDict, cast

from rust_inventory import backend_modules, rust_inventory


Layer = Literal["core", "app", "bridge"]
# Application wiring used to live at the frontend root. Keep it separate
# from module dependencies. The eager import graph covers both.
FRONTEND_COMPOSITION = Path("core/util/composition")
FRONTEND_CAPABILITIES = (
    "pages",
    "components",
    "services",
    "stores",
    "navigation.ts",
    "i18n.ts",
    "presentation.ts",
)


class BackendModule(TypedDict):
    name: str
    layer: Layer
    conditional: bool
    path: str
    exists: bool
    capabilities: list[str]


class FrontendPage(TypedDict):
    module: str
    file: str
    route_hint: str


class FrontendModule(TypedDict):
    name: str
    layer: Literal["core", "app", "bridge"]
    path: str
    exists: bool
    capabilities: list[str]
    pages: list[FrontendPage]


class DependencyEdge(TypedDict):
    source: str
    target: str
    files: list[str]


class ModuleDependencyDegree(TypedDict):
    module: str
    count: int
    modules: list[str]


class DependencyMetrics(TypedDict):
    domain_edges: int
    direct_cycles: list[list[str]]
    strongly_connected_components: list[list[str]]
    fan_in: list[ModuleDependencyDegree]
    fan_out: list[ModuleDependencyDegree]


class RouteInfo(TypedDict):
    module: str
    method: str
    declared_path: str
    handler: str
    file: str
    line: int


class ModelInfo(TypedDict):
    module: str
    constant: str
    table: str
    file: str
    line: int


class McpToolInfo(TypedDict):
    module: str
    namespace: str
    name: str
    file: str
    line: int


class PrivilegeInfo(TypedDict):
    module: str
    constant: str
    value: str
    file: str
    line: int


class SettingsMap(TypedDict):
    declared: list[str]
    env_example: list[str]
    missing_from_env_example: list[str]
    env_only: list[str]


class BackendMap(TypedDict):
    modules: list[BackendModule]
    dependencies: list[DependencyEdge]
    dependency_metrics: DependencyMetrics
    routes: list[RouteInfo]
    models: list[ModelInfo]
    mcp_tools: list[McpToolInfo]
    privileges: list[PrivilegeInfo]


class FrontendMap(TypedDict):
    modules: list[FrontendModule]
    dependencies: list[DependencyEdge]
    dependency_metrics: DependencyMetrics
    pages: list[FrontendPage]


class ProjectMap(TypedDict):
    schema_version: int
    generated_by: str
    backend: BackendMap
    frontend: FrontendMap
    settings: SettingsMap


def relative(path: Path, root: Path) -> str:
    return path.relative_to(root).as_posix()


def contains_source(path: Path, suffixes: frozenset[str]) -> bool:
    """Ignore empty directories and bytecode absent from a source snapshot."""
    return any(item.is_file() and item.suffix in suffixes for item in path.rglob("*"))


def frontend_module_names(root: Path) -> list[str]:
    content = (root / "front" / "modules.ts").read_text(encoding="utf-8")
    names = re.findall(r"['\"]((?:core|app|bridge)/[a-zA-Z0-9_]+)['\"]", content)
    names.extend(f"bridge/{file.parent.name}" for file in sorted((root / "front/bridge").glob("*/generatedAccess.ts")))
    return list(dict.fromkeys(names))


def page_route_hint(module_name: str, page: Path, pages_root: Path) -> str:
    if page.is_file():
        route_block = re.search(r'<route\s+lang="json">(.*?)</route>', page.read_text(encoding="utf-8"), re.S)
        if route_block:
            route: object = json.loads(route_block.group(1))
            if isinstance(route, dict):
                path = cast(dict[str, object], route).get("path")
                if isinstance(path, str):
                    return path
    relative_page = page.relative_to(pages_root).with_suffix("")
    segments = list(relative_page.parts)
    if segments and segments[-1] == "index":
        segments.pop()

    route_segments: list[str] = [module_name.rsplit("/", 1)[-1]]
    for segment in segments:
        catch_all = re.fullmatch(r"\[\.\.\.([a-zA-Z0-9_]+)\]", segment)
        optional = re.fullmatch(r"\[\[([a-zA-Z0-9_]+)\]\]", segment)
        dynamic = re.fullmatch(r"\[([a-zA-Z0-9_]+)\]", segment)
        if catch_all:
            route_segments.append(f":{catch_all.group(1)}(.*)*")
        elif optional:
            route_segments.append(f":{optional.group(1)}?")
        elif dynamic:
            route_segments.append(f":{dynamic.group(1)}")
        else:
            route_segments.append(segment)
    return "/" + "/".join(route_segments)


def frontend_modules(root: Path) -> tuple[list[FrontendModule], list[FrontendPage]]:
    modules: list[FrontendModule] = []
    all_pages: list[FrontendPage] = []
    for name in frontend_module_names(root):
        path = root / "front" / Path(*name.split("/"))
        capabilities = [
            item for item in FRONTEND_CAPABILITIES
            if (path / item).is_file()
            or contains_source(path / item, frozenset({".ts", ".vue"}))
        ]
        pages: list[FrontendPage] = []
        pages_root = path / "pages"
        if pages_root.is_dir():
            for page in sorted(pages_root.rglob("*.vue")):
                info: FrontendPage = {
                    "module": name,
                    "file": relative(page, root),
                    "route_hint": page_route_hint(name, page, pages_root),
                }
                pages.append(info)
                all_pages.append(info)
        layer = cast(Literal["core", "app", "bridge"], name.split("/", 1)[0])
        modules.append(
            {
                "name": name,
                "layer": layer,
                "path": relative(path, root),
                "exists": path.is_dir(),
                "capabilities": sorted(capabilities),
                "pages": pages,
            }
        )
    return modules, sorted(all_pages, key=lambda item: (item["route_hint"], item["file"]))


def production_frontend_files(root: Path) -> list[Path]:
    """Return Vue and TypeScript sources owned by the frontend modules."""

    files: list[Path] = []
    for layer in ("core", "app", "bridge"):
        layer_root = root / "front" / layer
        if not layer_root.exists():
            continue
        for path in layer_root.rglob("*"):
            if path.is_relative_to(root / "front" / FRONTEND_COMPOSITION):
                continue
            if path.is_file() and path.suffix in {".ts", ".vue"}:
                files.append(path)
    return sorted(files)


def frontend_module_key(path: Path, root: Path) -> str:
    parts = path.relative_to(root / "front").parts
    if len(parts) < 2:
        raise ValueError(f"Cannot derive a frontend module from {path}")
    return f"{parts[0]}/{Path(parts[1]).stem}"


_STATIC_FRONTEND_IMPORT = re.compile(
    r"(?:import|export)\s+(?:type\s+)?(?:[^\"']*?\sfrom\s*)?[\"']([^\"']+)[\"']"
)
_DYNAMIC_FRONTEND_IMPORT = re.compile(r"import\(\s*[\"']([^\"']+)[\"']\s*\)")


def frontend_import_specifiers(content: str) -> list[str]:
    """Extract static and literal dynamic ES module specifiers deterministically."""

    return sorted(
        set(_STATIC_FRONTEND_IMPORT.findall(content))
        | set(_DYNAMIC_FRONTEND_IMPORT.findall(content))
    )


def resolve_frontend_import(
    path: Path,
    specifier: str,
    root: Path,
) -> tuple[str, str] | None:
    """Resolve an internal import to its module and normalized alias."""

    front_root = root / "front"
    if specifier.startswith("@/"):
        relative_target = Path(specifier[2:])
    elif specifier.startswith("."):
        try:
            relative_target = (path.parent / specifier).resolve().relative_to(
                front_root.resolve()
            )
        except ValueError:
            return None
    else:
        return None

    if relative_target.is_relative_to(FRONTEND_COMPOSITION):
        return None
    parts = relative_target.parts
    if len(parts) < 2 or parts[0] not in {"core", "app", "bridge"}:
        return None
    module = f"{parts[0]}/{Path(parts[1]).stem}"
    normalized = "@/" + relative_target.as_posix()
    return module, normalized


def frontend_dependencies(root: Path) -> list[DependencyEdge]:
    edge_files: dict[tuple[str, str], set[str]] = defaultdict(set)
    for path in production_frontend_files(root):
        source = frontend_module_key(path, root)
        content = path.read_text(encoding="utf-8")
        for specifier in frontend_import_specifiers(content):
            resolved = resolve_frontend_import(path, specifier, root)
            if resolved is None:
                continue
            target, _ = resolved
            if source != target:
                edge_files[(source, target)].add(relative(path, root))
    return [
        {"source": source, "target": target, "files": sorted(files)}
        for (source, target), files in sorted(edge_files.items())
    ]


def is_domain_module(name: str) -> bool:
    return (
        name.startswith("app.")
        or name.startswith("bridge.")
        or name.startswith("app/")
        or name.startswith("bridge/")
    )


def strongly_connected_components(edges: list[DependencyEdge]) -> list[list[str]]:
    adjacency: dict[str, set[str]] = defaultdict(set)
    nodes: set[str] = set()
    for edge in edges:
        source = edge["source"]
        target = edge["target"]
        if not is_domain_module(source) or not is_domain_module(target):
            continue
        nodes.update((source, target))
        adjacency[source].add(target)

    next_index = 0
    indices: dict[str, int] = {}
    lowlinks: dict[str, int] = {}
    stack: list[str] = []
    on_stack: set[str] = set()
    components: list[list[str]] = []

    def visit(module: str) -> None:
        nonlocal next_index
        indices[module] = next_index
        lowlinks[module] = next_index
        next_index += 1
        stack.append(module)
        on_stack.add(module)

        for target in sorted(adjacency[module]):
            if target not in indices:
                visit(target)
                lowlinks[module] = min(lowlinks[module], lowlinks[target])
            elif target in on_stack:
                lowlinks[module] = min(lowlinks[module], indices[target])

        if lowlinks[module] != indices[module]:
            return
        component: list[str] = []
        while stack:
            member = stack.pop()
            on_stack.remove(member)
            component.append(member)
            if member == module:
                break
        if len(component) > 1:
            components.append(sorted(component))

    for module in sorted(nodes):
        if module not in indices:
            visit(module)
    return sorted(components)


def dependency_metrics(edges: list[DependencyEdge]) -> DependencyMetrics:
    domain_edges = [
        edge
        for edge in edges
        if is_domain_module(edge["source"]) and is_domain_module(edge["target"])
    ]
    pairs = {(edge["source"], edge["target"]) for edge in domain_edges}
    direct_cycles = sorted(
        [source, target]
        for source, target in pairs
        if source < target and (target, source) in pairs
    )

    outgoing: dict[str, set[str]] = defaultdict(set)
    incoming: dict[str, set[str]] = defaultdict(set)
    for source, target in pairs:
        outgoing[source].add(target)
        incoming[target].add(source)

    def degrees(values: dict[str, set[str]]) -> list[ModuleDependencyDegree]:
        return sorted(
            (
                {"module": module, "count": len(modules), "modules": sorted(modules)}
                for module, modules in values.items()
            ),
            key=lambda item: (-item["count"], item["module"]),
        )

    return {
        "domain_edges": len(domain_edges),
        "direct_cycles": direct_cycles,
        "strongly_connected_components": strongly_connected_components(domain_edges),
        "fan_in": degrees(incoming),
        "fan_out": degrees(outgoing),
    }


def settings_map(root: Path) -> SettingsMap:
    settings = (root / "back/core/settings/mod.rs").read_text()
    declared = set(re.findall(r'"([A-Z][A-Z_0-9]+)"', settings))

    env_path = root / ".env.example"
    env_names: set[str] = set()
    if env_path.is_file():
        for line in env_path.read_text(encoding="utf-8").splitlines():
            match = re.match(r"^#?\s*([A-Z][A-Z0-9_]*)=", line.strip())
            if match:
                env_names.add(match.group(1))

    return {
        "declared": sorted(declared),
        "env_example": sorted(env_names),
        "missing_from_env_example": sorted(declared - env_names),
        "env_only": sorted(env_names - declared),
    }


def build_project_map(root: Path) -> ProjectMap:
    inventory = rust_inventory(root)
    front_modules, pages = frontend_modules(root)
    dependencies = inventory["dependencies"]
    front_dependencies = frontend_dependencies(root)
    return {
        "schema_version": 4,
        "generated_by": "tooling/documentation/project_context.py",
        "backend": {
            "modules": backend_modules(root),
            "dependencies": dependencies,
            "dependency_metrics": dependency_metrics(dependencies),
            "routes": inventory["routes"],
            "models": inventory["models"],
            "mcp_tools": inventory["mcp_tools"],
            "privileges": inventory["privileges"],
        },
        "frontend": {
            "modules": front_modules,
            "dependencies": front_dependencies,
            "dependency_metrics": dependency_metrics(front_dependencies),
            "pages": pages,
        },
        "settings": settings_map(root),
    }


def md_cell(value: str) -> str:
    return value.replace("|", "\\|").replace("\n", " ")


def md_list(values: list[str]) -> str:
    return ", ".join(f"`{md_cell(value)}`" for value in values) if values else "—"


def render_markdown(
    project: ProjectMap,
    language: Literal["fr", "en"] = "fr",
) -> str:
    backend = project["backend"]
    metrics = backend["dependency_metrics"]
    frontend = project["frontend"]
    frontend_metrics = frontend["dependency_metrics"]
    settings = project["settings"]

    def tr(french: str, english: str) -> str:
        return english if language == "en" else french

    yes = tr("oui", "yes")
    no = tr("non", "no")
    lines: list[str] = [
        tr(
            '<p align="right"><strong>Français</strong> · <a href="../../../en/architecture/generated/project-map.md">English</a></p>',
            '<p align="right"><a href="../../../fr/architecture/generated/project-map.md">Français</a> · <strong>English</strong></p>',
        ),
        "",
        tr("# Cartographie générée de Galaris", "# Generated Galaris Project Map"),
        "",
        tr(
            "> Généré par `tooling/documentation/project_context.py`. Ne pas modifier à la main.",
            "> Generated by `tooling/documentation/project_context.py`. Do not edit manually.",
        ),
        "",
        tr(
            "Cette vue est un index statique du code, pas une spécification métier. Les contrats et",
            "This view is a static index of the code, not a business specification. Contracts and",
        ),
        tr(
            "tests restent l’autorité sur le comportement.",
            "tests remain authoritative for behavior.",
        ),
        "",
        tr("## Résumé", "## Summary"),
        "",
        tr(
            f"- {len(backend['modules'])} modules backend déclarés ;",
            f"- {len(backend['modules'])} declared backend modules;",
        ),
        tr(
            f"- {len(frontend['modules'])} modules frontend déclarés ;",
            f"- {len(frontend['modules'])} declared frontend modules;",
        ),
        tr(
            f"- {len(backend['dependencies'])} arêtes de dépendance backend ;",
            f"- {len(backend['dependencies'])} backend dependency edges;",
        ),
        tr(
            f"- {len(frontend['dependencies'])} arêtes de dépendance frontend ;",
            f"- {len(frontend['dependencies'])} frontend dependency edges;",
        ),
        tr(
            f"- {metrics['domain_edges']} arêtes entre domaines `app`/`bridge` ;",
            f"- {metrics['domain_edges']} edges between `app`/`bridge` domains;",
        ),
        tr(
            f"- {len(metrics['direct_cycles'])} paires de domaines directement "
            "bidirectionnelles ;",
            f"- {len(metrics['direct_cycles'])} directly bidirectional domain pairs;",
        ),
        tr(
            f"- {len(metrics['strongly_connected_components'])} composantes fortement "
            "connexes ;",
            f"- {len(metrics['strongly_connected_components'])} strongly connected "
            "components;",
        ),
        tr(
            f"- {len(frontend_metrics['direct_cycles'])} paires frontend directement "
            "bidirectionnelles ;",
            f"- {len(frontend_metrics['direct_cycles'])} directly bidirectional frontend "
            "pairs;",
        ),
        tr(
            f"- {len(backend['routes'])} handlers HTTP/WebSocket détectés ;",
            f"- {len(backend['routes'])} detected HTTP/WebSocket handlers;",
        ),
        tr(
            f"- {len(backend['models'])} tables DbAdmin détectées ;",
            f"- {len(backend['models'])} detected DbAdmin tables;",
        ),
        tr(
            f"- {len(backend['mcp_tools'])} outils MCP natifs détectés ;",
            f"- {len(backend['mcp_tools'])} detected native MCP tools;",
        ),
        tr(
            f"- {len(frontend['pages'])} pages Vue détectées.",
            f"- {len(frontend['pages'])} detected Vue pages.",
        ),
        "",
        tr("## Modules backend", "## Backend Modules"),
        "",
        tr(
            "| Module | Couche | Conditionnel | Existe | Fichiers Rust |",
            "| Module | Layer | Conditional | Exists | Rust files |",
        ),
        "|---|---|---:|---:|---|",
    ]
    for module in backend["modules"]:
        lines.append(
            f"| `{module['name']}` | {module['layer']} | {yes if module['conditional'] else no} | "
            f"{yes if module['exists'] else f'**{no}**'} | {md_list(module['capabilities'])} |"
        )

    lines.extend(
        [
            "",
            tr("## Modules frontend", "## Frontend Modules"),
            "",
            tr(
                "| Module | Existe | Capacités | Pages |",
                "| Module | Exists | Capabilities | Pages |",
            ),
            "|---|---:|---|---:|",
        ]
    )
    for module in frontend["modules"]:
        lines.append(
            f"| `{module['name']}` | {yes if module['exists'] else f'**{no}**'} | "
            f"{md_list(module['capabilities'])} | {len(module['pages'])} |"
        )

    lines.extend(
        [
            "",
            tr(
                "## Dépendances backend inter-modules",
                "## Inter-module Backend Dependencies",
            ),
            "",
            tr("| Source | Cible | Fichiers |", "| Source | Target | Files |"),
            "|---|---|---|",
        ]
    )
    for edge in backend["dependencies"]:
        lines.append(f"| `{edge['source']}` | `{edge['target']}` | {md_list(edge['files'])} |")

    lines.extend(
        [
            "",
            tr(
                "## Dépendances frontend inter-modules",
                "## Inter-module Frontend Dependencies",
            ),
            "",
            tr("| Source | Cible | Fichiers |", "| Source | Target | Files |"),
            "|---|---|---|",
        ]
    )
    for edge in frontend["dependencies"]:
        lines.append(
            f"| `{edge['source']}` | `{edge['target']}` | {md_list(edge['files'])} |"
        )

    lines.extend(
        [
            "",
            tr(
                "## Métriques de couplage des domaines backend",
                "## Backend Domain Coupling Metrics",
            ),
            "",
            tr(
                "> Ces métriques portent sur les arêtes entre modules `app.*` et `bridge.*`.",
                "> These metrics cover edges between `app.*` and `bridge.*` modules.",
            ),
            tr(
                "> Le manifeste et la baseline d’architecture déterminent les régressions admises.",
                "> The architecture manifest and baseline determine the accepted regressions.",
            ),
            "",
            "### Fan-out",
            "",
            tr("| Module | Nombre | Dépendances |", "| Module | Count | Dependencies |"),
            "|---|---:|---|",
        ]
    )
    for degree in metrics["fan_out"]:
        lines.append(
            f"| `{degree['module']}` | {degree['count']} | {md_list(degree['modules'])} |"
        )

    lines.extend(
        [
            "",
            "### Fan-in",
            "",
            tr("| Module | Nombre | Dépendants |", "| Module | Count | Dependents |"),
            "|---|---:|---|",
        ]
    )
    for degree in metrics["fan_in"]:
        lines.append(
            f"| `{degree['module']}` | {degree['count']} | {md_list(degree['modules'])} |"
        )

    lines.extend(
        [
            "",
            tr("### Cycles directs", "### Direct Cycles"),
            "",
        ]
    )
    if metrics["direct_cycles"]:
        lines.extend(
            f"- `{source}` ↔ `{target}`"
            for source, target in metrics["direct_cycles"]
        )
    else:
        lines.append(tr("Aucun cycle direct détecté.", "No direct cycle detected."))

    lines.extend(
        [
            "",
            tr(
                "### Composantes fortement connexes",
                "### Strongly Connected Components",
            ),
            "",
        ]
    )
    if metrics["strongly_connected_components"]:
        lines.extend(
            f"- {md_list(component)}"
            for component in metrics["strongly_connected_components"]
        )
    else:
        lines.append(
            tr("Aucune composante cyclique détectée.", "No cyclic component detected.")
        )

    lines.extend(
        [
            "",
            tr(
                "## Métriques de couplage des domaines frontend",
                "## Frontend Domain Coupling Metrics",
            ),
            "",
            tr(
                "> Ces métriques portent sur les imports entre modules `app/*` et `bridge/*`.",
                "> These metrics cover imports between `app/*` and `bridge/*` modules.",
            ),
            "",
            "### Fan-out frontend",
            "",
            tr("| Module | Nombre | Dépendances |", "| Module | Count | Dependencies |"),
            "|---|---:|---|",
        ]
    )
    for degree in frontend_metrics["fan_out"]:
        lines.append(
            f"| `{degree['module']}` | {degree['count']} | {md_list(degree['modules'])} |"
        )
    lines.extend(
        [
            "",
            "### Fan-in frontend",
            "",
            tr("| Module | Nombre | Dépendants |", "| Module | Count | Dependents |"),
            "|---|---:|---|",
        ]
    )
    for degree in frontend_metrics["fan_in"]:
        lines.append(
            f"| `{degree['module']}` | {degree['count']} | {md_list(degree['modules'])} |"
        )
    lines.extend(["", tr("### Cycles directs frontend", "### Direct Frontend Cycles"), ""])
    if frontend_metrics["direct_cycles"]:
        lines.extend(
            f"- `{source}` ↔ `{target}`"
            for source, target in frontend_metrics["direct_cycles"]
        )
    else:
        lines.append(tr("Aucun cycle direct détecté.", "No direct cycle detected."))
    lines.extend(
        [
            "",
            tr(
                "### Composantes fortement connexes frontend",
                "### Strongly Connected Frontend Components",
            ),
            "",
        ]
    )
    if frontend_metrics["strongly_connected_components"]:
        lines.extend(
            f"- {md_list(component)}"
            for component in frontend_metrics["strongly_connected_components"]
        )
    else:
        lines.append(
            tr("Aucune composante cyclique détectée.", "No cyclic component detected.")
        )

    lines.extend(
        [
            "",
            tr("## Routes backend déclarées", "## Declared Backend Routes"),
            "",
            tr(
                "> Les préfixes ajoutés lors de l’agrégation de routers ne peuvent pas tous être",
                "> Prefixes added while aggregating routers cannot all be reconstructed",
            ),
            tr(
                "> reconstruits statiquement ; `declared_path` décrit le préfixe local détecté.",
                "> statically; `declared_path` describes the detected local prefix.",
            ),
            "",
            tr(
                "| Méthode | Chemin déclaré | Module | Handler | Source |",
                "| Method | Declared Path | Module | Handler | Source |",
            ),
            "|---|---|---|---|---|",
        ]
    )
    for route in backend["routes"]:
        source = f"{route['file']}:{route['line']}"
        lines.append(
            f"| {route['method']} | `{md_cell(route['declared_path'])}` | `{route['module']}` | "
            f"`{route['handler']}` | `{source}` |"
        )

    lines.extend(
        [
            "",
            tr("## Modèles DbAdmin", "## DbAdmin Models"),
            "",
            tr(
                "| Table | Constante | Module | Source |",
                "| Table | Constant | Module | Source |",
            ),
            "|---|---|---|---|",
        ]
    )
    for model in backend["models"]:
        source = f"{model['file']}:{model['line']}"
        lines.append(
            f"| `{model['table']}` | `{model['constant']}` | `{model['module']}` | "
            f"`{source}` |"
        )

    lines.extend(
        [
            "",
            tr("## Outils MCP natifs", "## Native MCP Tools"),
            "",
            tr(
                "| Nom | Namespace | Module | Source |",
                "| Name | Namespace | Module | Source |",
            ),
            "|---|---|---|---|",
        ]
    )
    for tool in backend["mcp_tools"]:
        source = f"{tool['file']}:{tool['line']}"
        lines.append(
            f"| `{tool['name']}` | `{tool['namespace']}` | `{tool['module']}` | "
            f"`{source}` |"
        )

    lines.extend(
        [
            "",
            tr("## Privilèges déclarés", "## Declared Privileges"),
            "",
            tr(
                "| Constante | Module | Libellé | Source |",
                "| Constant | Module | Label | Source |",
            ),
            "|---|---|---|---|",
        ]
    )
    for privilege in backend["privileges"]:
        source = f"{privilege['file']}:{privilege['line']}"
        lines.append(
            f"| `{privilege['constant']}` | `{privilege['module']}` | "
            f"{md_cell(privilege['value'])} | `{source}` |"
        )

    lines.extend(
        [
            "",
            tr("## Pages frontend", "## Frontend Pages"),
            "",
            tr(
                "| Route indicative | Module | Source |",
                "| Indicative Route | Module | Source |",
            ),
            "|---|---|---|",
        ]
    )
    for page in frontend["pages"]:
        lines.append(f"| `{page['route_hint']}` | `{page['module']}` | `{page['file']}` |")

    lines.extend(
        [
            "",
            tr("## Configuration", "## Configuration"),
            "",
            tr(
                f"- Settings déclarés : {len(settings['declared'])}.",
                f"- Declared settings: {len(settings['declared'])}.",
            ),
            tr(
                f"- Variables dans `.env.example` : {len(settings['env_example'])}.",
                f"- Variables in `.env.example`: {len(settings['env_example'])}.",
            ),
            tr(
                "- Settings sans entrée `.env.example` : "
                f"{md_list(settings['missing_from_env_example'])}.",
                "- Settings without an `.env.example` entry: "
                f"{md_list(settings['missing_from_env_example'])}.",
            ),
            tr(
                "- Entrées `.env.example` sans champ direct dans `Settings` : "
                f"{md_list(settings['env_only'])}.",
                "- `.env.example` entries without a direct `Settings` field: "
                f"{md_list(settings['env_only'])}.",
            ),
            "",
        ]
    )
    return "\n".join(lines)


def rendered_files(root: Path) -> dict[Path, str]:
    project = build_project_map(root)
    serialized = json.dumps(project, indent=2, ensure_ascii=False, sort_keys=True) + "\n"
    outputs: dict[Path, str] = {}
    for language in ("fr", "en"):
        output_dir = root / "docs" / language / "architecture" / "generated"
        outputs[output_dir / "project-map.json"] = serialized
        outputs[output_dir / "project-map.md"] = render_markdown(project, language)
    return outputs


def write_outputs(outputs: dict[Path, str]) -> None:
    for path, content in outputs.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
        print(f"generated {path}")


def check_outputs(outputs: dict[Path, str]) -> bool:
    stale: list[Path] = []
    for path, expected in outputs.items():
        actual = path.read_text(encoding="utf-8") if path.is_file() else None
        if actual != expected:
            stale.append(path)
    if stale:
        for path in stale:
            print(f"stale or missing: {path}", file=sys.stderr)
        print("Run `make project-context` to regenerate the project map.", file=sys.stderr)
        return False
    print("project context is up to date")
    return True


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", help="Repository root; defaults to the script's repository")
    parser.add_argument(
        "--check",
        action="store_true",
        help="Fail instead of writing when output differs",
    )
    parser.add_argument("--output", type=Path, help="Output root (defaults to --root)")
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    raw_root = cast(str | None, args.root)
    root = Path(raw_root).resolve() if raw_root else Path(__file__).resolve().parents[2]
    output_root = Path(args.output).resolve() if args.output else root
    outputs = rendered_files(root)
    if output_root != root:
        outputs = {output_root / path.relative_to(root): content for path, content in outputs.items()}
    if cast(bool, args.check):
        return 0 if check_outputs(outputs) else 1
    write_outputs(outputs)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
