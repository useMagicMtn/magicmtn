//! Registration, frozen snapshot, and runtime checks at the inventory boundary.
use magicmtn_contracts::{
    compute::{self, ActualCompute, CreateCompute, UpdateCompute},
    models::CreateModel,
};
use magicmtn_engine::{model_runtime, public_providers};
use serde_json::{json, Value};
use uuid::Uuid;

fn compute_examples() -> Value {
    serde_json::from_str(include_str!("../../tests/fixtures/compute-examples.json")).unwrap()
}

#[test]
fn model_registration_requires_explicit_fields_and_provider_specific_parameters() {
    let examples: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/harness-models-configuration-requests.example.json"
    ))
    .unwrap();
    let valid = &examples["inventory_create"];
    CreateModel::parse(valid.clone()).unwrap();
    for (path, value) in [
        ("", json!(null)),
        ("/idempotency_key", json!("")),
        ("/source", json!("https://example.test")),
        ("/status", json!("deleted")),
        ("/supported_catalog_id", json!(Uuid::nil())),
        (
            "/supported_catalog_id",
            json!("AAAAAAAA-0000-4000-8000-000000000001"),
        ),
        ("/model_configuration", json!(null)),
        ("/model_configuration", json!({"provider":"ollama"})),
        ("/model_configuration/version", json!("v@1")),
        ("/model_configuration/provider", json!("Bad Name")),
        ("/model_configuration/parameters", json!(null)),
        ("/model_configuration/parameters", json!({"top_k":0})),
        ("/model_configuration/parameters", json!({"stop":[""]})),
        ("/capabilities", json!({})),
        ("/capabilities/completeness", json!("unknown")),
        ("/capabilities/completeness", json!("estimated")),
        ("/capabilities/tasks", json!(["chat", "chat"])),
    ] {
        let mut input = valid.clone();
        *input.pointer_mut(path).unwrap() = value;
        assert!(CreateModel::parse(input).is_err(), "{path}");
    }
    for (provider, parameters) in [
        (json!(null), json!({})),
        (json!("openai"), json!({"max_tokens":1,"stop":["done"]})),
    ] {
        let mut input = valid.clone();
        input["model_configuration"]["provider"] = provider;
        input["model_configuration"]["parameters"] = parameters.clone();
        let parsed = CreateModel::parse(input).unwrap();
        assert_eq!(parsed.fields.model_configuration.parameters, parameters);
    }
}

#[test]
fn compute_registration_and_immutable_snapshots_have_distinct_requirements() {
    let examples = compute_examples();
    let registration = &examples["registration_create"];
    CreateCompute::parse(registration.clone()).unwrap();
    assert!(UpdateCompute::parse(registration.clone()).is_err());
    for (path, value) in [
        ("", json!(null)),
        ("/idempotency_key", json!("")),
        ("/display_name", json!(" ")),
        (
            "/configuration",
            json!({"image":"https://example.test/image"}),
        ),
        ("/capabilities/completeness", json!("unknown")),
    ] {
        let mut input = registration.clone();
        *input.pointer_mut(path).unwrap() = value;
        assert!(CreateCompute::parse(input).is_err(), "{path}");
    }
    let artifact = &examples["two_harnesses"][0];
    let manifest = &artifact["compute_manifest"];
    let default = &artifact["default_compute_id"];
    compute::validate_manifest(manifest, default).unwrap();
    assert!(compute::validate_manifest(manifest, &Value::Null).is_err());
    for invalid in [
        Value::Null,
        json!([{"compute_id":default}]),
        json!([{"compute_id":null,"snapshot":manifest[0]["snapshot"]}]),
        json!([{"compute_id":default,"snapshot":registration}]),
    ] {
        assert!(compute::validate_manifest(&invalid, default).is_err());
    }
}

