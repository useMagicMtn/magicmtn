//! Protocol v1: newline-delimited JSON RPC over a persistent process. Stdout is reserved
//! for the response; stderr is diagnostic and must never contain secrets.
pub mod rpc;

use crate::{
    ExecResult, InferenceDeployment, InferenceDeploymentRef, InferenceDeploymentSpec,
    InferenceRequest, InferenceResponse, ProviderSandbox, ScpDirection, SearchRequest,
    SearchResponse,
};
use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;
pub const CREDENTIAL_PROTOCOL_VERSION: u32 = 2;
/// Credentialed RPC with bounded, provider-sanitized structured failure frames.
/// Older hosts reject this package version before starting a workload.
pub const DIAGNOSTIC_PROTOCOL_VERSION: u32 = 4;

/// Credential-free RPC with bounded, provider-sanitized structured failures.
pub const LOCAL_DIAGNOSTIC_PROTOCOL_VERSION: u32 = 5;

pub fn is_diagnostic_protocol(version: u32) -> bool {
    matches!(
        version,
        DIAGNOSTIC_PROTOCOL_VERSION | LOCAL_DIAGNOSTIC_PROTOCOL_VERSION
    )
}

pub fn is_credential_protocol(version: u32) -> bool {
    matches!(
        version,
        CREDENTIAL_PROTOCOL_VERSION | DIAGNOSTIC_PROTOCOL_VERSION
    )
}
pub const MANIFEST_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxOperation {
    PrepareImage,
    Create,
    Status,
    Ssh,
    Terminate,
    Scp,
    Exec,
    ExecBounded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InferenceDeploymentOperation {
    Create,
    Start,
    Status,
    Stop,
    Delete,
}

/// A selectable model supplied by a provider package, independent of account setup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InferenceModel {
    pub id: String,
    pub name: String,
    pub context_window: u32,
    pub max_tokens: u32,
}

/// Runtime availability for a configured backend, independent of its package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveredModel {
    pub model: InferenceModel,
    pub deployment_required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    /// Enforces the requested egress policy outside the guest on every creation path.
    #[serde(default, skip_serializing_if = "is_false")]
    pub egress: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub computer_offerings: Vec<crate::computer::ComputerOffering>,
    /// Account configuration, separate from workload operations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<crate::provider_setup::SetupSpec>,
    /// Advertises web search through `SearchEngineBackend`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub search: bool,
    pub inference_tasks: Vec<String>,
    /// Provider-distributed model choices; no entry is selected automatically.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inference_models: Vec<InferenceModel>,
    /// Credentialed runtime discovery, separate from package inspection.
    #[serde(default, skip_serializing_if = "is_false")]
    pub inference_model_discovery: bool,
    /// Optional v1 extension. Omitted for inference-only and older providers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inference_deployment_operations: Vec<InferenceDeploymentOperation>,
    pub sandbox_operations: Vec<SandboxOperation>,
    pub editable_surfaces: Vec<String>,
    pub observe: bool,
    pub evaluate: bool,
    pub deploy: bool,
}
impl Capabilities {
    pub fn sandbox(operations: Vec<SandboxOperation>) -> Self {
        Self {
            egress: false,
            computer_offerings: vec![],
            setup: None,
            search: false,
            inference_tasks: vec![],
            inference_models: vec![],
            inference_model_discovery: false,
            inference_deployment_operations: vec![],
            sandbox_operations: operations,
            editable_surfaces: vec![],
            observe: false,
            evaluate: false,
            deploy: false,
        }
    }
    pub fn inference(tasks: Vec<String>) -> Self {
        Self {
            egress: false,
            computer_offerings: vec![],
            setup: None,
            search: false,
            inference_tasks: tasks,
            inference_models: vec![],
            inference_model_discovery: false,
            inference_deployment_operations: vec![],
            sandbox_operations: vec![],
            editable_surfaces: vec![],
            observe: false,
            evaluate: false,
            deploy: false,
        }
    }
    pub fn search() -> Self {
        Self {
            search: true,
            ..Self::inference(vec![])
        }
    }
    pub fn with_inference_deployments(
        mut self,
        operations: Vec<InferenceDeploymentOperation>,
    ) -> Self {
        self.inference_deployment_operations = operations;
        self
    }
    pub fn with_egress(mut self) -> Self {
        self.egress = true;
        self
    }

    pub fn supports_creation(&self) -> bool {
        self.egress && self.sandbox_operations.contains(&SandboxOperation::Create)
    }

