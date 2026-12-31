"""Static inventory of Rust declarations. No application code is executed."""
from collections import defaultdict
from pathlib import Path
import re
import json


def backend_modules(root: Path):
    active = (root / "back/modules.rs").read_text().split("pub const ACTIVE:", 1)[1]
    names = re.findall(r'(?:(?:core|app|bridge)::\w+::MODULE|name:\s*"(?:core|app|bridge)\.\w+")', active)
    contributions = sorted((root / "back/bridge").glob("*/capabilities.json"))
    names = [entry for name in names for entry in (
        [f"bridge::{path.parent.name}::MODULE" for path in contributions]
        if name == "bridge::room_polling::MODULE" else [name]
    )]
    if not names:
        raise ValueError("No active Rust modules found")
    modules = []
    for declaration in names:
        name = declaration.split('"')[1] if '"' in declaration else declaration.removesuffix("::MODULE").replace("::", ".")
        layer, domain = name.split(".")
        path = root / "back" / layer / domain
        files = sorted(child.name for child in path.glob("*.rs"))
        if path.with_suffix(".rs").exists():
            files.append(domain + ".rs")
        modules.append(dict(name=name, layer=layer, conditional=False,
                            path=path.relative_to(root).as_posix(), exists=bool(files), capabilities=files))
    return modules


ROUTE = re.compile(r'\.route\(\s*"([^"]+)"\s*,\s*((?:(?:\w+::)*\w+\(\s*[\w:]+\s*\)\s*\.?\s*)+)')
MODEL = re.compile(r'(?:const|static)\s+(\w+):\s*Model\s*=\s*Model\s*\{\s*table:\s*"(\w+)"')
TOOL = re.compile(r'\bTool\s*\{\s*name:\s*"([\w.-]+)"')
DEPENDENCY = re.compile(r'\b(?:crate::)?(app|bridge|core)::(\w+)')
WORKSPACE_CRATE = re.compile(r'\bgalaris_(app|bridge|core)_(\w+)::')
SHARED_SOURCE = re.compile(r'#\[path\s*=\s*"\.\./(\w+)/')


def rust_inventory(root: Path):
    adapters = {
        capability: path.parent.name
        for path in sorted((root / "back/bridge").glob("*/capabilities.json"))
        for capability in json.loads(path.read_text())
        if capability in {"room_polling", "webdav"}
    }
    edges = defaultdict(set)
    method_routers = {}
    mounts = []
    inventory = dict(routes=[], models=[], mcp_tools=[], privileges=[])
    for layer in ("app", "bridge", "core"):
        base = root / "back" / layer
        for path in sorted(base.rglob("*.rs")):
            parts = path.relative_to(base).parts
            if "tests" in parts or path.stem.endswith(("_tests", "tests")) or parts == ("mod.rs",):
                continue
            module = layer + "." + Path(parts[0]).stem
            source = path.relative_to(root).as_posix()
            content = path.read_text()
            references = DEPENDENCY.findall(content) + WORKSPACE_CRATE.findall(content)
            if len(parts) == 2:
                references.extend((layer, name) for name in SHARED_SOURCE.findall(content))
            for section, domain in references:
                if section == "bridge" and domain in {"room_polling", "webdav"}:
                    if domain not in adapters:
                        continue
                    domain = adapters[domain]
                target = section + "." + domain
                if target != module:
                    edges[module, target].add(source)

            def location(match):
                return dict(module=module, file=source, line=content.count("\n", 0, match.start()) + 1)

            # The application owns the path while the adapter binds HTTP methods.
            if layer == "bridge":
                for match in re.finditer(r"fn (\w+)\([^\n]*-> axum::routing::MethodRouter<[^\n]+\n(.*?)\n}", content, re.S):
                    method_routers[parts[0], match[1]] = re.findall(
                        r"\b(get|post|put|delete|patch|head|options|any)\(", match[2]
                    )
            elif layer == "app":
                for match in re.finditer(r'\.route\(\s*"([^"]+)",\s*(\w+)::(\w+)\(', content):
                    mounts.append((location(match), *match.groups()))

            for match in ROUTE.finditer(content):
                for method, handler in re.findall(r'\b(get|post|put|delete|patch|head|options|any)\(\s*([\w:]+)', match[2]):
                    inventory["routes"].append(dict(**location(match), declared_path=match[1],
                                                    method=method.upper(), handler=handler))
            for match in MODEL.finditer(content):
                inventory["models"].append(dict(**location(match), constant=match[1], table=match[2]))
            if "native_capabilities" in source:
                for match in TOOL.finditer(content):
                    inventory["mcp_tools"].append(dict(**location(match), name=match[1],
                                                       namespace=path.stem))
            if path.name == "privileges.rs":
                for match in re.finditer(r'"([A-Z][A-Z_0-9]+)"', content):
                    inventory["privileges"].append(dict(**location(match), constant="DEFINITIONS", value=match[1]))
    for location_info, path, adapter, factory in mounts:
        for method in method_routers.get((adapter, factory), ()):
            inventory["routes"].append(dict(**location_info, declared_path=path,
                                            method=method.upper(), handler=f"{adapter}::{factory}"))
    inventory["dependencies"] = [
        dict(source=src, target=dst, files=sorted(files)) for (src, dst), files in sorted(edges.items())
    ]
    return inventory