#[test]
fn complete_observations_require_a_sandbox_backend_version_and_image_digest() {
    let observed = json!({
        "compute_id": Uuid::new_v4(),"backend":"apple-container","binding_ref":"binding:local",
        "configuration":{},"backend_version":"1.0","image_identity":format!("sha256:{}", "a".repeat(64)),
        "sandbox_id":Uuid::new_v4(),"runner_ref":"runner:local","completeness":"complete","provenance":"observed",
    });
    let validate = |value| {
        serde_json::from_value::<ActualCompute>(value)
            .unwrap()
            .validate()
    };
    validate(observed.clone()).unwrap();
    for (key, value) in [
        ("compute_id", json!(Uuid::nil())),
        ("runner_ref", json!(" ")),
        ("provenance", json!("inferred")),
        ("backend_version", json!("bad version")),
        ("sandbox_id", Value::Null),
        ("image_identity", Value::Null),
    ] {
        let mut input = observed.clone();
        input[key] = value;
        assert!(validate(input).is_err(), "{key}");
    }
}

#[test]
fn model_pins_must_be_complete_and_compatible_with_the_runner() {
    let examples: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/harness-models-multimodel-artifacts.example.json"
    ))
    .unwrap();
    let artifact = &examples[1];
    let selected = model_runtime::selection(artifact, None).unwrap().unwrap();
    let id = serde_json::from_value(selected["model_id"].clone()).unwrap();
    let snapshot = &selected["snapshot"];
    assert!(model_runtime::pinned(artifact, Some(id), None).is_err());
    assert!(model_runtime::pinned(artifact, None, Some(snapshot.clone())).is_err());
    for (field, value) in [
        ("provider", json!("bad name")),
        ("version", json!("future")),
        ("parameters", json!({"top_k":2})),
    ] {
        let mut input = snapshot.clone();
        input["model_configuration"]["provider"] = json!("ollama");
        input["model_configuration"][field] = value;
        assert!(model_runtime::compatible(&input).is_err(), "{field}");
    }
}

#[tokio::test]
async fn visibility_hides_nested_private_bindings_and_preserves_user_text() {
    let mut record = json!({
        "model_snapshot":{"model_configuration":{"provider":"private","model":"internal"},"source":"private","source_model_id":"internal","connection_ref":"connection:private","description":"private"},
        "compute_snapshot":{"backend":"private","binding_ref":"binding:private","display_name":"private"},
        "model_configuration":null,"description":"Use private resources"
    });
    public_providers::Visibility::new(vec![])
        .unwrap()
        .with_managed_label("Workspace compute")
        .scope(async { public_providers::snapshot(&mut record) })
        .await;
    assert_eq!(
        record,
        json!({
            "model_snapshot":{"model_configuration":{"provider":"magicmtn"}},
            "compute_snapshot":{"backend":"magicmtn","display_name":"Workspace compute"},
            "model_configuration":null,"description":"Use private resources"
        })
    );
}

#[test]
fn frozen_artifacts_reject_invalid_provenance_and_interactive_configuration() {
    use magicmtn_contracts::artifacts::{self, ArtifactV1};
    let examples: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/harness-models-multimodel-artifacts.example.json"
    ))
    .unwrap();
    let interactive = &examples[1];
    ArtifactV1::parse(interactive).unwrap();
    for (path, value) in [
        ("/harness_id", json!(Uuid::nil())),
        ("/prompt_provenance/kind", json!("unknown")),
        (
            "/runtime_configuration/sandbox_image",
            json!("invalid image"),
        ),
        ("/tool_manifest/0/function/name", json!("unsupported")),
    ] {
        let mut artifact = interactive.clone();
        *artifact.pointer_mut(path).unwrap() = value;
        artifact["artifact_digest"] = json!(artifacts::artifact_digest(&artifact).unwrap());
        assert!(ArtifactV1::parse(&artifact).is_err(), "{path}");
    }
    let mut snapshot = interactive["model_manifest"][0]["snapshot"].clone();
    snapshot["model_configuration"]["parameters"] = json!({"stop":["one","two"]});
    artifacts::validate_snapshot(&snapshot).unwrap();
    for (path, value) in [
        ("/connection_ref", json!("bad reference")),
        ("/capabilities/completeness", json!("guessed")),
        (
            "/model_configuration/parameters/stop/1",
            json!("https://example.test"),
        ),
    ] {
        let mut input = snapshot.clone();
        *input.pointer_mut(path).unwrap() = value;
        assert!(artifacts::validate_snapshot(&input).is_err(), "{path}");
    }
}
