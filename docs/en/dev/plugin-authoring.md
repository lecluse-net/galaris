<p align="right"><a href="../../fr/dev/plugin-authoring.md">Français</a> · <strong>English</strong></p>

# Build a Galaris plugin

Use the public contract of the domain that owns the operation. A preset for an
existing HTTP or MCP Service contains a definition and connection parameter
bindings. A document format selects a codec and supplies renderers, while Documents
owns permissions, publication, revisions and the library. The
[plugin plan](../../../_bmad-output/backlog/story-infrastructure-plugins-galaris.md) tracks
the other extension families.

The [bundle contract](plugin-bundles.md) defines what the loader accepts. The
[Plugin API](plugin-api.md) documents previewing, installing and activating signed releases.

## Working reference samples

In `APP_ENV=dev`, **Administer → Plugins** shows the three checkout samples.
Each card has an **Activation** switch that controls publication of the format
or Service preset. The instance retains the switch state.
For Drawing, create a **Drawing (Sample)** document in Documents. For REST and MCP,
create a Service from the matching preset, which prefills the demo URL.
The REST connection uses the token `sample-token`. The REST `GET /status` endpoint
and the MCP `sample_value` function return `sample-ok`.

To exercise installation and removal in the registry, use the signed ZIPs below.
A registry-managed release takes precedence over the checkout sample with the same
code, including after removal.

| Sample | Source | How it runs |
|---|---|---|
| **Sample REST** | `plugins/sample/rest/` | Signed Service preset using `rest.api`. The connection owns the endpoint and bearer token. |
| **Sample MCP** | `plugins/sample/mcp/` | Signed Service preset using `http.mcp`. The connection owns the MCP endpoint. |
| **Drawing (Sample)** | `plugins/sample/drawing/` | Native development contribution. Select **Drawing (Sample)** when creating a Document. |
| **Drawing (ZIP)** | `plugins/sample/drawing/` | Signed archive. Create the **Drawing (ZIP)** format after activation. |
| **Sample AI Provider** | `plugins/sample/provider/` | Signed archive. Configure the OpenAI-compatible profile in development using `sample-token`. |
| **Sample Preview Converter** | `plugins/sample/preview/` | Signed archive. Request a preview of a UTF-8 `.sample-note` attachment after activation. |
| **Sample Data** | `plugins/sample/data/` | Signed JSON template. Download it from the card and import it into Documents. |
| **Sample File Sharing** | `plugins/sample/file_share/` | Protocol and Service preset in one ZIP. In dev, activate, create a Service from the preset, then set `sample-token` on its Connection. Test the agent’s Connection and open `sample-storage://note.txt` in the file browser. |

## Build and sign

The standalone packager `plugins/sample/package.py` uses Python and `cryptography`
in the publisher’s signing environment. For Drawing, first compile the Vue module with
`node plugins/sample/drawing/build.mjs DIRECTORY` inside the development frontend container,
then sign the resulting directory. Sign other sample directories directly.

```bash
python -m plugins.sample.package init-key publisher.pem
python -m plugins.sample.package public-key publisher.pem
python -m plugins.sample.package build publisher.pem plugins/sample/rest sample-rest.zip
```

Keep the private key in the signing environment. Configure the public key for the
`sample` prefix in `PLUGIN_TRUSTED_PUBLISHERS`. Check [contribution contracts](plugin-bundles.md)
for additional permissions and format limits.

## Examples to adapt

### Distribute a data template

Put this `manifest.json` in the staging directory. Adjust the range to the Galaris version
you qualify. The packager computes `sha256` before signing the manifest.

```json
{
  "format_version": 1,
  "code": "example.inventory",
  "version": "1.0.0",
  "label": {"fr": "Inventaire de démonstration", "en": "Demo inventory"},
  "description": {"fr": "Modèle JSON importable.", "en": "Importable JSON template."},
  "minimum_galaris_version": "0.3.2",
  "maximum_galaris_version_exclusive": "1.0.0",
  "contributions": [{
    "family": "data_template",
    "code": "example.inventory",
    "label": {"fr": "Inventaire", "en": "Inventory"},
    "contract_version": 1
  }]
}
```

