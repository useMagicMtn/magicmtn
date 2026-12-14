//! Shared persistent JSON RPC runner for independently packaged providers.
use anyhow::{anyhow, bail, Context, Result};
pub use magicmtn_sdk::plugin::rpc::DEFAULT_MAX_MESSAGE_BYTES as MAX_MESSAGE_BYTES;
use magicmtn_sdk::plugin::{
    is_credential_protocol, is_diagnostic_protocol, Capabilities, CredentialSpec, CredentialValues,
    ErrorCode, Operation, Outcome, ProviderError, ProviderFailure, ProviderManifest,
    ProviderStartupInput, Request, Response, Value, LOCAL_DIAGNOSTIC_PROTOCOL_VERSION,
    MANIFEST_VERSION, PROTOCOL_VERSION,
};
use magicmtn_sdk::{
    BoxFuture, InferenceBackend, InferenceDeploymentBackend, SandboxBackend, SearchEngineBackend,
};
use std::{
    io::{BufRead, Write},
    path::Path,
};

/// Serve web search requests from a persistent provider process.
pub async fn run_search(
    provider: &str,
    version: &str,
    backend: impl SearchEngineBackend,
) -> Result<()> {
    let backend = &backend;
    serve(provider, version, Capabilities::search(), |operation| {
        Box::pin(async move {
            match operation {
                Operation::Search { request } => backend.search(&request).await.map(Value::Search),
                _ => Err(anyhow!("unsupported search operation")),
            }
        })
    })
    .await
}

async fn serve<'a>(
    provider: &str,
    version: &str,
    capabilities: Capabilities,
    dispatch: impl FnMut(Operation) -> BoxFuture<'a, Value>,
) -> Result<()> {
    let manifest = ProviderManifest {
        credential: None,
        manifest_version: MANIFEST_VERSION,
        provider_version: version.into(),
        capabilities,
    };
    serve_io(
        &mut std::io::stdin().lock(),
        &mut std::io::stdout().lock(),
        provider,
        None,
        &manifest,
        dispatch,
    )
    .await
}

/// Start a credential-aware provider. A verification startup returns the stable
/// upstream account identifier. Normal startup constructs the client without a
/// separate verification request. Discovery runs without calling the initializer.
pub async fn run_credentialed<D, F>(
    provider: &str,
    version: &str,
    capabilities: Capabilities,
    spec: CredentialSpec,
    initialize: impl FnOnce(CredentialValues, bool) -> F,
) -> Result<()>
where
    D: FnMut(Operation) -> BoxFuture<'static, Value>,
    F: std::future::Future<Output = Result<(Option<String>, D)>>,
{
    spec.validate()?;
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    let Some(bytes) = read_frame(&mut input)? else {
        return Ok(());
    };
    let startup: ProviderStartupInput =
        serde_json::from_slice(&bytes).map_err(|_| anyhow!("invalid provider startup frame"))?;
    drop(bytes);
    ensure_startup(&startup, provider)?;
    let manifest = ProviderManifest {
        credential: Some(spec),
        manifest_version: MANIFEST_VERSION,
        provider_version: version.into(),
        capabilities,
    };
    let response = |outcome| Response {
        id: startup.id,
        protocol_version: startup.protocol_version,
        provider: provider.into(),
        outcome,
    };
    let Some(credential) = startup.credential else {
        return write_response(
            &mut output,
            &response(Outcome::Ok(Value::Description(manifest))),
        );
    };
    let prepared = if manifest
        .credential
        .as_ref()
        .unwrap()
        .check_values(&credential)
        .is_ok()
    {
        initialize(credential, startup.verify_account).await
    } else {
        Err(anyhow!("provider credential initialization failed"))
    };
    match prepared {
        Ok((Some(account), _)) if startup.verify_account && !account.is_empty() => write_response(
            &mut output,
            &response(Outcome::Ok(Value::VerifiedAccount(account))),
        ),
        Ok((_, dispatch)) if !startup.verify_account => {
            write_response(
                &mut output,
                &response(Outcome::Ok(Value::Description(manifest.clone()))),
            )?;
            serve_io(
                &mut input,
                &mut output,
                provider,
                Some(startup.protocol_version),
                &manifest,
                dispatch,
            )
            .await
        }
        Err(error) if error.downcast_ref::<ProviderFailure>().is_some() => write_response(
            &mut output,
            &response(failure_outcome(&error, startup.protocol_version, false)),
        ),
        _ => write_response(
            &mut output,
            &response(Outcome::Error(ProviderError {
                code: ErrorCode::Internal,
                retryable: false,
                message: "provider credential initialization failed".into(),
            })),
        ),
    }
}

