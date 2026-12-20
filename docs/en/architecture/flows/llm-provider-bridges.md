<p align="right"><a href="../../../fr/architecture/flows/llm-provider-bridges.md">Français</a> · <strong>English</strong></p>

# AI Provider Bridges

`app.llm` is the common language for AI resources. It exposes connections detached from the ORM
model and service-specific facades. External products live in `bridge.*`.

```text
API / agents / messaging / memory
                  │
                  ▼
             app.llm
  catalog + contracts + registries
  generic OpenAI-compatible protocols
                  │
        resolution by catalog_code
                  ▼
 bridge.<provider>          bridge.models_dev
 endpoints, auth, payloads  public metadata
```

## Available Facades

| `app.llm` contract | Bridge responsibility |
|---|---|
| `ResourceDiscovery` | List models, voices, or other resources |
| `ModelManagement` | Install or remove a managed model |
| `ModelMetadata` | Enrich provider-specific metadata |
| `EmbeddingProvider` | Adapt native vectors before shared validation; retain OpenAI as the default protocol |
| `TranscriptionProvider` | Adapt batch STT |
| `RealtimeTranscriptionProvider` | Open a PCM STT session |
| `SpeechProvider` | Produce an MP3 or a PCM stream |
| `ProviderAuthentication` | Perform external authentication |
| `ProviderChatTransport` | Adapt chat requests, responses, and SSE |
| `OpenAIProtocolAdapter` | Normalize the common protocol URL |
| `RequestParameterPolicy` | Declare accepted parameters and combinations per model and protocol |

Implementations receive an immutable `ProviderConnection`. They receive neither a SQLx
transaction nor access to tables, except when an authentication integration explicitly owns the
persistence of its tokens.

The proxy applies the parameter policy after model and effort resolution, before sending
Chat or Responses requests. See the [audited matrix](../../dev/provider-parameters.md)
for compatibility rules and validation.

## Generated image dimensions

The profile selects the model. For `image_generate`, model authors supply sizing rules
through the `SizeResolver` contract in `back/app/image/dimensions.rs`. To add a family,
define its name matching and native sizes in the author's bridge. For a new author, register
the rule in `IMAGE_SIZE_RESOLVERS` in `back/modules.rs`. The transport bridge sends either
explicit pixels or an aspect ratio and resolution tier. Name matching preserves the exact
model identifier sent to the provider.

OpenRouter reuses the direct providers' rules. When there is no local rule, it can read
the model's supported sizes through the configured connection after call admission.
It combines parameters advertised by the same endpoint. The tool reports the dimensions
of the returned file. See [decision 0071](../../../../_bmad-output/decisions/0071-image-generation-failures.md).

## Hugging Face specialist services

Hugging Face keeps `/v1/models` for chat and vision. Specialist catalogs use the work-based
Hub API and live inference providers: embeddings and transcription through HF Inference
or DeepInfra, MP3 speech through DeepInfra, images through HF Inference. Download-only
models and unimplemented protocols remain excluded. Routed requests use the existing HF
token without a separate DeepInfra account. Embeddings retain shared validation and index
identities, including through the profile API. See [decision 0290](../../../../_bmad-output/decisions/0290-native-provider-embeddings.md).

## Add a Provider

For the installed server, use `back/bridge/`, `back/app/llm/`
and the `back/modules.rs` registry.

1. Create `back/bridge/<code>/mod.rs`.
2. Declare the immutable `ProviderProfile`: identity, key acquisition, capabilities, and
   non-secret configuration fields.
3. Implement one or more existing facades in the bridge.
4. Register the profile, services and text parameter policy when the package is loaded.
5. Add `bridge.<code>` to `back/modules.rs`.
6. If the provider adds a custom connection type to the interface, contribute a
   `front/bridge/<code>/llmProvider.ts` file.
7. Test the bridge contract and run `make typecheck`, `make architecture-check`, and the
   relevant tests.

The generic OpenAI-compatible protocol must not be copied into each bridge. A bridge only replaces
the product differences: authentication, URL, headers, payloads, discovery, or streaming.
