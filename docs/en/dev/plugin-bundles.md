<p align="right"><a href="../../fr/dev/plugin-bundles.md">Français</a> · <strong>English</strong></p>

# Plugin bundles

Manifest version `1` supports [Service presets](service-catalog.md).
A release may contain multiple presets. Selecting a release publishes them in the local
catalogue in one transaction. Saving a preset in the Service editor creates an independent
copy. Existing Services, connections and authorizations follow their ordinary workflows.
The [authoring guide](plugin-authoring.md) includes the reference sources and signing commands.
The [Plugin API](plugin-api.md) documents the preview, installation and activation routes.

## Prepare an archive

The ZIP contains a UTF-8 `manifest.json`, its binary Ed25519 signature `manifest.sig`,
and a standalone `services/<code>.yaml` file for each contribution. Sign the exact
manifest bytes with the publisher's private key. Record the SHA-256 of each preset's
exact bytes in its manifest entry.

The manifest contains the following fields.

| Field | Value |
|---|---|
| `format_version` | `1` |
| `code` | Stable publisher-qualified code, such as `example.studio` |
| `version` | Stable `MAJOR.MINOR.PATCH` version |
| `label`, `description` | Objects with `en` and `fr` text |
| `minimum_galaris_version`, `maximum_galaris_version_exclusive` | Inclusive lower and exclusive upper bounds |
| `contributions` | For each preset, `family: service_preset`, its `code`, bilingual `label`, `contract_version: 1` and hexadecimal `sha256` |

Each YAML preset follows the Service catalogue contract, including its `catalog`
metadata and at least one available protocol. Its code must match the contribution.
Galaris adds provenance to the published preset. The limits are 2 MiB compressed,
4 MiB expanded and 16 presets. The Rust backend verifies the archive structure,
manifest signature, contribution contracts, and file digests. Files are read in
memory. Rust validates data template JSON. The Service reader decodes signed YAML
presets, rejects aliases and duplicate keys, and checks portability.
`ServiceCreate` validates the decoded data.

Configure `PLUGIN_TRUSTED_PUBLISHERS` in the backend environment. The JSON value maps
each plugin code's first segment to a raw 32-byte Ed25519 public key encoded in hex.
The private key stays with the publisher. An empty map disables imports. Removing a
key withdraws its contributions from the catalogue at the next start.

## Install and verify

1. Select the archive and review its capabilities, signing key fingerprint and compatibility.
2. Install the inactive release and activate it. In **Configure → Services & connections**,
   open **New service**, find the preset and select **Configure a copy**. Adjust the
   settings and save the Service.
3. In **Plugins**, deactivate the release and confirm uninstallation. The catalogue
   withdraws the preset and the saved Service remains usable.

On a branch outside the declared host range, forcing is available only when
`APP_ENV=dev`. The exception is bound to the archive and the image revision.
Rebuild the image when switching branches to expose the new revision. An image
without a known revision accepts this exception for the lifetime of the current
process. The installer always verifies integrity, publisher trust and preset contracts.

## Add executable contributions

Use `format_version: 3` for executable contributions. The contribution family
determines the file paths and digests.

| Family | Files and contract |
|---|---|
| `document_format` | Contract 2. A Rust codec declaration or WebAssembly module and its signed starting source, plus `frontend/<code>.mjs`. |
| `llm_provider` | Contract 2. A Chat Completions profile in `backend/<code>.json`. |
| `preview_converter` | Contract 2. A WebAssembly module in `backend/<code>.wasm`. |
| `file_share_protocol` | Contract 2. An HTTP catalogue declaration in `backend/<code>.json`. |
| `data_template` | Contract 1. `data/<code>.json` and `sha256`. The imported copy owns its permissions and revisions. |

Executable contribution codes are the plugin code or a dot-qualified child. The
JSON list in `PLUGIN_EXECUTABLE_PUBLISHERS` identifies publishers the operator trusts
to run code in the Galaris server and browser. Loading follows signature verification
and explicit activation.

After upgrading, the registry deselects format 2 releases that used the Python execution
contract and records a deactivation event. The API reports `legacy_executable` and
rejects installation and activation. Existing archives and their event history are
available in the registry. Publish a new format 3 release to re-enable a contribution.
Declarative presets and data templates remain supported by their existing formats.

The browser module for a document format exports `createFormat(host)`
and returns `editor`, `snapshot` and optional `preview` and `embed`. `host` supplies `vue`,
`useI18n`, `solaire`, `saveBlobAsResource` and the `QBanner`, `QBtn`, `QBtnToggle`,
`QSpace`, and `QSpinner` components under `host.quasar`. The editor receives
`DocumentContentSource`. The browser module is public while active.
The [frontend facade](../../../front/app/document/pluginHost.ts) lists the Vue functions
the host provides on demand.