In the same directory, create `data/example.inventory.json`.

```json
[
  {"sku": "DEMO-001", "quantity": 3, "available": true},
  {"sku": "DEMO-002", "quantity": 0, "available": false}
]
```

Build the ZIP with the `example` publisher key using the signing command above. After activation,
download the template from its card or through the API. Import the JSON using
**Documents → New document from…**. Change a quantity in the copy and verify that another download
of the template retains the original quantities.

### Connect a REST or MCP Service

For REST, create a directory with this `manifest.json`. The `service_preset` contribution
uses the code of the YAML preset.

```json
{
  "format_version": 1,
  "code": "example.stock",
  "version": "1.0.0",
  "label": {"fr": "Stock", "en": "Stock"},
  "description": {"fr": "Connecteur REST.", "en": "REST connector."},
  "minimum_galaris_version": "0.3.2",
  "maximum_galaris_version_exclusive": "1.0.0",
  "contributions": [{
    "family": "service_preset",
    "code": "example-stock",
    "label": {"fr": "Service Stock", "en": "Stock service"},
    "contract_version": 1
  }]
}
```

Create `services/example-stock.yaml` with the same contribution code.

```yaml
code: example-stock
label: Example Stock
catalog:
  format_version: 1
  version: 1.0.0
  summary:
    en: Read stock from a configured connection.
    fr: Lire le stock via une connexion configurée.
capabilities:
  - rest.api
rest_config:
  base_url: ${connection:url}
  auth:
    type: bearer
    param: token
connection_schema:
  params:
    url: {type: string, label: URL, required: true}
    token: {type: password, label: Token, required: true}
```

Configure a copy of the Service after activation. Set a synthetic server URL and token on its
Connection. Use a known read-only route such as `GET /status`.
For MCP, use the same manifest structure with a new identity such as `example.inventory-tools`
and a contribution code of `example-inventory-tools`. Put this preset in
`services/example-inventory-tools.yaml`.

```yaml
code: example-inventory-tools
label: Example Inventory Tools
catalog:
  format_version: 1
  version: 1.0.0
  summary:
    en: Connect to an inventory MCP server.
    fr: Connecter un serveur MCP d’inventaire.
capabilities:
  - http.mcp
mcp_config:
  type: http
  auth:
    type: none
    url_param: url
connection_schema:
  params:
    url: {type: string, label: URL, required: true}
```

Set the synthetic server's Streamable HTTP MCP endpoint in the Connection. Verify tool
discovery and call a read-only function on the fixture. If the target requires authentication,
choose a mode described in the [Services catalogue](service-catalog.md).

In `APP_ENV=dev`, use `http://127.0.0.1:8000/api/plugin-samples/mcp/` from the backend.
Assign an active Connection to the agent. Verify that `tools/list` advertises
`sample_value` with `readOnlyHint: true`, then call it without arguments using
`tools/call`. The first item in `content` should contain the text `sample-ok`.

## Agent authoring workflow

Use the `galaris-plugin-author` and `galaris-plugin-qualification` skills in
`.agents/skills`. Select the relevant contract, keep fixtures synthetic, verify
permission denials, retry and removal, and report the evidence for the exact
bundle and capabilities. Codec results, API integration and browser journeys
provide different evidence.

The bundled Galaris assistant receives the `galaris-plugin-development` system skill by default.
It loads the skill on demand. Assign it to another agent through **Configure → Skills → Authorizations**.
The skill can read these guides through authorized documentation functions. Building and qualifying
a ZIP also requires a workspace, suitable tools and access to source or examples. The private key
stays in the publisher's signing environment. See the [Skills guide](../user/skills.md) for access
and assignment permissions.

```bash
make tests ARGS=plugin
make tests-front-components ARGS='document-formats.spec.mjs plugins.spec.mjs --project chromium'
make tests-e2e ARGS='plugin-release-lifecycle.spec.mjs --project chromium'
make typecheck
make docs-prepare
```