/// Serve the shared setup contract alongside a credentialed workload dispatcher.
/// Discovery never calls the initializer. Only explicit configuration provisions
/// resources; verification startup calls the read-only `ProviderSetup::verify`.
pub async fn run_credentialed_with_setup<B, D, F>(
    provider: &str,
    version: &str,
    mut capabilities: Capabilities,
    credential: CredentialSpec,
    setup: magicmtn_sdk::provider_setup::SetupSpec,
    initialize: impl FnOnce(CredentialValues) -> F,
) -> Result<()>
where
    B: magicmtn_sdk::provider_setup::ProviderSetup + Send + Sync + 'static,
    D: FnMut(Operation) -> BoxFuture<'static, Value>,
    F: std::future::Future<Output = Result<(std::sync::Arc<B>, D)>>,
{
    setup.validate_options(&Default::default())?;
    capabilities.setup = Some(setup);
    run_credentialed(
        provider,
        version,
        capabilities,
        credential,
        |values, verify| async move {
            let (backend, mut dispatch) = initialize(values).await?;
            let account = if verify {
                Some(backend.verify().await?)
            } else {
                None
            };
            let dispatch = move |operation| -> BoxFuture<'static, Value> {
                if let Operation::ProviderConfigure { options } = operation {
                    let backend = backend.clone();
                    Box::pin(async move {
                        backend
                            .configure(&options)
                            .await
                            .map(Value::ConfiguredConnection)
                    })
                } else {
                    dispatch(operation)
                }
            };
            Ok((account, dispatch))
        },
    )
    .await
}

fn ensure_startup(startup: &ProviderStartupInput, provider: &str) -> Result<()> {
    anyhow::ensure!(
        is_credential_protocol(startup.protocol_version)
            && startup.provider == provider
            && startup.id == 1
            && (!startup.verify_account || startup.credential.is_some()),
        "provider startup protocol or identity mismatch"
    );
    Ok(())
}

fn read_frame(input: &mut impl BufRead) -> Result<Option<zeroize::Zeroizing<Vec<u8>>>> {
    magicmtn_sdk::plugin::rpc::MessageLimit::from_env()?.read_frame(input)
}

fn write_response(output: &mut impl Write, response: &Response) -> Result<()> {
    magicmtn_sdk::plugin::rpc::MessageLimit::from_env()?.write_frame(output, response)
}