    pub fn supports(&self, operation: &Operation) -> bool {
        match operation {
            Operation::ProviderConfigure { .. } => self.setup.is_some(),
            Operation::SandboxPrepareImage { .. } => self
                .sandbox_operations
                .contains(&SandboxOperation::PrepareImage),
            Operation::Search { .. } => self.search,
            Operation::Describe | Operation::Shutdown => true,
            Operation::ComputerCreate {
                allocation,
                ttl_seconds,
                ..
            } => {
                self.supports_creation()
                    && *ttl_seconds > 0
                    && self
                        .computer_offerings
                        .iter()
                        .any(|offer| offer.supports(allocation))
            }
            Operation::SandboxCreate { .. } => self.supports_creation(),
            Operation::SandboxStatus { .. } => {
                self.sandbox_operations.contains(&SandboxOperation::Status)
            }
            Operation::SandboxSsh { .. } => {
                self.sandbox_operations.contains(&SandboxOperation::Ssh)
            }
            Operation::SandboxTerminate { .. } => self
                .sandbox_operations
                .contains(&SandboxOperation::Terminate),
            Operation::SandboxScp { .. } => {
                self.sandbox_operations.contains(&SandboxOperation::Scp)
            }
            Operation::SandboxExec { .. } => {
                self.sandbox_operations.contains(&SandboxOperation::Exec)
            }
            Operation::SandboxExecBounded { .. } => self
                .sandbox_operations
                .contains(&SandboxOperation::ExecBounded),
            Operation::Infer { request } => self.inference_tasks.contains(&request.task),
            Operation::InferenceModelsList => self.inference_model_discovery,
            Operation::InferenceDeploymentCreate { .. } => self
                .inference_deployment_operations
                .contains(&InferenceDeploymentOperation::Create),
            Operation::InferenceDeploymentStart { .. } => self
                .inference_deployment_operations
                .contains(&InferenceDeploymentOperation::Start),
            Operation::InferenceDeploymentStatus { .. } => self
                .inference_deployment_operations
                .contains(&InferenceDeploymentOperation::Status),
            Operation::InferenceDeploymentStop { .. } => self
                .inference_deployment_operations
                .contains(&InferenceDeploymentOperation::Stop),
            Operation::InferenceDeploymentDelete { .. } => self
                .inference_deployment_operations
                .contains(&InferenceDeploymentOperation::Delete),
        }
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderManifest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<CredentialSpec>,
    pub manifest_version: u32,
    pub provider_version: String,
    pub capabilities: Capabilities,
}

/// Required fields in the provider's JSON credential bundle.
/// An empty list declares optional, provider-validated credential data. Hosts may
/// send an empty bundle to select workload identity; providers validate any
/// supplied fields before using them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialSpec {
    pub fields: Vec<String>,
}

impl CredentialSpec {
    pub fn validate(&self) -> anyhow::Result<()> {
        let mut unique = std::collections::BTreeSet::new();
        anyhow::ensure!(
            self.fields.len() <= 32
                && self.fields.iter().all(|field| {
                    !field.is_empty()
                        && field.len() <= 96
                        && field
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'_')
                        && unique.insert(field)
                }),
            "invalid provider credential fields"
        );
        Ok(())
    }

    pub fn check_values(&self, values: &CredentialValues) -> anyhow::Result<()> {
        self.validate()?;
        if self.fields.is_empty() {
            anyhow::ensure!(
                values.0.len() <= 32
                    && values.0.iter().all(|(key, _)| !key.is_empty()
                        && key.len() <= 96
                        && key
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'))
                    && values.0.iter().fold(0_usize, |size, (key, value)| size
                        .saturating_add(key.len())
                        .saturating_add(value.len()))
                        <= 65_536,
                "invalid optional provider credential bundle"
            );
            return Ok(());
        }
        for field in &self.fields {
            anyhow::ensure!(
                values.0.get(field).is_some_and(|value| !value.is_empty()),
                "provider credential requires {field}"
            );
        }
        anyhow::ensure!(
            values.0.len() == self.fields.len(),
            "unexpected provider credential fields"
        );
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(transparent)]
pub struct CredentialValues(pub std::collections::BTreeMap<String, String>);

impl<'de> Deserialize<'de> for CredentialValues {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct UniqueFields;
        impl<'de> serde::de::Visitor<'de> for UniqueFields {
            type Value = CredentialValues;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a credential object with unique string fields")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                mut map: M,
            ) -> Result<Self::Value, M::Error> {
                let mut values = CredentialValues(Default::default());
                while let Some((key, value)) = map.next_entry::<String, String>()? {
                    if values.0.contains_key(&key) {
                        return Err(serde::de::Error::custom(
                            "duplicate provider credential field",
                        ));
                    }
                    values.0.insert(key, value);
                }
                Ok(values)
            }
        }
        deserializer.deserialize_map(UniqueFields)
    }
}