Plugins that use the shared toolbar get the component from `host.DocumentToolbar`.
Declare a minimum Galaris version that provides it and verify that the editor opens on
that version. [Toolbar contract](document-formats.md)

To let another document show the format in Embed mode, declare `embed` in the codec's
surfaces and return the `embed` component from `createFormat(host)`. It receives the authorized
read-only source. An editor can compose its own references with `host.DocumentLink`,
`host.DocumentCard` and `host.DocumentEmbed`. [Reference contract](document-references.md)

The Rust registry stores the selection and its audit events in the same PostgreSQL
transaction. The API publishes prepared contributions after commit confirmation.
The Process worker reads the selection at startup and reconciles it every two
seconds under the same lock.
It withdraws obsolete contributions before preparing replacements. Operations
already in progress can finish.

Before selecting a release, Chromium loads each self-contained module in a fresh
context with no application access or network requests and checks the `createFormat`
export. An import failure preserves the previous selection and records an event.
Calling `createFormat(host)`, mounting the editor and exercising interactions still
require qualification in the assembled frontend. Diagnostics in `/data/update-diagnostics`
retain the stage, release version and redacted cause of loading and installation failures.
At startup, the API checks selected archives before accepting
requests. Deactivation withdraws contributions and browser modules. The original
documents, their revisions and local configurations are preserved.

## Rust preview converters

Manifest `format_version: 3` accepts Service presets, data templates, document
formats, LLM providers, file-sharing protocols, and `preview_converter`
contributions using `contract_version: 2`. A signed converter
archive contains `backend/<code>.wasm`. Its signed `wasm` declaration specifies
a lowercase `source_extension` including the leading dot, plus
`max_input_bytes` and `max_output_bytes` between 1 byte and 1 MiB.
The publisher requires executable trust.

The module exports a linear memory named `memory` and two WebAssembly functions.

| Export | Contract |
|---|---|
| `galaris_allocate(capacity: i32) -> i32` | Returns the address of a writable buffer of the requested capacity. A negative value refuses the allocation. |
| `galaris_preview(pointer: i32, length: i32, capacity: i32) -> i32` | Receives the source bytes at the start of the buffer. Writes UTF-8 text into that buffer and returns the output length. A negative value rejects the input. |

The backend requests the greater of the input length and the declared output
limit as buffer capacity. It checks the exports during activation and uses a
fresh instance for each preview. The module declares no start function, host
imports, Python requirements, or external runtime dependencies. The interpreter
limits linear memory to 16 MiB and execution to 20 million fuel units.
Documents passes authorized source bytes, serves the result as `text/plain`,
and preserves the attachment. An invalid module leaves the active release in
place.

## LLM providers validated by Rust

With manifest version 3, an `llm_provider` contribution with `contract_version: 2`
declares the signed file `backend/<code>.json`. **Sample AI Provider** in
`plugins/sample/provider/` uses the contract’s three fields.

| Field | Values |
|---|---|
| `base_url` | Provider HTTPS URL or HTTP on `127.0.0.1` or `[::1]`, without credentials, query parameters, or a fragment. |
| `auth_type` | `api_key` for a required key or `optional_api_key` for an optional key. |
| `protocol` | `chat_completions`. |

The publisher requires executable trust. Rust validates the profile during
activation. The administrator configures the key and models through the
provider catalogue. The gateway makes Chat Completions requests through the
Rust HTTP client and decodes raw Chat streams in Rust. Calls retain the
existing usage receipts and access checks. Deactivation withdraws the
contributed catalogue profile and preserves the configured connection and models.

## Rust file-sharing protocols

A version 3 `file_share_protocol` contribution with `contract_version: 2`
declares `backend/<code>.json`. Its signed definition uses
`"protocol": "http_files"` and a `files` array of 1–256 relative paths. Each
path has at most 32 segments and 512 UTF-8 bytes. The runtime validates
the catalogue at activation and derives its directory tree from those paths.
Files are read-only and can be listed with pagination, inspected, or downloaded by canonical URI.

The Service configures the HTTP or HTTPS root and maps the transport's `token`
to a Connection parameter. The agent accesses that Service through its active
Connection. The runtime checks the bearer token against the first file in a
collection with `HEAD` before listing it. It uses `HEAD` for file metadata
and streams `GET` bodies under the caller’s limit, capped at 512 MiB. Requests
use identity encoding and refuse redirects. An interruption or limit breach
removes the partial materialization. Executable publisher trust is required.
Deactivation withdraws the protocol and preserves the Service and its Connections.

## Document formats with a Rust codec

A version 3 `document_format` contribution with `contract_version: 2`
signs the browser module `frontend/<code>.mjs` in `frontend_sha256`. To use
the built-in codec, sign the selector `backend/<code>.json` in `sha256`.
The selector `{"codec":"png"}` uses the Documents codec to create a transparent
initial canvas, validate a single frame up to 2048 pixels per side and 8 MiB, and compare the visible
pixels of two revisions. The `version` field identifies the document format
version. The publisher requires executable trust.