async fn serve_io<'a>(
    input: &mut impl BufRead,
    output: &mut impl Write,
    provider: &str,
    protocol_version: Option<u32>,
    manifest: &ProviderManifest,
    mut dispatch: impl FnMut(Operation) -> BoxFuture<'a, Value>,
) -> Result<()> {
    let mut negotiated = protocol_version;
    while let Some(bytes) = read_frame(input)? {
        let request: Request = serde_json::from_slice(&bytes).context("invalid provider RPC")?;
        let protocol_version = *negotiated.get_or_insert(request.protocol_version);
        if (manifest.credential.is_none()
            && !matches!(
                protocol_version,
                PROTOCOL_VERSION | LOCAL_DIAGNOSTIC_PROTOCOL_VERSION
            ))
            || request.protocol_version != protocol_version
            || request.provider != provider
        {
            bail!("provider protocol or identity mismatch");
        }
        let shutdown = matches!(request.operation, Operation::Shutdown);
        let unsupported = !manifest.capabilities.supports(&request.operation);
        let result = match request.operation {
            Operation::Describe => Ok(Value::Description(manifest.clone())),
            Operation::Shutdown => Ok(Value::Done),
            _ if unsupported => Err(anyhow!("unsupported operation")),
            operation => dispatch(operation).await,
        };
        let outcome = match result {
            Ok(value) => Outcome::Ok(value),
            Err(error) => failure_outcome(&error, protocol_version, unsupported),
        };
        write_response(
            output,
            &Response {
                id: request.id,
                protocol_version,
                provider: provider.into(),
                outcome,
            },
        )?;
        if shutdown {
            break;
        }
    }
    Ok(())
}
fn failure_outcome(error: &anyhow::Error, protocol: u32, unsupported: bool) -> Outcome {
    if let Some(failure) = error.downcast_ref::<ProviderFailure>() {
        if failure.validate().is_ok() {
            return if is_diagnostic_protocol(protocol) {
                Outcome::Failure(failure.clone())
            } else {
                // Legacy peers must never receive a new enum variant or fields.
                Outcome::Error(failure.error.clone())
            };
        }
    }
    Outcome::Error(
        error
            .downcast_ref::<ProviderError>()
            .cloned()
            .unwrap_or(ProviderError {
                code: if unsupported {
                    ErrorCode::UnsupportedOperation
                } else {
                    ErrorCode::Internal
                },
                retryable: false,
                message: if unsupported {
                    "operation is not supported"
                } else {
                    "provider operation failed"
                }
                .into(),
            }),
    )
}

pub async fn run_sandbox(
    provider: &str,
    version: &str,
    capabilities: Capabilities,
    backend: impl SandboxBackend + Sync,
) -> Result<()> {
    let backend = &backend;
    serve(provider, version, capabilities, |operation| {
        Box::pin(async move {
            match operation {
                Operation::SandboxPrepareImage { images } => backend
                    .prepare_image(&images)
                    .await
                    .map(Value::PreparedImage),
                Operation::ComputerCreate {
                    egress,
                    template,
                    ttl_seconds,
                    allocation,
                } => backend
                    .create_computer(&template, ttl_seconds, &allocation, &egress)
                    .await
                    .map(Value::Sandbox),
                Operation::SandboxCreate {
                    egress,
                    template,
                    ttl_seconds,
                } => match ttl_seconds {
                    Some(0) => Err(anyhow!("sandbox TTL must be positive")),
                    Some(seconds) => backend.create_with_ttl(&template, seconds, &egress).await,
                    None => backend.create(&template, &egress).await,
                }
                .map(Value::Sandbox),
                Operation::SandboxStatus { sandbox } => {
                    backend.status(&sandbox).await.map(Value::SandboxStatus)
                }
                Operation::SandboxTerminate { sandbox } => {
                    backend.terminate(&sandbox).await.map(|()| Value::Done)
                }
                Operation::SandboxExec {
                    sandbox,
                    command,
                    args,
                } => backend
                    .exec(&sandbox, &command, &args)
                    .await
                    .map(Value::Text),
                Operation::SandboxExecBounded {
                    sandbox,
                    command,
                    args,
                    timeout_ms,
                    max_output_bytes,
                } => backend
                    .exec_bounded(&sandbox, &command, &args, timeout_ms, max_output_bytes)
                    .await
                    .map(Value::Exec),
                Operation::SandboxSsh { sandbox } => {
                    backend.ssh(&sandbox).await.map(|()| Value::Done)
                }
                Operation::SandboxScp {
                    sandbox,
                    local,
                    remote,
                    direction,
                } => backend
                    .scp(&sandbox, Path::new(&local), Path::new(&remote), direction)
                    .await
                    .map(|()| Value::Done),
                _ => Err(anyhow!("unsupported sandbox operation")),
            }
        })
    })
    .await
}
pub async fn run_inference(
    provider: &str,
    version: &str,
    capabilities: Capabilities,
    backend: impl InferenceBackend,
) -> Result<()> {
    let backend = &backend;
    serve(provider, version, capabilities, |operation| {
        Box::pin(async move {
            match operation {
                Operation::Infer { request } => backend.infer(&request).await.map(Value::Inference),
                Operation::InferenceModelsList => {
                    backend.list_models().await.map(Value::InferenceModels)
                }
                _ => Err(anyhow!("unsupported inference operation")),
            }
        })
    })
    .await
}

