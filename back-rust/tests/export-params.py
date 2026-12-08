"""Export the Python parameter contract for the independent Rust binary.

Run with the repository mounted in a Python container. Use --check to detect
changes in the reference declaration without touching the working tree.
"""

import argparse
import ast
import importlib
import json
from pathlib import Path
import sys
from types import ModuleType


ROOT = Path(__file__).resolve().parents[2]
REFERENCE = ROOT / "back/core/params"
OUTPUT = ROOT / "back-rust/src/core/params/catalogue.json"


def reference_contract():
    # These two declaration-only modules do not need a Settings environment,
    # dependencies, the Python application or a database.
    package_name = "params_reference"
    package = ModuleType(package_name)
    package.__path__ = [str(REFERENCE)]
    sys.modules[package_name] = package
    return (
        importlib.import_module(f"{package_name}.consts"),
        importlib.import_module(f"{package_name}.access"),
    )


def literal(node):
    if isinstance(node, ast.BinOp) and isinstance(node.op, (ast.Div, ast.Mult)):
        left, right = literal(node.left), literal(node.right)
        return left / right if isinstance(node.op, ast.Div) else left * right
    return ast.literal_eval(node)


def runtime_field(name, field, aliases):
    annotation = field.annotation
    if isinstance(annotation, ast.Name) and annotation.id in aliases:
        annotation = aliases[annotation.id]
    if isinstance(annotation, ast.Subscript) and ast.unparse(annotation.value) == "Literal":
        items = annotation.slice
        choices = items.elts if isinstance(items, ast.Tuple) else [items]
        return {"kind": "choice", "choices": [literal(value) for value in choices]}
    kind = {"bool": "boolean", "str": "text", "int": "integer", "float": "float"}[
        ast.unparse(annotation)
    ]
    result = {"kind": kind}
    if isinstance(field.value, ast.Call) and ast.unparse(field.value.func) == "Field":
        bounds = {"ge", "gt", "le", "lt", "min_length", "max_length"}
        for keyword in field.value.keywords:
            if keyword.arg in bounds:
                result[keyword.arg] = literal(keyword.value)
            elif keyword.arg not in {"default", "repr", "allow_inf_nan"}:
                raise ValueError(f"Unhandled RuntimeSettings constraint for {name}: {keyword.arg}")
    return result


def canonical_name(name):
    if name.startswith("TASK_") or name in {
        "ai.task-objective-system-prompt", "services.task_run_policies_merged",
    }:
        return name.replace("TASK_", "WORK_", 1).replace("task", "work", 1)
    return name


def export():
    consts, access = reference_contract()
    runtime = ast.parse((REFERENCE / "runtime_settings.py").read_text())
    settings = next(node for node in runtime.body if isinstance(node, ast.ClassDef) and node.name == "RuntimeSettings")
    aliases = {
        ast.unparse(node.targets[0]): node.value
        for node in runtime.body if isinstance(node, ast.Assign) and len(node.targets) == 1
    }
    fields = {
        ast.unparse(node.target): node for node in settings.body if isinstance(node, ast.AnnAssign)
    }
    dbadmin = ast.parse((REFERENCE / "dbadmin.py").read_text())
    old_environment = next(
        assignment.value for assignment in dbadmin.body
        if isinstance(assignment, ast.Assign)
        and any(ast.unparse(target) == "_LEGACY_OPERATION_PARAMS" for target in assignment.targets)
    )
    legacy_environment = {getattr(consts.Params, field.attr) for field in old_environment.elts}
    rules = {
        "PLATFORM_SMTP_FROM": "email",
        "LOGFIRE_TOKEN": "logfire_token",
        "WEB_PUSH_VAPID_SUBJECT": "web_push_subject",
        "HARNESS_MANAGER_URL": "manager_url",
        "HARNESS_MANAGER_GALARIS_API_URL": "manager_url",
        "HARNESS_MANAGER_SECRET": "fernet_key",
        "PROCESS_N8N_BASE_URL": "process_url",
        "PROCESS_N8N_WEBHOOK_BASE_URL": "process_url",
        "PROCESS_GALARIS_BASE_URL": "process_url",
        "MESSENGER_ENABLED_CHANNELS": "messenger_channels",
        "MESSENGER_ONE_BOT_SECRET_KEY": "provider_secret",
        "MESSENGER_WHATSAPP_APP_SECRET": "provider_secret",
        "MESSENGER_WHATSAPP_VERIFY_TOKEN": "provider_verify_token",
    }
    validators = {
        literal(argument)
        for method in settings.body if isinstance(method, ast.FunctionDef)
        for decorator in method.decorator_list
        if isinstance(decorator, ast.Call) and ast.unparse(decorator.func) == "field_validator"
        for argument in decorator.args
    }
    if validators != rules.keys():
        raise ValueError(f"Update native runtime validation for {validators ^ rules.keys()}")
    result = []
    for name, config in sorted(consts.DEFAULT_PARAMS.items(), key=lambda pair: canonical_name(pair[0])):
        row = {"name": canonical_name(name), "default": config["value"]}
        if name in consts.SECRET_PARAMS:
            row["secret"] = True
        if name in legacy_environment:
            row["legacy_environment"] = True
        policy = access.parameter_privileges(name)
        if policy:
            row["privileges"] = [code.replace("TASK_CONFIG_", "WORK_CONFIG_", 1) for code in policy]
        if runtime_name := config.get("runtime_field"):
            row["runtime"] = runtime_field(runtime_name, fields[runtime_name], aliases)
            if runtime_name in rules:
                row["runtime"]["rule"] = rules[runtime_name]
        if config.get("kind") == "prompt":
            prompt = REFERENCE / "prompt_defaults" / f"{name}.md"
            # The native agentic pipeline owns the renamed Work defaults.
            external_default = name in {"ai.task-objective-system-prompt", "ai.planner-system-prompt"}
            row["prompt"] = {
                "default": prompt.read_text(encoding="utf-8").rstrip("\n") if prompt.is_file() and not external_default else None,
                "empty_uses_default": config.get("empty_uses_default", False),
                "display_default": config.get("display_default", False),
            }
        result.append(row)
    return json.dumps(result, ensure_ascii=False, indent=2) + "\n"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    catalogue = export()
    if args.check:
        if OUTPUT.read_text(encoding="utf-8") != catalogue:
            raise SystemExit("Native parameter catalogue does not match the Python declarations")
    else:
        sys.stdout.write(catalogue)
