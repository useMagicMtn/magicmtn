#![cfg(feature = "postgres-tests")]

use axum::{
    body::{to_bytes, Body},
    http::Request,
    Extension,
};
use magicmtn_engine::{
    library::installed_provider,
    provider_connections::{self as connections, CloudDefaults, ConnectionState},
    provider_credentials::{self, CredentialBundle, CredentialSource},
    public_providers::Visibility,
    workspace::{self, WorkspaceContext},
};
use magicmtn_provider_framework::host::{Registry, Release};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::{env, fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tower::ServiceExt;
use uuid::Uuid;

const PROVIDERS: &[&str] = &[
    "modal",
    "aws",
    "e2b",
    "boat",
    "fireworks",
    "baseten",
    "google",
    "fixture",
];

fn registry(root: &Path) -> anyhow::Result<Registry> {
    let script = root.join("provider");
    let code = r#"#!/bin/sh
IFS= read -r frame || exit 1
case "$frame" in
  *'"verify_account":true'*) printf '%s\n' '{"id":1,"protocol_version":2,"provider":"fixture","outcome":{"ok":{"kind":"verified_account","value":"primary"}}}' ;;
  *) exit 1 ;;
esac
"#;
    fs::write(&script, code)?;
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700))?;
    let mut releases = Vec::new();
    for &name in PROVIDERS
        .iter()
        .chain(["ollama", "openai-compatible", "remote"].iter())
    {
        let mut manifest = json!({"manifest_version":1,"provider_version":"1.0.0","capabilities":{
            "inference_tasks":["chat"], "sandbox_operations":[], "editable_surfaces":[],
            "observe":false,"evaluate":false,"deploy":false}});
        if name == "modal" || name == "fixture" {
            manifest["capabilities"]["sandbox_operations"] =
                json!(["create", "exec_bounded", "terminate"]);
            manifest["capabilities"]["egress"] = json!(true);
        }
        if name == "fixture" {
            manifest["credential"] = json!({"fields":["TOKEN"]});
        }
        releases.push(serde_json::from_value::<Release>(json!({
            "package":{"name":name,"version":"1.0.0","protocol_version":if name=="fixture"{2}else{1},
                "os":env::consts::OS,"arch":env::consts::ARCH,"sha256":hex::encode(Sha256::digest(code))},
            "manifest":manifest,"active":true,"executable":(name!="remote").then_some(&script)
        }))?);
    }
    Registry::from_releases(releases)
}

