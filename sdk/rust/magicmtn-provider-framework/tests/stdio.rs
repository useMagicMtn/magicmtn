//! Exercise the public provider runners over their real stdin/stdout boundary.
use anyhow::Result;
use magicmtn_provider_framework::*;
use magicmtn_sdk::{plugin::*, *};
use serde_json::{json, Value as Json};
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

struct Backend;
fn unsupported<'a, T: Send + 'a>() -> BoxFuture<'a, T> {
    Box::pin(async { anyhow::bail!("fixture backend error") })
}
impl SandboxBackend for Backend {
    fn create<'a>(
        &'a self,
        _: &'a str,
        _: &'a computer::EgressPolicy,
    ) -> BoxFuture<'a, ProviderSandbox> {
        unsupported()
    }
    fn ssh<'a>(&'a self, _: &'a ProviderSandbox) -> BoxFuture<'a, ()> {
        unsupported()
    }
    fn terminate<'a>(&'a self, _: &'a ProviderSandbox) -> BoxFuture<'a, ()> {
        unsupported()
    }
    fn scp<'a>(
        &'a self,
        _: &'a ProviderSandbox,
        _: &'a Path,
        _: &'a Path,
        _: ScpDirection,
    ) -> BoxFuture<'a, ()> {
        unsupported()
    }
    fn exec<'a>(
        &'a self,
        _: &'a ProviderSandbox,
        _: &'a str,
        _: &'a [String],
    ) -> BoxFuture<'a, String> {
        unsupported()
    }
}
impl InferenceBackend for Backend {
    fn infer<'a>(&'a self, request: &'a InferenceRequest) -> BoxFuture<'a, InferenceResponse> {
        Box::pin(async move {
            Ok(InferenceResponse {
                model: request.model.model.clone(),
                output: request.input.clone(),
            })
        })
    }
    fn list_models(&self) -> BoxFuture<'_, Vec<DiscoveredModel>> {
        Box::pin(async { Ok(vec![]) })
    }
}
impl InferenceDeploymentBackend for Backend {}
impl SearchEngineBackend for Backend {
    fn search<'a>(&'a self, _: &'a SearchRequest) -> BoxFuture<'a, SearchResponse> {
        unsupported()
    }
}
impl magicmtn_sdk::provider_setup::ProviderSetup for Backend {
    fn verify(&self) -> BoxFuture<'_, String> {
        Box::pin(async { Ok("fixture-account".into()) })
    }
    fn configure<'a>(
        &'a self,
        _: &'a std::collections::BTreeMap<String, String>,
    ) -> BoxFuture<'a, magicmtn_sdk::provider_setup::ConfiguredConnection> {
        Box::pin(async {
            Ok(magicmtn_sdk::provider_setup::ConfiguredConnection {
                account: "fixture-account".into(),
                configuration: Default::default(),
            })
        })
    }
}
fn raw_frames(mode: &str, requests: Vec<Json>) -> Result<Vec<Response>> {
    let mut child = Command::new(std::env::current_exe()?)
        .env("MAGICMTN_TEST_RUNNER", mode)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    for request in requests {
        writeln!(input, "{request}")?;
    }
    drop(input);
    let output = child.wait_with_output()?;
    anyhow::ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)?
        .lines()
        .map(|line| Ok(serde_json::from_str(line)?))
        .collect()
}
fn capabilities() -> Capabilities {
    serde_json::from_value(json!({"inference_tasks":["chat"],"inference_model_discovery":true,"inference_deployment_operations":["create","start","status","stop","delete"],"egress":true,"sandbox_operations":["prepare_image","create","status","exec","exec_bounded","ssh","scp","terminate"],"editable_surfaces":[],"observe":false,"evaluate":false,"deploy":false})).unwrap()
}
fn frames(mode: &str, operations: Vec<Json>) -> Result<Vec<Response>> {
    let mut child = Command::new(std::env::current_exe()?)
        .env("MAGICMTN_TEST_RUNNER", mode)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    for (index, operation) in operations.into_iter().enumerate() {
        writeln!(
            input,
            "{}",
            json!({"id":index+1,"provider":"fixture","protocol_version":1,"operation":operation})
        )?;
    }
    drop(input);
    let output = child.wait_with_output()?;
    anyhow::ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)?
        .lines()
        .map(|line| Ok(serde_json::from_str(line)?))
        .collect()
}
fn main() -> Result<()> {
    if let Ok(mode) = std::env::var("MAGICMTN_TEST_RUNNER") {
        return tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                match mode.as_str() {
                    "credential" => {
                        run_credentialed(
                            "fixture",
                            "1.0.0",
                            capabilities(),
                            CredentialSpec {
                                fields: vec!["api_key".into()],
                            },
                            |_values, verify| async move {
                                let dispatch = |_operation| -> BoxFuture<'static, Value> {
                                    Box::pin(async { Ok(Value::Done) })
                                };
                                Ok((verify.then(|| "fixture-account".into()), dispatch))
                            },
                        )
                        .await
                    }
                    "setup" => {
                        run_credentialed_with_setup(
                            "fixture",
                            "1.0.0",
                            capabilities(),
                            CredentialSpec {
                                fields: vec!["api_key".into()],
                            },
                            magicmtn_sdk::provider_setup::SetupSpec {
                                options: Default::default(),
                            },
                            |_values| async move {
                                let dispatch = |_operation| -> BoxFuture<'static, Value> {
                                    Box::pin(async { Ok(Value::Done) })
                                };
                                Ok((std::sync::Arc::new(Backend), dispatch))
                            },
                        )
                        .await
                    }
                    "sandbox" => run_sandbox("fixture", "1.0.0", capabilities(), Backend).await,
                    "inference" => run_inference("fixture", "1.0.0", capabilities(), Backend).await,
                    "combined" => {
                        run_sandbox_with_inference("fixture", "1.0.0", capabilities(), Backend)
                            .await
                    }
                    "deployments" => {
                        run_inference_with_deployments("fixture", "1.0.0", capabilities(), Backend)
                            .await
                    }
                    "search" => run_search("fixture", "1.0.0", Backend).await,
                    _ => anyhow::bail!("unknown fixture runner"),
                }
            });
    }
    let sandbox =
        json!({"provider_id":"fixture","status":null,"create_time_ms":null,"metadata":null});
    let inference = json!({"name":"infer","arguments":{"request":{"model":{"model":"alpha","provider":"fixture","version":null,"parameters":{}},"task":"chat","input":{"text":"hello 雪"}}}});
    for mode in ["sandbox", "combined"] {
        let mut operations = vec![
            json!({"name":"describe"}),
            json!({"name":"sandbox_prepare_image","arguments":{"images":{}}}),
        ];
        for ttl in [None, Some(0), Some(10)] {
            operations.push(json!({"name":"sandbox_create","arguments":{"egress":"unrestricted","template":"image:fixture","ttl_seconds":ttl}}));
        }
        for name in ["sandbox_status", "sandbox_ssh", "sandbox_terminate"] {
            operations.push(json!({"name":name,"arguments":{"sandbox":sandbox}}));
        }
        operations.push(json!({"name":"sandbox_exec","arguments":{"sandbox":sandbox,"command":"echo","args":["hello"]}}));
        operations.push(json!({"name":"sandbox_exec_bounded","arguments":{"sandbox":sandbox,"command":"echo","args":[],"timeout_ms":100,"max_output_bytes":1024}}));
        operations.push(json!({"name":"sandbox_scp","arguments":{"sandbox":sandbox,"local":"/tmp/a","remote":"/tmp/b","direction":"ToSandbox"}}));
        if mode == "combined" {
            operations.push(inference.clone());
            operations.push(json!({"name":"inference_models_list"}));
        }
        operations.push(json!({"name":"shutdown"}));
        let count = operations.len();
        let responses = frames(mode, operations)?;
        assert_eq!(responses.len(), count);
        assert!(matches!(
            responses[0].outcome,
            Outcome::Ok(Value::Description(_))
        ));
        assert!(responses[1..11]
            .iter()
            .all(|r| matches!(r.outcome, Outcome::Error(_))));
        assert!(matches!(
            responses.last().unwrap().outcome,
            Outcome::Ok(Value::Done)
        ));
    }
    for mode in ["inference", "deployments"] {
        let mut operations = vec![inference.clone(), json!({"name":"inference_models_list"})];
        if mode == "deployments" {
            operations.push(json!({"name":"inference_deployment_create","arguments":{"spec":{"name":"fixture","model":"alpha","configuration":{}}}}));
            for op in ["start", "status", "stop", "delete"] {
                operations.push(json!({"name":format!("inference_deployment_{op}"),"arguments":{"resource":{"provider_id":"resource"}}}));
            }
        }
        operations.push(json!({"name":"shutdown"}));
        let count = operations.len();
        let responses = frames(mode, operations)?;
        assert_eq!(responses.len(), count);
        let Outcome::Ok(Value::Inference(result)) = &responses[0].outcome else {
            panic!("inference response missing")
        };
        assert_eq!(result.output["text"], "hello 雪");
        assert!(matches!(
            responses[1].outcome,
            Outcome::Ok(Value::InferenceModels(_))
        ));
        for r in &responses[2..responses.len() - 1] {
            assert!(matches!(r.outcome, Outcome::Error(_)));
        }
    }
    for mode in ["credential", "setup"] {
        let startup = |credential: Json, verify: bool| json!({"id":1,"protocol_version":2,"provider":"fixture","credential":credential,"verify_account":verify});
        let discovered = raw_frames(mode, vec![startup(Json::Null, false)])?;
        assert!(matches!(
            discovered[0].outcome,
            Outcome::Ok(Value::Description(_))
        ));
        let verified = raw_frames(mode, vec![startup(json!({"api_key":"fixture"}), true)])?;
        assert!(
            matches!(&verified[0].outcome,Outcome::Ok(Value::VerifiedAccount(account)) if account=="fixture-account")
        );
        let rejected = raw_frames(mode, vec![startup(json!({}), false)])?;
        assert!(
            matches!(&rejected[0].outcome,Outcome::Error(error) if error.message=="provider credential initialization failed")
        );
        let mut requests = vec![startup(json!({"api_key":"fixture"}), false)];
        if mode == "setup" {
            requests.push(json!({"id":2,"protocol_version":2,"provider":"fixture","operation":{"name":"provider_configure","arguments":{"options":{}}}}));
        }
        requests.push(json!({"id":3,"protocol_version":2,"provider":"fixture","operation":{"name":"shutdown"}}));
        let responses = raw_frames(mode, requests)?;
        if mode == "setup" {
            assert!(
                matches!(&responses[1].outcome,Outcome::Ok(Value::ConfiguredConnection(value)) if value.account=="fixture-account")
            );
        }
        assert!(matches!(
            responses.last().unwrap().outcome,
            Outcome::Ok(Value::Done)
        ));
    }
    Ok(())
}