/// Serve sandbox and inference operations from one provider process.
pub async fn run_sandbox_with_inference(
    provider: &str,
    version: &str,
    capabilities: Capabilities,
    backend: impl SandboxBackend + InferenceBackend,
) -> Result<()> {
    let backend = &backend;
    serve(provider, version, capabilities, |operation| {
        Box::pin(async move {
            match operation {
                Operation::SandboxPrepareImage { images } => backend
                    .prepare_image(&images)
                    .await
                    .map(Value::PreparedImage),
                Operation::ComputerCreate {
                    egress,
                    template,
                    ttl_seconds,
                    allocation,
                } => backend
                    .create_computer(&template, ttl_seconds, &allocation, &egress)
                    .await
                    .map(Value::Sandbox),
                Operation::SandboxCreate {
                    egress,
                    template,
                    ttl_seconds,
                } => match ttl_seconds {
                    Some(0) => Err(anyhow!("sandbox TTL must be positive")),
                    Some(seconds) => backend.create_with_ttl(&template, seconds, &egress).await,
                    None => backend.create(&template, &egress).await,
                }
                .map(Value::Sandbox),
                Operation::SandboxStatus { sandbox } => {
                    backend.status(&sandbox).await.map(Value::SandboxStatus)
                }
                Operation::SandboxTerminate { sandbox } => {
                    backend.terminate(&sandbox).await.map(|()| Value::Done)
                }
                Operation::SandboxExec {
                    sandbox,
                    command,
                    args,
                } => backend
                    .exec(&sandbox, &command, &args)
                    .await
                    .map(Value::Text),
                Operation::SandboxExecBounded {
                    sandbox,
                    command,
                    args,
                    timeout_ms,
                    max_output_bytes,
                } => backend
                    .exec_bounded(&sandbox, &command, &args, timeout_ms, max_output_bytes)
                    .await
                    .map(Value::Exec),
                Operation::SandboxSsh { sandbox } => {
                    backend.ssh(&sandbox).await.map(|()| Value::Done)
                }
                Operation::SandboxScp {
                    sandbox,
                    local,
                    remote,
                    direction,
                } => backend
                    .scp(&sandbox, Path::new(&local), Path::new(&remote), direction)
                    .await
                    .map(|()| Value::Done),
                Operation::Infer { request } => backend.infer(&request).await.map(Value::Inference),
                Operation::InferenceModelsList => {
                    backend.list_models().await.map(Value::InferenceModels)
                }
                _ => Err(anyhow!("unsupported operation")),
            }
        })
    })
    .await
}
#[cfg(feature = "host")]
pub mod host;

/// Serve invocation and optional lifecycle capabilities from one provider.
/// Shutdown closes the RPC process only; remote deployments outlive it.
pub async fn run_inference_with_deployments(
    provider: &str,
    version: &str,
    capabilities: Capabilities,
    backend: impl InferenceBackend + InferenceDeploymentBackend,
) -> Result<()> {
    let backend = &backend;
    serve(provider, version, capabilities, |operation| {
        Box::pin(async move {
            match operation {
                Operation::Infer { request } => backend.infer(&request).await.map(Value::Inference),
                Operation::InferenceModelsList => {
                    backend.list_models().await.map(Value::InferenceModels)
                }
                Operation::InferenceDeploymentCreate { spec } => {
                    backend.create(&spec).await.map(Value::InferenceDeployment)
                }
                Operation::InferenceDeploymentStart { resource } => backend
                    .start(&resource)
                    .await
                    .map(Value::InferenceDeployment),
                Operation::InferenceDeploymentStatus { resource } => backend
                    .status(&resource)
                    .await
                    .map(Value::InferenceDeployment),
                Operation::InferenceDeploymentStop { resource } => backend
                    .stop(&resource)
                    .await
                    .map(Value::InferenceDeployment),
                Operation::InferenceDeploymentDelete { resource } => {
                    backend.delete(&resource).await.map(|()| Value::Done)
                }
                _ => Err(anyhow!("unsupported inference operation")),
            }
        })
    })
    .await
}

