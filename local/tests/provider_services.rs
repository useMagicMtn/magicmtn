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
    use magicmtn_engine::workspace::WorkspaceState;
    let app = inference_resources::router(
        ResourceState {
            pool: pool.clone(),
            registry: registry.clone(),
        }
        .with_pool(pool.clone()),
    );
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
    // A restart between receipt persistence and updating the resource must not create a second deployment.
    let operation = Operation::InferenceDeploymentCreate {
        spec: serde_json::from_value(body["specification"].clone())?,
    };
    let replay = provider_connections::dispatch(
        &pool,
        &registry,
        &binding,
        &format!("inference:{id}"),
        operation,
        Duration::from_secs(5),
        false,
    )
    .await?;
    assert!(matches!(replay, ProviderValue::InferenceDeployment(_)));
    for (reported, expected) in [
        ("ready", "active"),
        ("failed", "failed"),
        ("deleted", "deleted"),
        ("stopped", "stopped"),
    ] {
        sqlx::query("UPDATE inference_resources SET state='uncertain', provider_id=NULL, snapshot=NULL, last_error='interrupted' WHERE id=$1")
            .bind(id).execute(&pool).await?;
        sqlx::query("UPDATE provider_resource_receipts SET result=jsonb_set(result,'{value,state}',$1) WHERE scope=$2")
            .bind(json!(reported)).bind(format!("inference:{id}")).execute(&pool).await?;
        magicmtn_engine::sandbox_lifecycle::recover_received_resources(&pool).await?;
        let row: Value =
            sqlx::query_scalar("SELECT to_jsonb(i) FROM inference_resources i WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(row["state"], expected);
        assert_eq!(row["provider_id"], "resource-alpha");
        assert!(row["last_error"].is_null());
    }
    let base = format!("/v1/inference-resources/{id}");
    let status_path = format!("{base}/status");
    for (provider_id, expected) in [
        (None, StatusCode::CONFLICT),
        (Some("different"), StatusCode::CONFLICT),
    ] {
        sqlx::query("UPDATE inference_resources SET provider_id=$1 WHERE id=$2")
            .bind(provider_id)
            .bind(id)
            .execute(&pool)
            .await?;
        assert_eq!(
            request(&app, "POST", &status_path, json!({}), None).await.0,
            expected
        );
    }
    sqlx::query("UPDATE inference_resources SET provider_id='resource-alpha' WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await?;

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
    // A provider outage during a fresh deployment must leave a reconcilable record.
    let missing = Uuid::new_v4();
    std::fs::remove_file(directory.path().join("provider"))?;
    let mut launch = body;
    launch["idempotency_key"] = json!(missing);
    assert_eq!(
        request(
            &app,
            "POST",
            "/v1/inference-resources",
            launch.clone(),
            None
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    let (_, saved) = request(&app, "POST", "/v1/inference-resources", launch, None).await;
    assert_eq!(saved["state"], "uncertain");
    assert!(saved["last_error"]
        .as_str()
        .unwrap()
        .contains("inspect before retry"));
    registry.shutdown().await;
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn runners_authenticate_claim_once_and_fence_results(pool: PgPool) -> anyhow::Result<()> {
    magicmtn_local::initialize(&pool).await?;
    let directory = tempfile::tempdir()?;
    let registry = registry(directory.path())?;
    let mut binding = connection(&pool, &registry, "apple-container").await;
    use magicmtn_engine::workspace::WorkspaceState;
    let app = provider_runners::router(RunnerState { pool: pool.clone() }.with_pool(pool.clone()));
    let mut foreign = binding.clone();
    foreign.organization_id = Uuid::new_v4();
    assert!(
        magicmtn_engine::sandbox_storage::Store::Postgres(pool.clone())
            .validate_binding(&foreign, false)
            .await
            .is_err()
    );
    assert_eq!(
        request(
            &app,
            "POST",
            &format!("/v1/provider-runners/{}/revoke", Uuid::new_v4()),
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
    let registry2 = registry.clone();
    let task = tokio::spawn(async move {
        provider_connections::dispatch(
            &pool2,
            &registry2,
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
            true,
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

#[sqlx::test(migrations = false)]
async fn restore_session_sandbox_from_the_frozen_image_and_provider_receipt(
    pool: PgPool,
) -> anyhow::Result<()> {
    use magicmtn_engine::{
        agent::execution::ExecutionIdentity, sandbox_lifecycle::recover_received_resources,
    };
    magicmtn_local::initialize(&pool).await?;
    let directory = tempfile::tempdir()?;
    let registry = registry(directory.path())?;
    let binding = connection(&pool, &registry, "apple-container").await;
    let org = binding.organization_id;
    let harness = Uuid::new_v4();
    let revision = Uuid::new_v4();
    let deployment = Uuid::new_v4();
    let session = Uuid::new_v4();
    sqlx::query("INSERT INTO harnesses(id,name,workflow) VALUES($1,'Fixture','interactive')")
        .bind(harness)
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO harness_revisions(id,harness_id,name,model,status,surfaces,tool_manifest) VALUES($1,$2,'Fixture','alpha','draft','{}','[]')")
        .bind(revision).bind(harness).execute(&pool).await?;
    sqlx::query("INSERT INTO harness_deployments(id,harness_id,revision_id,name) VALUES($1,$2,$3,'fixture')")
        .bind(deployment).bind(harness).bind(revision).execute(&pool).await?;
    sqlx::query("INSERT INTO artifact_manifests(revision_id,artifact_digest,manifest) VALUES($1,repeat('a',64),$2)")
        .bind(revision).bind(json!({"runtime_configuration":{"sandbox_image":"image:fixture"}})).execute(&pool).await?;
    sqlx::query("INSERT INTO chat_sessions(id,created_by,first_key,first_digest,harness_id,deployment_id,revision_id,state,provider_bindings,sandbox_ttl_seconds,sandbox_expires_at) VALUES($1,'local:magicmtn','key','digest',$2,$3,$4,'ready',$5,60,now()+interval '60 seconds')")
        .bind(session).bind(harness).bind(deployment).bind(revision).bind(json!({"sandbox":binding.pin,"inference":binding.pin})).execute(&pool).await?;
    provider_connections::bootstrap_organization(&pool, &registry, org).await?;
    let receipt = json!({"kind":"sandbox","value":{"provider_id":"recovered","status":"running","metadata":null}});
    sqlx::query("INSERT INTO provider_resource_receipts(organization_id,scope,kind,binding,state,result) VALUES($1,$2,'sandbox',$3,'completed',$4)")
        .bind(org).bind(format!("session:{session}")).bind(json!(binding)).bind(receipt).execute(&pool).await?;
    for _ in 0..2 {
        recover_received_resources(&pool).await?;
    }
    let rows:Vec<Value>=sqlx::query_scalar("SELECT to_jsonb(b) FROM sandboxes b JOIN chat_sessions s ON s.sandbox_id=b.id WHERE s.id=$1")
        .bind(session).fetch_all(&pool).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["metadata"]["image"], "image:fixture");
    assert_eq!(rows[0]["ttl_seconds"], 60);
    assert_eq!(rows[0]["provider_id"], "recovered");
    assert_eq!(rows[0]["initiator_id"], session.to_string());

    let identity = ExecutionIdentity {
        harness_id: harness,
        harness_revision_id: revision,
        execution_id: Uuid::new_v4(),
        execution_context_id: Uuid::new_v4(),
    };
    sqlx::query("INSERT INTO executions(id,harness_id,harness_revision_id,integration,external_trace_id,workflow,started_at) VALUES($1,$2,$3,'fixture','trace','interactive',now())")
        .bind(identity.execution_id).bind(harness).bind(revision).execute(&pool).await?;
    sqlx::query("INSERT INTO execution_contexts(id,execution_id,sequence,effective_at,model,available_tools,tools_completeness,authorization_context) VALUES($1,$2,0,now(),$3,'[]','unknown',$4)")
        .bind(identity.execution_context_id).bind(identity.execution_id).bind(json!({"model":"alpha"})).bind(json!({"completeness":"unknown","bindings":[]})).execute(&pool).await?;
    for (trace, model, expected) in [
        ("trace", "alpha", true),
        ("trace", "unknown", true),
        ("trace", "other", false),
        ("other", "alpha", false),
    ] {
        assert_eq!(
            identity
                .matches_registered_execution(&pool, trace, model)
                .await?,
            expected
        );
    }
    // A live legacy session must not silently adopt a different sandbox release.
    let legacy = Uuid::new_v4();
    let old_revision = Uuid::new_v4();
    let unavailable = json!({"name":"apple-container","version":"0.1.0","sha256":"0".repeat(64)});
    let pins = json!({"inference":binding.pin,"sandbox":unavailable});
    let model: Uuid =
        sqlx::query_scalar("SELECT id FROM tenant_models WHERE catalog_connection_id=$1")
            .bind(binding.connection_id)
            .fetch_one(&pool)
            .await?;
    let snapshot = json!({"connection_ref":binding.connection_ref,"capabilities":{"completeness":"partial","tasks":["chat"],"tool_calls":true}});
    let artifact =
        json!({"default_model_id":model,"model_manifest":[{"model_id":model,"snapshot":snapshot}]});
    sqlx::query("INSERT INTO harness_revisions(id,harness_id,name,model,status,surfaces,tool_manifest) VALUES($1,$2,'Legacy','alpha','draft','{}','[]')")
        .bind(old_revision).bind(harness).execute(&pool).await?;
    sqlx::query("INSERT INTO artifact_manifests(revision_id,artifact_digest,manifest) VALUES($1,repeat('b',64),$2)")
        .bind(old_revision).bind(artifact).execute(&pool).await?;
    sqlx::query("INSERT INTO chat_sessions(id,created_by,first_key,first_digest,harness_id,deployment_id,revision_id,state,provider_bindings,selected_model_id,model_snapshot) VALUES($1,'local:magicmtn','prior','digest',$2,$3,$4,'ready',$5,$6,$7)")
        .bind(legacy).bind(harness).bind(deployment).bind(old_revision).bind(&pins).bind(model).bind(&snapshot).execute(&pool).await?;
    assert!(
        provider_connections::bootstrap_organization(&pool, &registry, org)
            .await
            .is_err()
    );
    let retained: Value =
        sqlx::query_scalar("SELECT provider_bindings FROM chat_sessions WHERE id=$1")
            .bind(legacy)
            .fetch_one(&pool)
            .await?;
    assert_eq!(retained, pins);
    sqlx::query("UPDATE chat_sessions SET state='ended' WHERE id=$1")
        .bind(legacy)
        .execute(&pool)
        .await?;
    provider_connections::bootstrap_organization(&pool, &registry, org).await?;
    registry.shutdown().await;
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn model_catalog_checks_the_live_registration_and_creator(
    pool: PgPool,
) -> anyhow::Result<()> {
    use magicmtn_engine::{
        auth::{AuthPolicy, Principal},
        model_runtime, provider_model_catalog,
    };
    magicmtn_local::initialize(&pool).await?;
    let root = tempfile::tempdir()?;
    let first = root.path().join("catalog");
    let registry = registry(root.path())?.with_model_catalog_directory(first.clone());
    let binding = connection(&pool, &registry, "ollama").await;
    let name = format!("{}.json", binding.connection_id);
    let second = root.path().join("restored");
    std::fs::create_dir(&second)?;
    std::fs::copy(first.join(&name), second.join(&name))?;
    let restored = registry.clone().with_model_catalog_directory(second);
    let store = pool.clone().into();
    let models = provider_model_catalog::models(&store, &restored, &binding, false).await?;
    assert_eq!(models[0].model.id, "alpha");
    let mut invalid = models[0].model.clone();
    invalid.name.clear();
    assert!(provider_model_catalog::validate(&[invalid]).is_err());
    let id: Uuid =
        sqlx::query_scalar("SELECT id FROM tenant_models WHERE catalog_connection_id=$1")
            .bind(binding.connection_id)
            .fetch_one(&pool)
            .await?;
    let entry = json!({"model_id":id});
    let principal = Principal::local();
    let local = AuthPolicy::local();
    let check = |policy| {
        model_runtime::check_current(&pool, policy, &principal, Some("creator"), Some(&entry))
    };
    check(&local).await?;
    let file = tempfile::NamedTempFile::new()?;
    std::fs::write(file.path(), r#"{"contract_version":1,"principals":[]}"#)?;
    let restricted = AuthPolicy::new(file.path())?;
    assert!(check(&restricted)
        .await
        .unwrap_err()
        .to_string()
        .contains("creator"));
    sqlx::query("UPDATE organization_providers SET status='disabled' WHERE provider='ollama'")
        .execute(&pool)
        .await?;
    assert!(check(&local)
        .await
        .unwrap_err()
        .to_string()
        .contains("disabled"));
    registry.shutdown().await;
    Ok(())
}
