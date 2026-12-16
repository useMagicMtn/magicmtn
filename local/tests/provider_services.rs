#![cfg(feature = "postgres-tests")]

use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
    Router,
};
use magicmtn_engine::{
    inference_resources::{self, ResourceState},
    provider_connections::{self, Binding, ConnectionState},
    provider_runners::{self, RunnerState},
};
use magicmtn_provider_framework::host::{Registry, Release};
use magicmtn_sdk::plugin::{Operation, Value as ProviderValue};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

const PROVIDERS: [&str; 2] = ["ollama", "apple-container"];

fn registry(directory: &std::path::Path) -> anyhow::Result<Registry> {
    use std::os::unix::fs::PermissionsExt;
    let script = directory.join("provider");
    let manifest = json!({"manifest_version":1,"provider_version":"0.1.0","capabilities":{
        "inference_tasks":["chat"],"inference_models":[{"id":"alpha","name":"Alpha","context_window":8192,"max_tokens":1024}],
        "inference_deployment_operations":["create","status","start","stop","delete"],
        "egress":true,"sandbox_operations":["create","status","exec_bounded","terminate"],"editable_surfaces":[],"observe":false,"evaluate":false,"deploy":false}});
    let code = format!(
        r#"#!/usr/bin/env python3
import json,sys,pathlib
manifest=json.loads({manifest})
for line in sys.stdin:
    request=json.loads(line)
    op=request['operation']['name']
    with open({events},'a') as log: log.write(op+'\n')
    if op=='describe': result={{'kind':'description','value':manifest}}
    elif op.startswith('inference_deployment_'):
        state={{'create':'stopped','start':'ready','stop':'stopped','delete':'deleted','status':'ready'}}[op.removeprefix('inference_deployment_')]
        result={{'kind':'inference_deployment','value':{{'resource':{{'provider_id':'resource-alpha'}},'model':'alpha','inference_model':'alpha','state':state,'ready_replicas':1}}}}
    else: result={{'kind':'done'}}
    print(json.dumps({{'id':request['id'],'protocol_version':1,'provider':request['provider'],'outcome':{{'ok':result}}}}),flush=True)
    if op=='shutdown': break
"#,
        manifest = serde_json::to_string(&manifest.to_string())?,
        events = serde_json::to_string(&directory.join("events"))?
    );
    std::fs::write(&script, &code)?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))?;
    let releases = PROVIDERS.into_iter().map(|name| {
        serde_json::from_value::<Release>(json!({"package":{"name":name,"version":"0.1.0","protocol_version":1,"os":std::env::consts::OS,"arch":std::env::consts::ARCH,"sha256":hex::encode(ring::digest::digest(&ring::digest::SHA256,code.as_bytes()).as_ref())},"manifest":manifest,"active":true,"executable":script}))
    }).collect::<Result<Vec<_>,_>>()?;
    Registry::from_releases(releases)
}

async fn request(
    app: &Router,
    method: &str,
    path: &str,
    body: Value,
    token: Option<&str>,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json");
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let response = magicmtn_engine::public_providers::Visibility::new(
        PROVIDERS.into_iter().map(String::from).collect(),
    )
    .unwrap()
    .apply(app.clone())
    .oneshot(request.body(Body::from(body.to_string())).unwrap())
    .await
    .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes))),
    )
}