#[cfg(test)]
mod diagnostic_tests {
    use super::*;
    use magicmtn_sdk::plugin::{ProviderDiagnostics, ProviderFailure};
    #[test]
    fn long_context_frames_preserve_escaped_text() {
        let content = "hello 雪\n".repeat(600_000);
        let response = Response {
            id: 1,
            provider: "fixture".into(),
            protocol_version: 5,
            outcome: Outcome::Ok(Value::Inference(
                magicmtn_sdk::inference::InferenceResponse {
                    model: "fixture".into(),
                    output: serde_json::json!({"text": content}),
                },
            )),
        };
        let mut bytes = Vec::new();
        write_response(&mut bytes, &response).unwrap();
        assert!(bytes.len() > 4 * 1024 * 1024);
        let frame = read_frame(&mut std::io::Cursor::new(bytes))
            .unwrap()
            .unwrap();
        let decoded: Response = serde_json::from_slice(&frame).unwrap();
        let Outcome::Ok(Value::Inference(result)) = decoded.outcome else {
            panic!("expected inference response");
        };
        assert_eq!(result.output["text"], content);
        assert!(read_frame(&mut std::io::Cursor::new(b"unterminated")).is_err());
    }

    #[test]
    fn diagnostics_are_versioned_and_invalid_payloads_fail_closed() {
        let mut failure = ProviderFailure {
            error: ProviderError {
                code: ErrorCode::UpstreamUnavailable,
                retryable: false,
                message: "Safe diagnostic".into(),
            },
            diagnostics: ProviderDiagnostics {
                reason: "rate_limited".into(),
                upstream_status: Some(429),
                retry_after_ms: Some(1000),
                action: None,
                context: Default::default(),
            },
        };
        let error = anyhow::Error::new(failure.clone()).context("secret context");
        for protocol in [4, 5] {
            assert!(matches!(
                failure_outcome(&error, protocol, false),
                Outcome::Failure(_)
            ));
        }
        let legacy = failure_outcome(&error, 2, false);
        assert!(matches!(legacy, Outcome::Error(_)));
        assert!(!serde_json::to_string(&legacy)
            .unwrap()
            .contains("diagnostics"));
        failure.diagnostics.reason = "secret invalid reason".into();
        let error = anyhow::Error::new(failure);
        let output = failure_outcome(&error, 4, false);
        assert!(matches!(output, Outcome::Error(_)));
        assert!(!serde_json::to_string(&output).unwrap().contains("secret"));
    }
    #[test]
    fn local_negotiation_is_locked_and_rejects_credentialed_protocols() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let manifest = ProviderManifest {
                    credential: None,
                    manifest_version: MANIFEST_VERSION,
                    provider_version: "1.0.0".into(),
                    capabilities: Capabilities::inference(vec!["chat".into()]),
                };
                for (versions, success) in [
                    ([1, 1], true),
                    ([5, 5], true),
                    ([1, 5], false),
                    ([5, 1], false),
                    ([4, 4], false),
                    ([3, 3], false),
                ] {
                    let mut bytes = Vec::new();
                    for (i, version) in versions.into_iter().enumerate() {
                        serde_json::to_writer(
                            &mut bytes,
                            &Request {
                                id: i as u64 + 1,
                                protocol_version: version,
                                provider: "fixture".into(),
                                operation: Operation::Describe,
                            },
                        )
                        .unwrap();
                        bytes.push(b'\n');
                    }
                    let mut output = Vec::new();
                    let result = serve_io(
                        &mut std::io::Cursor::new(bytes),
                        &mut output,
                        "fixture",
                        None,
                        &manifest,
                        |_| Box::pin(async { unreachable!() }),
                    )
                    .await;
                    assert_eq!(result.is_ok(), success);
                    if success {
                        for line in output
                            .split(|b| *b == b'\n')
                            .filter(|line| !line.is_empty())
                        {
                            let reply: Response = serde_json::from_slice(line).unwrap();
                            assert_eq!(reply.protocol_version, versions[0]);
                        }
                    }
                }
            });
    }
}
