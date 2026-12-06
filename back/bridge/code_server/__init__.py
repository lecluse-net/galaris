"""Composition registration for the independently deployed code-server broker."""

from app.code import register_runtime, read_code_resource, list_code_resources
from app.file_share import register_code_resource_provider
from .adapter import CodeServerRuntime
from .deployment import deploy_connection_code_editor, editor_assets, install_native_console, setup_helper_editor
from app.console import register_editor_installer, register_helper_editor

register_runtime(CodeServerRuntime())
register_editor_installer(deploy_connection_code_editor)
register_helper_editor(editor_assets, setup_helper_editor, install_native_console)
register_code_resource_provider(read_code_resource, list_code_resources)
