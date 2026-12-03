"""Versioned declarative plugin bundle and inventory contracts."""

from datetime import datetime
from typing import Annotated, Literal

from pydantic import BaseModel, ConfigDict, Field, StringConstraints

Version = Annotated[str, StringConstraints(pattern=r"^(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})$")]
PluginCode = Annotated[str, StringConstraints(
    max_length=100, pattern=r"^[a-z][a-z0-9-]*(\.[a-z][a-z0-9-]*)+$"
)]
Digest = Annotated[str, StringConstraints(pattern=r"^[0-9a-f]{64}$")]
Compatibility = Literal[
    "supported", "host_version", "untrusted_publisher", "unsupported_service",
    "native_publisher_required", "legacy_executable", "revoked", "unsupported_runtime",
]
Operation = Literal["installed", "activated", "deactivated", "removed", "activation_error", "revoked"]


def version_parts(value: str) -> tuple[int, ...]:
    return tuple(int(part) for part in value.split("."))


class ManifestModel(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True, str_strip_whitespace=True)


class LocalizedText(ManifestModel):
    en: str = Field(min_length=1, max_length=2000)
    fr: str = Field(min_length=1, max_length=2000)


class PresetContribution(ManifestModel):
    family: Literal["service_preset"]
    code: str = Field(max_length=100, pattern=r"^[a-z][a-z0-9-]*$")
    label: LocalizedText
    contract_version: Literal[1]
    sha256: Digest

    @property
    def path(self) -> str:
        return f"services/{self.code}.yaml"


class WasmDocumentSettings(ManifestModel):
    media_type: str = Field(pattern=r"^application/(?:vnd\.|x-)[a-z0-9][a-z0-9.+-]{0,100}$")
    source_extension: str = Field(pattern=r"^\.[a-z0-9][a-z0-9-]{0,30}$")
    max_input_bytes: int = Field(ge=1, le=1024 * 1024)
    max_text_bytes: int = Field(ge=1, le=1024 * 1024)


class DocumentContribution(ManifestModel):
    family: Literal["document_format"]
    code: PluginCode
    label: LocalizedText
    contract_version: Literal[1, 2]
    version: int = Field(ge=1, le=99999)
    sha256: Digest
    frontend_sha256: Digest
    wasm: WasmDocumentSettings | None = Field(default=None, exclude_if=lambda value: value is None)
    initial_sha256: Digest | None = Field(default=None, exclude_if=lambda value: value is None)

    @property
    def path(self) -> str:
        extension = "wasm" if self.wasm is not None else "json" if self.contract_version == 2 else "py"
        return f"backend/{self.code}.{extension}"

    @property
    def frontend_path(self) -> str:
        return f"frontend/{self.code}.mjs"

    @property
    def initial_path(self) -> str:
        return f"backend/{self.code}.bin"


class ProviderContribution(ManifestModel):
    family: Literal["llm_provider"]
    code: PluginCode
    label: LocalizedText
    contract_version: Literal[1, 2]
    sha256: Digest

    @property
    def path(self) -> str:
        extension = "json" if self.contract_version == 2 else "py"
        return f"backend/{self.code}.{extension}"


class WasmPreviewSettings(ManifestModel):
    source_extension: str = Field(pattern=r"^\.[a-z0-9][a-z0-9-]{0,30}$")
    max_input_bytes: int = Field(ge=1, le=1024 * 1024)
    max_output_bytes: int = Field(ge=1, le=1024 * 1024)


class ConverterContribution(ManifestModel):
    family: Literal["preview_converter"]
    code: PluginCode
    label: LocalizedText
    contract_version: Literal[1, 2]
    sha256: Digest
    wasm: WasmPreviewSettings | None = Field(default=None, exclude_if=lambda value: value is None)

    @property
    def path(self) -> str:
        extension = "wasm" if self.contract_version == 2 else "py"
        return f"backend/{self.code}.{extension}"


class TemplateContribution(ManifestModel):
    family: Literal["data_template"]
    code: PluginCode
    label: LocalizedText
    contract_version: Literal[1]
    sha256: Digest

    @property
    def path(self) -> str:
        return f"data/{self.code}.json"


class FileShareProtocolContribution(ManifestModel):
    family: Literal["file_share_protocol"]
    code: PluginCode
    label: LocalizedText
    contract_version: Literal[1, 2]
    sha256: Digest

    @property
    def path(self) -> str:
        extension = "json" if self.contract_version == 2 else "py"
        return f"backend/{self.code}.{extension}"


Contribution = Annotated[
    PresetContribution | DocumentContribution | ProviderContribution | ConverterContribution | TemplateContribution | FileShareProtocolContribution,
    Field(discriminator="family"),
]
PythonRequirement = Annotated[str, StringConstraints(max_length=128, pattern=r"^[a-zA-Z0-9][a-zA-Z0-9_.-]*==[a-zA-Z0-9][a-zA-Z0-9_.+!-]*$")]


class RuntimeRequirement(ManifestModel):
    code: PluginCode
    image: str = Field(max_length=255, pattern=r"^[a-z0-9][a-z0-9.:/_-]*@sha256:[a-f0-9]{64}$")


class Manifest(ManifestModel):
    """HTTP and registry view of a signed manifest admitted by the Rust runtime."""

    format_version: Literal[1, 2, 3]
    code: PluginCode
    label: LocalizedText
    description: LocalizedText
    version: Version
    minimum_galaris_version: Version
    maximum_galaris_version_exclusive: Version
    contributions: list[Contribution] = Field(min_length=1, max_length=16)
    python_requirements: list[PythonRequirement] = Field(default_factory=list, max_length=20)
    runtime_requirements: list[RuntimeRequirement] = Field(default_factory=lambda: list[RuntimeRequirement](), max_length=8)

    @property
    def publisher(self) -> str:
        return self.code.split(".", 1)[0]

    @property
    def executable(self) -> bool:
        return any(isinstance(item, (DocumentContribution, ProviderContribution, ConverterContribution, FileShareProtocolContribution))
                   for item in self.contributions)

    @property
    def legacy_executable(self) -> bool:
        return self.format_version == 2 and self.executable


class Preview(BaseModel):
    manifest: Manifest
    digest: Digest
    signer: Digest
    compatibility: Compatibility
    host_version: str
    host_identity: Digest
    can_force: bool


class Release(Preview):
    installed: bool
    selected: bool
    active: bool
    forced: bool


class SampleContribution(ManifestModel):
    family: Literal["service_preset", "document_format"]
    code: str
    label: LocalizedText
    contract_version: int


class SampleManifest(ManifestModel):
    # A checkout sample describes its source, without claiming a signed release.
    model_config = ConfigDict(extra="ignore")
    code: PluginCode
    label: LocalizedText
    description: LocalizedText
    version: Version
    contributions: list[SampleContribution]


class SampleRelease(BaseModel):
    source: Literal["development_sample"] = "development_sample"
    manifest: SampleManifest
    active: bool = True
    target: Literal["documents", "rest", "mcp"]
    endpoint: str | None = None


InventoryEntry = Release | SampleRelease

class HostConfirmation(BaseModel):
    host_identity: Digest


class SampleConfirmation(BaseModel):
    source: Literal["development_sample"]


class PluginEventRead(BaseModel):
    version: Version
    operation: Operation
    occurred_at: datetime
    forced: bool


class PluginDetail(BaseModel):
    code: PluginCode
    releases: list[InventoryEntry]
    events: list[PluginEventRead]
