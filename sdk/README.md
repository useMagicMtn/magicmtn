# MagicMtn provider SDK

The Rust provider SDK defines five backend interfaces for connecting sandbox compute, model inference, inference deployments, image registries, and web search to MagicMtn. Implement the interfaces your provider supports in the [`magicmtn-sdk`](rust/magicmtn-sdk) crate. A provider can implement multiple interfaces.

Start with the [standalone provider example](examples/minimal-provider/README.md). Copy it into your own project directory to build and test against a pinned SDK revision.

Web search requests include a natural-language `query`, result limit, and domain filters. Optional `search_queries` supply short keyword hints for backends that separate retrieval queries from a research objective. `SearchRequest::new` leaves these hints empty, and empty hints are omitted from serialized requests. Use the constructor when building requests, then set the fields you need.

| Interface                    | Responsibility                      | Definition                                                                 |
| ---------------------------- | ----------------------------------- | -------------------------------------------------------------------------- |
| `SandboxBackend`             | Create and operate sandboxes        | [`lib.rs`](rust/magicmtn-sdk/src/lib.rs)                                   |
| `InferenceBackend`           | Invoke local or hosted models       | [`inference.rs`](rust/magicmtn-sdk/src/inference.rs)                       |
| `InferenceDeploymentBackend` | Manage inference serving resources  | [`inference_deployment.rs`](rust/magicmtn-sdk/src/inference_deployment.rs) |
| `ImageRegistryBackend`       | Store and retrieve container images | [`image_registry.rs`](rust/magicmtn-sdk/src/image_registry.rs)             |
| `SearchEngineBackend`        | Search the web for ranked sources   | [`search_engine.rs`](rust/magicmtn-sdk/src/search_engine.rs)               |

## Report actionable failures

Return [`ProviderFailure`](rust/magicmtn-sdk/src/plugin.rs) with a safe message, stable reason, corrective action, and optional upstream status, retry delay, and context. Exclude credentials, prompts, response bodies, and raw exception text.

Set `package.metadata.magicmtn.protocol-version` to `4` for credentialed providers or `5` for credential-free providers, and use a host supporting that version. The framework preserves the legacy error format for v1/v2 sessions.