impl Drop for CredentialValues {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        for value in self.0.values_mut() {
            value.zeroize();
        }
    }
}

impl std::fmt::Debug for CredentialValues {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CredentialValues([REDACTED])")
    }
}

/// Host-to-provider startup frame. It is separate from ordinary operation payloads.
#[derive(Serialize)]
pub struct ProviderStartup<'a> {
    pub id: u64,
    pub protocol_version: u32,
    pub provider: &'a str,
    pub credential: Option<&'a CredentialValues>,
    pub verify_account: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderStartupInput {
    pub id: u64,
    pub protocol_version: u32,
    pub provider: String,
    pub credential: Option<CredentialValues>,
    pub verify_account: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub id: u64,
    pub protocol_version: u32,
    pub provider: String,
    pub operation: Operation,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "name", content = "arguments", rename_all = "snake_case")]
pub enum Operation {
    ProviderConfigure {
        options: std::collections::BTreeMap<String, String>,
    },
    Describe,
    Shutdown,
    SandboxPrepareImage {
        images: std::collections::BTreeMap<String, crate::image_registry::Image>,
    },
    Search {
        request: SearchRequest,
    },
    ComputerCreate {
        egress: crate::computer::EgressPolicy,
        template: String,
        ttl_seconds: u32,
        allocation: crate::computer::ComputerAllocation,
    },
    SandboxCreate {
        egress: crate::computer::EgressPolicy,
        template: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ttl_seconds: Option<u32>,
    },
    SandboxStatus {
        sandbox: ProviderSandbox,
    },
    SandboxSsh {
        sandbox: ProviderSandbox,
    },
    SandboxTerminate {
        sandbox: ProviderSandbox,
    },
    SandboxScp {
        sandbox: ProviderSandbox,
        local: String,
        remote: String,
        direction: ScpDirection,
    },
    SandboxExec {
        sandbox: ProviderSandbox,
        command: String,
        args: Vec<String>,
    },
    SandboxExecBounded {
        sandbox: ProviderSandbox,
        command: String,
        args: Vec<String>,
        timeout_ms: u64,
        max_output_bytes: usize,
    },
    Infer {
        request: InferenceRequest,
    },
    InferenceModelsList,
    InferenceDeploymentCreate {
        spec: InferenceDeploymentSpec,
    },
    InferenceDeploymentStart {
        resource: InferenceDeploymentRef,
    },
    InferenceDeploymentStatus {
        resource: InferenceDeploymentRef,
    },
    InferenceDeploymentStop {
        resource: InferenceDeploymentRef,
    },
    InferenceDeploymentDelete {
        resource: InferenceDeploymentRef,
    },
}

impl Operation {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::SandboxPrepareImage { .. } => "sandbox_prepare_image",
            Self::Search { .. } => "search",
            Self::ProviderConfigure { .. } => "provider_configure",
            Self::Describe => "describe",
            Self::Shutdown => "shutdown",
            Self::ComputerCreate { .. } => "computer_create",
            Self::SandboxCreate { .. } => "sandbox_create",
            Self::SandboxStatus { .. } => "sandbox_status",
            Self::SandboxSsh { .. } => "sandbox_ssh",
            Self::SandboxTerminate { .. } => "sandbox_terminate",
            Self::SandboxScp { .. } => "sandbox_scp",
            Self::SandboxExec { .. } => "sandbox_exec",
            Self::SandboxExecBounded { .. } => "sandbox_exec_bounded",
            Self::Infer { .. } => "infer",
            Self::InferenceModelsList => "inference_models_list",
            Self::InferenceDeploymentCreate { .. } => "inference_deployment_create",
            Self::InferenceDeploymentStart { .. } => "inference_deployment_start",
            Self::InferenceDeploymentStatus { .. } => "inference_deployment_status",
            Self::InferenceDeploymentStop { .. } => "inference_deployment_stop",
            Self::InferenceDeploymentDelete { .. } => "inference_deployment_delete",
        }
    }
}

#[cfg(test)]
mod ttl_tests {
    use super::Operation;
    use serde_json::json;

    #[test]
    fn image_preparation_is_an_explicit_capability_and_pins_platform_images() {
        use super::{Capabilities, SandboxOperation};
        let frame = json!({"name":"sandbox_prepare_image","arguments":{"images":{"linux/amd64":{"repository":"example/image","digest":format!("sha256:{}","a".repeat(64))}}}});
        let operation: Operation = serde_json::from_value(frame.clone()).unwrap();
        assert_eq!(operation.kind(), "sandbox_prepare_image");
        assert!(!Capabilities::sandbox(vec![SandboxOperation::Create]).supports(&operation));
        assert!(Capabilities::sandbox(vec![SandboxOperation::PrepareImage]).supports(&operation));
        assert_eq!(serde_json::to_value(operation).unwrap(), frame);
    }