The browser module exports `createFormat(host)` and is qualified on activation.
Documents owns access control, immutable revisions, and the expected revision
check. Authorized readers can download the source and its revisions after
the plugin is withdrawn.

### An editor’s WebAssembly codec

To supply a custom codec, sign `backend/<code>.wasm` in `sha256` and the
non-empty starter source `backend/<code>.bin` in `initial_sha256`.
The `wasm` block declares an `application/vnd.*` or `application/x-*` MIME type,
a lowercase `source_extension` including the leading dot, and
`max_input_bytes` and `max_text_bytes` limits between 1 byte and 1 MiB.
Each ZIP member, including the starter source, is capped at 512 KiB.

The codec exposes the `memory` export and `galaris_allocate` allocator defined
in the preview contract, along with these two functions.

| Export | Contract |
|---|---|
| `galaris_validate(pointer: i32, length: i32) -> i32` | Receives the source bytes and returns zero if valid. Any other value rejects the source. |
| `galaris_extract(pointer: i32, length: i32, capacity: i32) -> i32` | Writes UTF-8 text without a NUL character at the start of the buffer and returns its byte length. A negative value rejects the extraction. |

The runtime checks and allocates the greater of the input length and the
requested output capacity. It restores the original source bytes before
extraction. Each call runs in a fresh instance with no host imports or start
function, with 16 MiB of linear memory and 20 million fuel units. During
activation the module validates and extracts the signed starter source before
publication. The extracted text feeds search for the current revision. Invalid
input or extraction outside those limits rejects the pending save.

## Populate the catalogue

Place approved signed ZIPs in `PLUGIN_CATALOG_DIRECTORY`, which defaults to
`/data/plugins/catalog`. **Administer → Plugins → Catalogue** lists those releases
and uses the manual import's signed preview before installing an inactive release.
The operator manages this mirror.

### Curated remote catalogue

Set `PLUGIN_CATALOG_REMOTE_URL` to an operator-managed HTTPS directory and configure the
hexadecimal Ed25519 public key with `PLUGIN_CATALOG_REMOTE_PUBLIC_KEY`. The directory serves
`index.json`, `index.sig`, and `archives/<sha256>.zip`. The index has `format_version: 1`,
a strictly increasing integer `sequence`, UTC `issued_at` and `expires_at` with a lifetime
of up to seven days, `releases` with `manifest`, `digest`, and `signer` from the inspected
approved ZIPs, and `revoked`, the cumulative list of withdrawn digests. Sign the index bytes
with a key separate from the publisher keys. The Rust runtime downloads over HTTPS and
verifies the signature and release manifests before accepting an index. It rejects
redirects, compressed responses, and responses outside the time or size limits.

```bash
python -m plugins.sample.package sign-index catalogue.pem index.json index.sig
```

Publish the digest-addressed archives first and then the new index and signature. The Rust
runtime writes the last accepted index atomically on the catalogue volume. An older sequence
or a removed revocation cannot replace it. The cache stays usable until expiry. Downloads recheck the index, digest,
and publisher signature. The API checks for catalogue revocations every minute and
deactivates affected releases. The registry retains the block by digest after index
expiry, a catalogue outage or uninstallation. A revoked digest can no longer be
imported manually or reactivated. Documents, revisions, local Services and Connections
retain their data.

### Stage a declarative publication

The publisher uses the keys in `PLUGIN_TRUSTED_PUBLISHERS` to verify ZIPs.
For each `<name>.zip`, supply `<name>.qualification.json` and its binary Ed25519
signature `<name>.qualification.sig` from an authority separate from the publisher
and catalogue. The attestation has `format_version: 1`, `digest` (ZIP SHA-256),
`source_repository` (HTTPS), `source_commit` (Git hash), `report_digest` (SHA-256
of the report retained by the qualifier), and `checks` containing
`bundle`, `compatibility`, `permissions`, `localization`, and `lifecycle`.

```bash
python -m app.plugin.publication ./candidates ./next-catalogue \
  --catalogue-key catalogue.pem --qualification-key qualification-public.hex \
  --previous ./current-catalogue --revoke "$revoked_digest"
```

Omit `--previous` and `--revoke` for a first publication. The Rust runtime prepares the
directory, verifies the attestations, signs the index, advances the sequence and
retains previous revocations. The runtime validates JSON templates and passes
decoded Service presets to `ServiceCreate`. Choose an unused destination. The runtime publishes the directory
atomically with its digest-addressed archives and attestations. The operator publishes
`index.json`, `index.sig`, and `archives/` after review. Executable contributions
use the channel for publishers explicitly approved by the operator. Third-party
isolation and official hosting remain in the
[plugin plan](../../../project/plans/infrastructure-plugins-galaris.md).
