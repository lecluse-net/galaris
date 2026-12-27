<p align="right"><a href="../../fr/dev/plugin-bundles.md">Français</a> · <strong>English</strong></p>

# Plugin bundles

A signed archive can combine the six families in the
contribution contracts below. For [Service presets](service-catalog.md),
activation publishes the presets in the local catalogue in one transaction.
Saving a preset creates an independent copy.
The [authoring guide](plugin-authoring.md) includes the reference sources and signing commands.
The [Plugin API](plugin-api.md) documents the preview, installation and activation routes.

## Prepare an archive

The ZIP contains a UTF-8 `manifest.json`, its binary Ed25519 signature `manifest.sig`
and the declared files. Sign the exact manifest bytes after computing the SHA-256
of each file. The server reads archives without extraction. It verifies the sizes recorded in
the ZIP and the digest of every declared file.

The manifest contains the following fields.

| Field | Value |
|---|---|
| `format_version` | `1`. Legacy version `2` archives remain readable for YAML presets and JSON templates without runtime dependencies. |
| `code` | Stable publisher-qualified code, such as `example.studio` |
| `version` | Stable `MAJOR.MINOR.PATCH` version |
| `label`, `description` | Objects with `en` and `fr` text |
| `minimum_galaris_version`, `maximum_galaris_version_exclusive` | Inclusive lower and exclusive upper bounds |
| `contributions` | One or more entries with distinct codes, each with `family`, `code`, bilingual `label`, `contract_version: 1`, hexadecimal `sha256` and family-specific fields |

Each YAML Service preset follows the catalogue contract, including its `catalog`
metadata and at least one available protocol. Its code must match the contribution.
Galaris adds provenance to the published preset.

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

## Contribution contracts

Use `format_version: 1` for all six families, including mixed releases. Each entry
declares its code, bilingual label, `contract_version: 1` and the SHA-256 of the primary file.
Except for Service presets, use the plugin code itself or append a dot-separated suffix.

| Family | File and behavior |
|---|---|
| `service_preset` | `services/<code>.yaml` supplies a Service preset. |
| `data_template` | `data/<code>.json` contains data to import. |
| `document_format` | `backend/<code>.json` contains `{"codec":"png"}`. Declare the format version and `frontend_sha256` for `frontend/<code>.mjs`. |
| `llm_provider` | `backend/<code>.json` declares `base_url`, `auth_type` (`api_key` or `optional_api_key`), `protocol: "chat_completions"` and optional `aliases`. |
| `preview_converter` | `backend/<code>.json` can declare `{"converter":"utf8","extension":".sample-note"}`. UTF-8 notes are checked through the last byte and served as plain text. |
| `file_share_protocol` | `backend/<code>.json` can declare `{"transport":"http_bearer","names":["note.txt"]}`. The protocol reads the declared files at the root using HEAD and GET without redirects. |

For the last four families also authorize the publisher in the JSON list
`PLUGIN_EXECUTABLE_PUBLISHERS`. Rust validates declarations. The browser imports the active
public module exporting `createFormat(host)` and runs it in the application origin.
Only authorize trusted publishers. Signatures establish provenance without verifying
browser behavior.

Documents retains PNG files and revisions after removal. The codec verifies frames row by row.
The instance quota applies to the original file. File sharing uses the
Service HTTPS endpoint and a secret Connection parameter mapped to `token`. The development
fixture also accepts HTTP on 127.0.0.1.

## Populate the catalogue

Place approved signed ZIPs in `PLUGIN_CATALOG_DIRECTORY`, which defaults to
`/data/plugins/catalog`. **Administer → Plugins → Catalogue** lists those releases
and uses the manual import's signed preview before installing an inactive release.
The operator manages this mirror.

### Curated remote catalogue

Set `PLUGIN_CATALOG_REMOTE_URL` to an operator-managed HTTPS directory and configure the
hexadecimal Ed25519 public key with `PLUGIN_CATALOG_REMOTE_PUBLIC_KEY`. The directory serves
`index.json`, `index.sig`, and `archives/<sha256>.zip`. The index has `format_version: 1`,
a strictly increasing integer `sequence`, UTC `issued_at` and `expires_at`,
`releases` with `manifest`, `digest`, and `signer` from the inspected
approved ZIPs, and `revoked`, the cumulative list of withdrawn digests. Sign the index bytes
with a key separate from the publisher keys.

```bash
python -m plugins.sample.package sign-index catalogue.pem index.json index.sig
```

Publish the digest-addressed archives first and then the new index and signature. Galaris keeps
the last accepted index on the catalogue volume. An older sequence or a removed revocation
cannot replace it. The cache stays usable until expiry. Downloads recheck the index, digest,
and publisher signature. The API checks for catalogue revocations every minute and
deactivates affected releases. The registry retains the block by digest after index
expiry, a catalogue outage or uninstallation. A revoked digest can no longer be
imported manually or reactivated. Documents, revisions, local Services and Connections
retain their data.