    #[test]
    fn creation_requires_an_explicit_policy_and_new_provider() {
        let mut legacy = super::Capabilities::sandbox(vec![
            super::SandboxOperation::Create,
            super::SandboxOperation::Terminate,
        ]);
        let manifest = serde_json::to_value(&legacy).unwrap();
        assert!(manifest.get("egress").is_none());
        legacy = serde_json::from_value(manifest).unwrap();
        let cleanup = serde_json::from_value(
            json!({"name":"sandbox_terminate","arguments":{"sandbox":{"provider_id":"existing"}}}),
        )
        .unwrap();
        assert!(legacy.supports(&cleanup));
        for name in ["sandbox_create", "computer_create"] {
            let mut frame = json!({"name":name,"arguments":{"template":"t","ttl_seconds":1800}});
            if name == "computer_create" {
                frame["arguments"]["allocation"] = json!({"offering_id":"a","disk_gib":10});
            }
            assert!(serde_json::from_value::<Operation>(frame.clone()).is_err());
            frame["arguments"]["egress"] = json!({"restricted":[]});
            let operation: Operation = serde_json::from_value(frame.clone()).unwrap();
            assert_eq!(operation.kind(), name);
            assert!(!legacy.supports(&operation));
            assert_eq!(serde_json::to_value(operation).unwrap(), frame);
        }
        assert!(!super::Capabilities::sandbox(vec![])
            .with_egress()
            .supports_creation());
        assert!(legacy.with_egress().supports_creation());
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub id: u64,
    pub protocol_version: u32,
    pub provider: String,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidRequest,
    UnsupportedOperation,
    UpstreamUnavailable,
    Internal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderError {
    pub code: ErrorCode,
    pub retryable: bool,
    pub message: String,
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for ProviderError {}

/// Diagnostics authored by the provider, safe for operators and telemetry.
/// Never include credentials, prompts, response bodies, or raw SDK error text.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderDiagnostics {
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub context: std::collections::BTreeMap<String, String>,
}

/// Protocol v4 failure. The legacy ProviderError source/API remains unchanged.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderFailure {
    pub error: ProviderError,
    pub diagnostics: ProviderDiagnostics,
}
impl ProviderFailure {
    pub fn validate(&self) -> anyhow::Result<()> {
        fn label(value: &str) -> bool {
            !value.is_empty()
                && value.len() <= 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-.".contains(&byte))
        }
        fn text(value: &str, limit: usize) -> bool {
            !value.is_empty() && value.len() <= limit && !value.chars().any(char::is_control)
        }
        anyhow::ensure!(
            text(&self.error.message, 2048),
            "invalid provider failure message"
        );
        anyhow::ensure!(
            label(&self.diagnostics.reason),
            "invalid provider failure reason"
        );
        anyhow::ensure!(
            self.diagnostics
                .upstream_status
                .is_none_or(|status| (100..=599).contains(&status)),
            "invalid upstream status"
        );
        anyhow::ensure!(
            self.diagnostics
                .retry_after_ms
                .is_none_or(|delay| delay <= 604_800_000),
            "invalid retry delay"
        );
        anyhow::ensure!(
            self.diagnostics
                .action
                .as_deref()
                .is_none_or(|value| text(value, 1024)),
            "invalid provider failure action"
        );
        anyhow::ensure!(
            self.diagnostics.context.len() <= 16
                && self
                    .diagnostics
                    .context
                    .iter()
                    .all(|(key, value)| label(key) && text(value, 256)),
            "invalid provider failure context"
        );
        Ok(())
    }
}
impl std::fmt::Display for ProviderFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(formatter)
    }
}
impl std::error::Error for ProviderFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok(Value),
    Error(ProviderError),
    /// Only emitted when the host selected protocol v4.
    Failure(ProviderFailure),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Value {
    ConfiguredConnection(crate::provider_setup::ConfiguredConnection),
    PreparedImage(crate::image_registry::PreparedImage),
    Description(ProviderManifest),
    VerifiedAccount(String),
    Search(SearchResponse),
    Sandbox(ProviderSandbox),
    SandboxStatus(crate::SandboxState),
    Inference(InferenceResponse),
    InferenceModels(Vec<DiscoveredModel>),
    InferenceDeployment(InferenceDeployment),
    Text(String),
    Exec(ExecResult),
    Done,
}