struct Source;
#[axum::async_trait]
impl CredentialSource for Source {
    async fn load(&self) -> anyhow::Result<CredentialBundle> {
        Ok(CredentialBundle {
            version: "1".into(),
            values: provider_credentials::parse_bundle(br#"{"TOKEN":"fixture"}"#)?,
        })
    }
}

// This test has its own integration binary so its deployment settings are process-local.
#[sqlx::test(migrations = false)]
async fn managed_defaults_preserve_workspace_choices_and_pin_accounts(
    pool: PgPool,
) -> anyhow::Result<()> {
    magicmtn_local::initialize(&pool).await?;
    let root = tempfile::tempdir()?;
    let registry = registry(root.path())?;
    let org = workspace::current(&pool).await?;
    let defaults = "MAGICMTN_CLOUD_DEFAULT_PROVIDERS";
    let credentials = "MAGICMTN_MANAGED_CREDENTIALS";
    env::remove_var(defaults);
    assert!(CloudDefaults::from_environment(&registry)?.is_none());
    env::set_var(defaults, json!(PROVIDERS).to_string());
    env::set_var("MAGICMTN_DEPLOYMENT_MODE", "local");
    assert!(CloudDefaults::from_environment(&registry).is_err());
    env::set_var("MAGICMTN_DEPLOYMENT_MODE", "container");
    let mut profiles = json!({});
    for &provider in PROVIDERS {
        profiles[format!("managed:{provider}")] =
            json!({"provider":provider,"secret_env":"MAGICMTN_SECRET_FIXTURE"});
    }
    profiles["managed:fixture"] = json!({"provider":"fixture","provider_account":"primary"});
    profiles["managed:aws"] = json!({"provider":"aws","workload_role":true,"configuration":{
        "AWS_REGION":"us-east-2","MAGICMTN_AWS_BEDROCK_ROLE_ARN":"fixture-role"
    }});
    env::set_var(credentials, profiles.to_string());
    env::remove_var("MAGICMTN_SECRET_FIXTURE");
    assert!(CloudDefaults::from_environment(&registry).is_err());
    env::set_var("MAGICMTN_SECRET_FIXTURE", r#"{"TOKEN":"example"}"#);
    env::set_var("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/fixture");
    for invalid in ["[]", r#"["modal","modal"]"#, "{}"] {
        env::set_var(defaults, invalid);
        assert!(CloudDefaults::from_environment(&registry).is_err());
    }
    env::set_var(defaults, json!(PROVIDERS).to_string());
    let catalog = CloudDefaults::from_environment(&registry)?.unwrap();
    assert!(connections::default_sandbox(&pool, "desktop")
        .await?
        .is_none());
    catalog.ensure_workspace(&pool, org).await?;
    catalog.ensure_workspace(&pool, org).await?;
    let modal = connections::default_sandbox(&pool, "desktop")
        .await?
        .unwrap();
    assert_eq!(modal.pin.name, "modal");
    assert_eq!(connections::environment(&modal)?.values["TOKEN"], "example");
    for invalid in ["not json", r#"{"PATH":"other"}"#] {
        env::set_var("MAGICMTN_SECRET_FIXTURE", invalid);
        assert!(connections::environment(&modal).is_err());
    }
    env::remove_var("MAGICMTN_SECRET_FIXTURE");
    assert!(connections::environment(&modal).is_err());
    env::set_var("MAGICMTN_SECRET_FIXTURE", r#"{"TOKEN":"example"}"#);
    let aws = connections::by_ref(&pool, org, "connection:cloud-aws", "aws").await?;
    let environment = connections::environment(&aws)?;
    assert_eq!(environment.values["AWS_DEFAULT_REGION"], "us-east-2");
    assert_eq!(
        environment.values["AWS_CONTAINER_CREDENTIALS_RELATIVE_URI"],
        "/fixture"
    );
    assert!(!environment.values.contains_key("TOKEN"));
    assert!(connections::ensure_sandbox(&aws).is_err());
    assert_eq!(
        installed_provider(&pool, &registry, "aws", Some(org))
            .await?
            .pin(),
        aws.pin
    );
    assert_eq!(
        installed_provider(&pool, &registry, "aws", None)
            .await?
            .pin(),
        aws.pin
    );
    assert!(
        installed_provider(&pool, &registry, "aws", Some(Uuid::new_v4()))
            .await
            .is_err()
    );
    let mut tx = pool.begin().await?;
    let found =
        connections::by_ref_in(&mut tx, org, "binding:connection:cloud-modal", "modal").await?;
    assert_eq!(found.connection_id, modal.connection_id);
    let direct = connections::by_ref_in(&mut tx, org, "connection:cloud-modal", "modal").await?;
    assert_eq!(direct.connection_id, found.connection_id);
    tx.commit().await?;

    sqlx::query("UPDATE organization_providers SET status='disabled' WHERE provider='boat'")
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE provider_connections SET display_name='Custom' WHERE provider='modal'")
        .execute(&pool)
        .await?;
    CloudDefaults::from_environment(&registry)?
        .unwrap()
        .ensure_workspace(&pool, org)
        .await?;
    assert!(installed_provider(&pool, &registry, "boat", Some(org))
        .await
        .is_err());
    let app = connections::router(ConnectionState {
        pool: pool.clone(),
        registry: registry.clone(),
    })
    .layer(Extension(WorkspaceContext {
        id: org,
        pool: pool.clone(),
    }));
    let app = Visibility::new(vec!["modal".into(), "fixture".into()])?.apply(app);
    let response = app
        .oneshot(Request::get("/v1/provider-connections").body(Body::empty())?)
        .await?;
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await?)?;
    assert_eq!(body["connections"].as_array().unwrap().len(), 2);
    assert_eq!(body["connections"][0]["display_name"], "Custom");
    assert_eq!(body["managed_profiles"].as_array().unwrap().len(), 1);
    assert_eq!(body["managed_profiles"][0]["provider"], "modal");
    assert!(!body.to_string().contains("MAGICMTN_SECRET_FIXTURE"));

    let binding = connections::by_ref(&pool, org, "connection:cloud-fixture", "fixture").await?;
    // A deployment without admitted credentials must leave no pending resource.
    use magicmtn_engine::inference_resources::{self, ResourceState};
    let resources = inference_resources::router(ResourceState {
        pool: pool.clone(),
        registry: registry.clone(),
    });
    let key = Uuid::new_v4();
    let launch = json!({"idempotency_key":key,"connection_id":binding.connection_id,"specification":{"name":"example","model":"example","configuration":{}}});
    let response = Visibility::new(vec!["fixture".into()])?
        .apply(resources)
        .oneshot(
            Request::post("/v1/inference-resources")
                .header("content-type", "application/json")
                .body(Body::from(launch.to_string()))?,
        )
        .await?;
    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
    let pending: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM inference_resources WHERE id=$1)")
            .bind(key)
            .fetch_one(&pool)
            .await?;
    assert!(!pending);
    let ttl = Duration::from_secs(60);
    assert!(
        provider_credentials::refresh(&registry, &binding, &Source, "other", ttl)
            .await
            .is_err()
    );
    let mut second = binding.clone();
    second.connection_id = Uuid::new_v4();
    let mut bindings = [binding, second];
    for _ in 0..2 {
        provider_credentials::refresh_bindings(&registry, &bindings, &Source, "primary", ttl)
            .await?;
        for binding in &bindings {
            registry.admit_credential(&provider_credentials::reference(binding)?, &binding.pin)?;
        }
    }
    failed_credential_startup(&pool, &registry, bindings[0].connection_id).await?;
    bindings[1]
        .configuration
        .insert("REGION".into(), "other".into());
    assert!(
        provider_credentials::refresh_bindings(&registry, &bindings, &Source, "primary", ttl)
            .await
            .is_err()
    );
    bindings[1].runner_id = Some(Uuid::new_v4());
    assert!(provider_credentials::reference(&bindings[1]).is_err());
    reject_unsafe_connections(&pool, &registry).await?;
    for (provider, key) in [
        ("firecracker", "MAGICMTN_FIRECRACKER_IMAGES"),
        ("boat", "MAGICMTN_BOAT_INFERENCE_PORT"),
        ("exe", "MAGICMTN_EXE_POOL"),
        ("openai-compatible", "MAGICMTN_OPENAI_BASE_URL"),
    ] {
        env::set_var(key, "example");
        let config = connections::local_configuration(provider);
        assert_eq!(config[key], "example");
        assert!(!config.contains_key("MAGICMTN_SECRET_FIXTURE"));
    }
    check_local_environment(modal)?;
    registry.shutdown().await;
    Ok(())
}

async fn reject_unsafe_connections(pool: &PgPool, registry: &Registry) -> anyhow::Result<()> {
    let providers = ["modal", "fixture", "ollama", "openai-compatible", "remote"];
    let app = Visibility::new(providers.map(String::from).to_vec())?.apply(connections::router(
        ConnectionState {
            pool: pool.clone(),
            registry: registry.clone(),
        },
    ));
    let mut profiles: Value = serde_json::from_str(&env::var("MAGICMTN_MANAGED_CREDENTIALS")?)?;
    profiles["managed:other-modal"] = json!({"provider":"modal","provider_account":"primary"});
    profiles["managed:openai-compatible"] =
        json!({"provider":"openai-compatible","secret_env":"MAGICMTN_SECRET_FIXTURE"});
    env::set_var("MAGICMTN_MANAGED_CREDENTIALS", profiles.to_string());
    for (name, extra) in [
        ("modal", json!({"credential_ref":"managed:other-modal"})),
        ("modal", json!({"credential_ref":"local:modal"})),
        ("modal", json!({"credential_ref":"managed:aws"})),
        (
            "modal",
            json!({"runner_id":Uuid::new_v4(),"credential_ref":"managed:modal"}),
        ),
        ("modal", json!({"configuration":{"UNDECLARED":"value"}})),
        (
            "modal",
            json!({"configuration":{"MAGICMTN_MODAL_APP":"\u{0}"}}),
        ),
        ("fixture", json!({"credential_ref":"managed:fixture"})),
        ("ollama", json!({})),
        ("remote", json!({})),
        (
            "openai-compatible",
            json!({"configuration":{"MAGICMTN_OPENAI_BASE_URL":"https://example.test"}}),
        ),
    ] {
        let mut body = json!({"display_name":"Blocked","provider":name,"version":"1.0.0"});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let response = app
            .clone()
            .oneshot(
                Request::post("/v1/provider-connections")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))?,
            )
            .await?;
        assert_eq!(
            response.status(),
            axum::http::StatusCode::CONFLICT,
            "{body}"
        );
    }
    for invalid in [json!(["remote"]), json!(["aws"]), json!(["fixture"])] {
        env::set_var("MAGICMTN_CLOUD_DEFAULT_PROVIDERS", invalid.to_string());
        profiles["managed:aws"]["configuration"]["AWS_REGION"] = json!("other");
        profiles["managed:fixture"]["configuration"] = json!({"TOKEN":"invalid"});
        env::set_var("MAGICMTN_MANAGED_CREDENTIALS", profiles.to_string());
        assert!(CloudDefaults::from_environment(registry).is_err());
    }
    Ok(())
}