async fn connection(pool: &PgPool, registry: &Registry, provider: &str) -> Binding {
    let app = provider_connections::router(ConnectionState {
        pool: pool.clone(),
        registry: registry.clone(),
    });
    let (status, value) = request(
        &app,
        "POST",
        "/v1/provider-connections",
        json!({"display_name":"Fixture","provider":provider,"version":"0.1.0"}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    serde_json::from_value(value).unwrap()
}

#[sqlx::test(migrations = false)]
async fn connections_preserve_generations_preferences_and_catalogs(
    pool: PgPool,
) -> anyhow::Result<()> {
    magicmtn_local::initialize(&pool).await?;
    let directory = tempfile::tempdir()?;
    let registry =
        registry(directory.path())?.with_model_catalog_directory(directory.path().join("catalog"));
    let binding = connection(&pool, &registry, "apple-container").await;
    let app = provider_connections::router(ConnectionState {
        pool: pool.clone(),
        registry: registry.clone(),
    });
    let (status, list) = request(&app, "GET", "/v1/provider-connections", json!(null), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["connections"].as_array().unwrap().len(), 1);
    assert_eq!(
        provider_connections::default_sandbox(&pool, "desktop")
            .await?
            .unwrap()
            .connection_id,
        binding.connection_id
    );
    assert_eq!(
        provider_connections::by_ref(
            &pool,
            binding.organization_id,
            &binding.connection_ref,
            "apple-container"
        )
        .await?
        .generation,
        1
    );
    assert!(provider_connections::by_ref(
        &pool,
        Uuid::new_v4(),
        &binding.connection_ref,
        "apple-container"
    )
    .await
    .is_err());
    let mut input = json!({"display_name":"Updated","provider":"apple-container","version":"0.1.0","expected_generation":1,"configuration":{"MAGICMTN_APPLE_CONTAINER_NETWORK":"default"}});
    let path = format!("/v1/provider-connections/{}", binding.connection_id);
    let (status, updated) = request(&app, "PATCH", &path, input.clone(), None).await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["generation"], 2);
    assert_eq!(
        request(&app, "PATCH", &path, input.clone(), None).await.0,
        StatusCode::CONFLICT
    );
    input["expected_generation"] = json!(2);
    input["configuration"] = json!({"OLLAMA_API_KEY":"secret"});
    assert_eq!(
        request(&app, "PATCH", &path, input.clone(), None).await.0,
        StatusCode::CONFLICT
    );
    input["configuration"] = json!({});
    input["display_name"] = json!("\ninvalid");
    assert_eq!(
        request(&app, "PATCH", &path, input.clone(), None).await.0,
        StatusCode::CONFLICT
    );
    let preference = json!({"sandbox_connection_id":binding.connection_id});
    assert_eq!(
        request(
            &app,
            "PUT",
            "/v1/provider-preferences/default",
            preference,
            None
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        request(
            &app,
            "GET",
            "/v1/provider-preferences/default",
            json!(null),
            None
        )
        .await
        .1["sandbox_connection_id"],
        json!(binding.connection_id)
    );
    assert_eq!(
        request(
            &app,
            "POST",
            &format!("{path}/models/refresh"),
            json!({}),
            None
        )
        .await
        .0,
        StatusCode::OK
    );
    let models: i64 = sqlx::query_scalar("SELECT count(*) FROM tenant_models")
        .fetch_one(&pool)
        .await?;
    assert!(models > 0);
    let model_id: Uuid = sqlx::query_scalar("SELECT id FROM tenant_models ORDER BY id LIMIT 1")
        .fetch_one(&pool)
        .await?;
    sqlx::query("UPDATE tenant_models SET status='disabled' WHERE id=$1")
        .bind(model_id)
        .execute(&pool)
        .await?;
    let refreshed = request(
        &app,
        "POST",
        &format!("{path}/models/refresh"),
        json!({}),
        None,
    )
    .await;
    assert_eq!(refreshed.0, StatusCode::OK, "{}", refreshed.1);
    let retained: (Uuid, String) =
        sqlx::query_as("SELECT id,status FROM tenant_models ORDER BY id LIMIT 1")
            .fetch_one(&pool)
            .await?;
    assert_eq!(retained, (model_id, "disabled".into()));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tenant_models")
            .fetch_one(&pool)
            .await?,
        models
    );

    provider_connections::bootstrap_local(&pool, &registry).await?;
    provider_connections::validate_catalog_references(&pool, &registry).await?;
    assert!(provider_connections::validate_catalog_references(
        &pool,
        &Registry::from_releases(vec![])?
    )
    .await
    .is_err());
    registry.shutdown().await;
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn inference_resources_replay_create_and_fence_transitions(
    pool: PgPool,
) -> anyhow::Result<()> {
    magicmtn_local::initialize(&pool).await?;
    let directory = tempfile::tempdir()?;
    let registry = registry(directory.path())?;
    let binding = connection(&pool, &registry, "ollama").await;
    let app = inference_resources::router(ResourceState {
        pool: pool.clone(),
        registry: registry.clone(),
    });
    let id = Uuid::new_v4();
    let body = json!({"connection_id":binding.connection_id,"specification":{"name":"user-name","model":"alpha","configuration":{}},"idempotency_key":id});
    let (status, created) =
        request(&app, "POST", "/v1/inference-resources", body.clone(), None).await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["state"], "stopped");
    assert_eq!(created["resource_name"], format!("mm-{}", id.simple()));
    assert_eq!(
        request(&app, "POST", "/v1/inference-resources", body.clone(), None)
            .await
            .1["id"],
        json!(id)
    );
    let events = std::fs::read_to_string(directory.path().join("events"))?;
    assert_eq!(
        events
            .lines()
            .filter(|op| *op == "inference_deployment_create")
            .count(),
        1
    );
    let base = format!("/v1/inference-resources/{id}");
    for (operation, state) in [
        ("start", "active"),
        ("status", "active"),
        ("stop", "stopped"),
        ("delete", "deleted"),
    ] {
        let (status, value) = request(
            &app,
            "POST",
            &format!("{base}/{operation}"),
            json!({}),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(value["state"], state);
    }
    assert_eq!(
        request(&app, "POST", &format!("{base}/start"), json!({}), None)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        request(&app, "POST", &format!("{base}/unknown"), json!({}), None)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        request(&app, "GET", "/v1/inference-resources", json!(null), None)
            .await
            .1["resources"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    registry.shutdown().await;
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn runners_authenticate_claim_once_and_fence_results(pool: PgPool) -> anyhow::Result<()> {
    magicmtn_local::initialize(&pool).await?;
    let directory = tempfile::tempdir()?;
    let registry = registry(directory.path())?;
    let mut binding = connection(&pool, &registry, "apple-container").await;
    let app = provider_runners::router(RunnerState { pool: pool.clone() });
    assert_eq!(
        request(
            &app,
            "POST",
            "/v1/provider-runners",
            json!({"display_name":"  "}),
            None
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    let (status, runner) = request(
        &app,
        "POST",
        "/v1/provider-runners",
        json!({"display_name":"Mac"}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{runner}");
    let id: Uuid = serde_json::from_value(runner["id"].clone())?;
    let token = runner["token"].as_str().unwrap();
    binding.runner_id = Some(id);
    assert_eq!(
        request(
            &app,
            "POST",
            "/v1/provider-runner/heartbeat",
            json!({}),
            None
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        request(
            &app,
            "POST",
            "/v1/provider-runner/heartbeat",
            json!({}),
            Some("wrong")
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        request(
            &app,
            "POST",
            "/v1/provider-runner/heartbeat",
            json!({}),
            Some(token)
        )
        .await
        .0,
        StatusCode::OK
    );
    let list = request(&app, "GET", "/v1/provider-runners", json!(null), None)
        .await
        .1;
    assert_eq!(list["runners"][0]["display_name"], "Mac");
    assert!(list["runners"][0].get("token").is_none());
    let pool2 = pool.clone();
    let binding2 = binding.clone();
    let task = tokio::spawn(async move {
        provider_runners::dispatch(
            &pool2,
            &binding2,
            "test",
            Operation::SandboxTerminate {
                sandbox: magicmtn_sdk::ProviderSandbox {
                    provider_id: "fixture".into(),
                    metadata: Some(json!({})),
                    status: None,
                    create_time_ms: None,
                },
            },
            Duration::from_secs(5),
        )
        .await
    });
    let mut job = Value::Null;
    for _ in 0..50 {
        job = request(
            &app,
            "POST",
            "/v1/provider-runner/claim",
            json!({}),
            Some(token),
        )
        .await
        .1["job"]
            .clone();
        if !job.is_null() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!job.is_null());
    assert!(request(
        &app,
        "POST",
        "/v1/provider-runner/claim",
        json!({}),
        Some(token)
    )
    .await
    .1["job"]
        .is_null());
    let path = format!(
        "/v1/provider-runner/jobs/{}/result",
        job["id"].as_str().unwrap()
    );
    let mut result = json!({"lease_token":Uuid::new_v4(),"outcome":{"ok":{"kind":"done"}}});
    assert_eq!(
        request(&app, "POST", &path, result.clone(), Some(token))
            .await
            .0,
        StatusCode::CONFLICT
    );
    result["lease_token"] = job["lease_token"].clone();
    assert_eq!(
        request(&app, "POST", &path, result.clone(), Some(token))
            .await
            .0,
        StatusCode::OK
    );
    assert!(matches!(task.await??, ProviderValue::Done));
    assert_eq!(
        request(&app, "POST", &path, result, Some(token)).await.0,
        StatusCode::CONFLICT
    );
    assert!(provider_runners::dispatch(
        &pool,
        &binding,
        "timeout",
        Operation::Shutdown,
        Duration::from_millis(1)
    )
    .await
    .is_err());
    let state: String =
        sqlx::query_scalar("SELECT state FROM provider_rpc_jobs WHERE scope='timeout'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(state, "failed");
    assert_eq!(
        request(
            &app,
            "POST",
            &format!("/v1/provider-runners/{id}/revoke"),
            json!({}),
            None
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        request(
            &app,
            "POST",
            "/v1/provider-runner/heartbeat",
            json!({}),
            Some(token)
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert!(provider_runners::dispatch(
        &pool,
        &binding,
        "offline",
        Operation::Shutdown,
        Duration::from_millis(1)
    )
    .await
    .is_err());
    registry.shutdown().await;
    Ok(())
}
