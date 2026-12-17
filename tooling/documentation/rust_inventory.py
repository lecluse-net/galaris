"""Static inventory of Rust declarations. No application code is executed."""
from collections import defaultdict
from pathlib import Path
import re


def backend_modules(root: Path):
    active = (root / "back/modules.rs").read_text().split("pub const ACTIVE:", 1)[1]
    names = re.findall(r'(?:(?:core|app|bridge)::\w+::MODULE|name:\s*"(?:core|app|bridge)\.\w+")', active)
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


def rust_inventory(root: Path):
    edges = defaultdict(set)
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
            for section, domain in DEPENDENCY.findall(content):
                target = section + "." + domain
                if target != module:
                    edges[module, target].add(source)

            def location(match):
                return dict(module=module, file=source, line=content.count("\n", 0, match.start()) + 1)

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
    inventory["dependencies"] = [
        dict(source=src, target=dst, files=sorted(files)) for (src, dst), files in sorted(edges.items())
    ]
    return inventory