fn check_local_environment(mut binding: connections::Binding) -> anyhow::Result<()> {
    binding.credential_ref = Some("local:modal".into());
    assert!(connections::environment(&binding).is_err());
    env::set_var("MAGICMTN_DEPLOYMENT_MODE", "local");
    env::set_var("MAGICMTN_MXC_STATE_DIR", "fixture-state");
    env::set_var("PYTHONPATH", "fixture-python");
    for (name, key) in [
        ("aws", "AWS_PROFILE"),
        ("fireworks", "FIREWORKS_API_KEY"),
        ("baseten", "BASETEN_API_KEY"),
        ("modal", "MODAL_TOKEN_ID"),
        ("boat", "BOAT_API_KEY"),
        ("exe", "MAGICMTN_EXE_API_TOKEN"),
        ("openai-compatible", "OPENAI_API_KEY"),
        ("apple-container", "MAGICMTN_MXC_STATE_DIR"),
    ] {
        binding.pin.name = name.into();
        binding.credential_ref = Some(format!("local:{name}"));
        env::set_var(key, "fixture");
        let values = connections::environment(&binding)?.values;
        assert_eq!(values[key], "fixture");
        assert_eq!(values["PYTHONPATH"], "fixture-python");
        assert!(!values.contains_key("MAGICMTN_SECRET_FIXTURE"));
        if name == "apple-container" {
            assert!(values["PATH"].contains("/usr/bin"));
            assert!(!values.contains_key("OPENAI_API_KEY"));
        }
    }
    binding.credential_mode = "byok".into();
    assert!(connections::environment(&binding).is_err());
    Ok(())
}

async fn failed_credential_startup(
    pool: &PgPool,
    registry: &Registry,
    connection_id: Uuid,
) -> anyhow::Result<()> {
    use magicmtn_engine::sandboxes::{self, LocalPolicy, SandboxState};
    let id = Uuid::new_v4();
    let state = SandboxState {
        pool: pool.clone(),
        registry: registry.clone(),
    };
    let body = serde_json::from_value(
        json!({"provider":"fixture","connection_id":connection_id,"template":"image:fixture","idempotency_key":id}),
    )?;
    // The fixture verifies the account but exits before accepting a launch.
    let failure = sandboxes::create_record(state, body, None, &LocalPolicy { ttl_seconds: 60 })
        .await
        .unwrap_err();
    assert_eq!(
        failure.0,
        axum::http::StatusCode::SERVICE_UNAVAILABLE,
        "{failure:?}"
    );
    let (status, reason): (String, String) =
        sqlx::query_as("SELECT status,failure_reason FROM sandboxes WHERE id=$1")
            .bind(id)
            .fetch_one(pool)
            .await?;
    assert_eq!(status, "failed");
    assert_eq!(reason, "provider credential unavailable");
    Ok(())
}
