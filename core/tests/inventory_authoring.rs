#![cfg(feature = "postgres-tests")]

//! Exercise committed inventory and revision transactions against isolated databases.
use axum::http::StatusCode;
use magicmtn_contracts::{compute::*, configuration::*, models::*};
use magicmtn_engine::{
    agent::definition::{self, Actor},
    auth::Principal,
    compute, models,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

async fn inventory(pool: &PgPool) -> (Uuid, Uuid) {
    let p = Principal::local();
    let mut model: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/harness-models-configuration-requests.example.json"
    ))
    .unwrap();
    model = model["inventory_create"].clone();
    model["task_type"] = json!("chat");
    model["capabilities"]["tasks"] = json!(["chat"]);
    model["capabilities"]["tool_calls"] = json!(true);
    let request = CreateModel::parse(model.clone()).unwrap();
    let created = models::create(pool, &p, request.clone()).await.unwrap();
    assert_eq!(created.outcome, "created");
    assert_eq!(
        models::create(pool, &p, request).await.unwrap().outcome,
        "replayed"
    );
    model["display_name"] = json!("Conflicting retry");
    assert_eq!(
        models::create(pool, &p, CreateModel::parse(model).unwrap())
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    let mut update = UpdateModel {
        fields: created.model.fields.clone(),
        expected_generation: created.model.generation,
        idempotency_key: "model-noop".into(),
    };
    assert_eq!(
        models::update(pool, &p, created.model.id, update.clone())
            .await
            .unwrap()
            .outcome,
        "unchanged"
    );
    update.idempotency_key = "model-edit".into();
    update.fields.description = "Updated model".into();
    let edited = models::update(pool, &p, created.model.id, update.clone())
        .await
        .unwrap();
    assert_eq!(edited.model.generation, created.model.generation + 1);
    assert_eq!(
        models::update(pool, &p, created.model.id, update.clone())
            .await
            .unwrap()
            .outcome,
        "replayed"
    );
    update.idempotency_key = "model-stale".into();
    assert_eq!(
        models::update(pool, &p, created.model.id, update)
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        models::list(pool, &p).await.unwrap().models[0]
            .fields
            .description,
        "Updated model"
    );

    let fixture: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/compute-examples.json")).unwrap();
    let request = CreateCompute::parse(fixture["registration_create"].clone()).unwrap();
    let created_compute = compute::create(pool, &p, request.clone()).await.unwrap();
    assert_eq!(created_compute.outcome, "created");
    assert_eq!(
        compute::create(pool, &p, request).await.unwrap().outcome,
        "replayed"
    );
    let mut update = UpdateCompute {
        fields: created_compute.compute.fields.clone(),
        expected_generation: created_compute.compute.generation,
        idempotency_key: "compute-noop".into(),
    };
    assert_eq!(
        compute::update(pool, &p, created_compute.compute.id, update.clone())
            .await
            .unwrap()
            .outcome,
        "unchanged"
    );
    update.idempotency_key = "compute-edit".into();
    update.fields.description = "Updated compute".into();
    let edited = compute::update(pool, &p, created_compute.compute.id, update.clone())
        .await
        .unwrap();
    assert_eq!(
        edited.compute.generation,
        created_compute.compute.generation + 1
    );
    assert_eq!(
        compute::update(pool, &p, created_compute.compute.id, update.clone())
            .await
            .unwrap()
            .outcome,
        "replayed"
    );
    update.idempotency_key = "compute-stale".into();
    assert_eq!(
        compute::update(pool, &p, created_compute.compute.id, update)
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(compute::list(pool, &p).await.unwrap().compute.len(), 1);
    let mut denied = p.clone();
    denied.principal_ref = "service:denied".into();
    denied.actions.clear();
    assert_eq!(
        compute::list(pool, &denied).await.unwrap_err().0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        models::list(pool, &denied).await.unwrap_err().0,
        StatusCode::FORBIDDEN
    );
    (created.model.id, created_compute.compute.id)
}

#[sqlx::test(migrator = "magicmtn_engine::schema::MIGRATOR")]
async fn inventory_retries_and_optimistic_concurrency(pool: PgPool) {
    inventory(&pool).await;
}

#[sqlx::test(migrator = "magicmtn_engine::schema::MIGRATOR")]
async fn revision_publication_and_rollback(pool: PgPool) {
    let (model, compute) = inventory(&pool).await;
    let id = Uuid::new_v4();
    let runtime = magicmtn_engine::agent::runtime::interactive_runtime("ubuntu:24.04");
    sqlx::query("INSERT INTO harnesses(id,name,workflow) VALUES($1,'Review agent','interactive')")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    let request = SaveRequest {
        expected_base_revision_id: None,
        expected_active_revision_id: None,
        changes: Changes {
            model_selection: Some(ModelSelection {
                model_ids: vec![model],
                default_model_id: model,
                refresh_snapshots: false,
            }),
            compute_selection: Some(ComputeSelection {
                compute_ids: vec![compute],
                default_compute_id: compute,
                refresh_snapshots: false,
            }),
            prompt: Some(PromptChange {
                system_prompt: "Review the code".into(),
                library_prompt_id: None,
                expected_library_content_digest: None,
                update_library: false,
            }),
            runtime: Some(runtime),
        },
        activation: Activation::Required,
        idempotency_key: "initial-save".into(),
    };
    let published = definition::save(&pool, Actor::Local, id, request.clone())
        .await
        .unwrap();
    assert_eq!(
        definition::save(&pool, Actor::Local, id, request)
            .await
            .unwrap(),
        published
    );
    let revision: Uuid = serde_json::from_value(published["revision_id"].clone()).unwrap();
    assert_eq!(published["active_revision_id"], json!(revision));
    let current = definition::read_configuration(&pool, Actor::Local, id)
        .await
        .unwrap();
    assert_eq!(current["artifact"]["system_prompt"], "Review the code");
    let request = SaveRequest {
        expected_base_revision_id: Some(revision),
        expected_active_revision_id: Some(revision),
        changes: Changes {
            prompt: Some(PromptChange {
                system_prompt: "Second revision".into(),
                library_prompt_id: None,
                expected_library_content_digest: None,
                update_library: false,
            }),
            ..Default::default()
        },
        activation: Activation::Required,
        idempotency_key: "second".into(),
    };
    let second = definition::save(&pool, Actor::Local, id, request.clone())
        .await
        .unwrap();
    assert_ne!(second["revision_id"], json!(revision));
    assert_eq!(
        definition::save(&pool, Actor::Local, id, request)
            .await
            .unwrap(),
        second
    );
    let head: Uuid = serde_json::from_value(second["revision_id"].clone()).unwrap();
    let request = ActivationRequest {
        expected_base_revision_id: Some(head),
        expected_active_revision_id: Some(head),
        revision_id: revision,
        idempotency_key: "rollback".into(),
    };
    let rollback = definition::activate(&pool, Actor::Local, id, request.clone(), true)
        .await
        .unwrap();
    assert_eq!(rollback["active_revision_id"], json!(revision));
    assert_eq!(
        definition::activate(&pool, Actor::Local, id, request, true)
            .await
            .unwrap(),
        rollback
    );
    let metadata = MetadataRequest {
        name: "Renamed".into(),
        description: Some("Reviewed".into()),
        expected_metadata_generation: 1,
        idempotency_key: "metadata".into(),
    };
    let updated = definition::patch_metadata(&pool, Actor::Local, id, metadata.clone())
        .await
        .unwrap();
    assert_eq!(updated["outcome"], "updated");
    assert_eq!(
        definition::patch_metadata(&pool, Actor::Local, id, metadata)
            .await
            .unwrap(),
        updated
    );
    // Selecting the same resources retains their frozen snapshots and revision.
    let noop = SaveRequest {
        expected_base_revision_id: Some(head),
        expected_active_revision_id: Some(revision),
        changes: Changes {
            model_selection: Some(ModelSelection {
                model_ids: vec![model],
                default_model_id: model,
                refresh_snapshots: false,
            }),
            compute_selection: Some(ComputeSelection {
                compute_ids: vec![compute],
                default_compute_id: compute,
                refresh_snapshots: false,
            }),
            ..Default::default()
        },
        activation: Activation::Draft,
        idempotency_key: "same-selection".into(),
    };
    let unchanged = definition::save(&pool, Actor::Local, id, noop.clone())
        .await
        .unwrap();
    assert_eq!(unchanged["outcome"], "unchanged");
    assert_eq!(unchanged["revision_id"], json!(head));
    let prompt_id = Uuid::new_v4();
    sqlx::query("INSERT INTO system_prompts(id,harness_id,name,content) VALUES($1,$2,'Review','Library prompt')")
        .bind(prompt_id).bind(id).execute(&pool).await.unwrap();
    let mut request = noop;
    request.idempotency_key = "library-prompt".into();
    request.changes.prompt = Some(PromptChange {
        system_prompt: "Updated library prompt".into(),
        library_prompt_id: Some(prompt_id),
        expected_library_content_digest: Some("stale".into()),
        update_library: true,
    });
    assert_eq!(
        definition::save(&pool, Actor::Local, id, request.clone())
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    request
        .changes
        .prompt
        .as_mut()
        .unwrap()
        .expected_library_content_digest = Some(definition::content_digest("Library prompt"));
    let saved = definition::save(&pool, Actor::Local, id, request.clone())
        .await
        .unwrap();
    let content: String = sqlx::query_scalar("SELECT content FROM system_prompts WHERE id=$1")
        .bind(prompt_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(content, "Updated library prompt");
    let current = definition::read_configuration(&pool, Actor::Local, id)
        .await
        .unwrap();
    assert_eq!(
        current["artifact"]["prompt_provenance"]["library_prompt_id"],
        json!(prompt_id)
    );
    assert_eq!(current["active_revision_id"], json!(revision));
    request.expected_base_revision_id =
        serde_json::from_value(saved["revision_id"].clone()).unwrap();
    request.idempotency_key = "library-noop".into();
    let prompt = request.changes.prompt.as_mut().unwrap();
    prompt.update_library = false;
    prompt.expected_library_content_digest = Some(definition::content_digest(&content));
    request
        .changes
        .model_selection
        .as_mut()
        .unwrap()
        .refresh_snapshots = true;
    request
        .changes
        .compute_selection
        .as_mut()
        .unwrap()
        .refresh_snapshots = true;
    assert_eq!(
        definition::save(&pool, Actor::Local, id, request)
            .await
            .unwrap()["outcome"],
        "unchanged"
    );
}

#[sqlx::test(migrator = "magicmtn_engine::schema::MIGRATOR")]
async fn inventory_http_contract(pool: PgPool) {
    use axum::{
        body::{to_bytes, Body},
        http::Request,
        Router,
    };
    use magicmtn_engine::auth::AuthPolicy;
    use tower::ServiceExt;
    let (model, compute) = inventory(&pool).await;
    let router: Router = models::router(models::ModelApiState {
        pool: pool.clone(),
        auth: AuthPolicy::local(),
    })
    .merge(compute::router(compute::ComputeApiState {
        pool: pool.clone(),
        auth: AuthPolicy::local(),
    }));
    for path in ["/v1/models", "/v1/compute"] {
        let response = router
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert_eq!(response.headers()["vary"], "Authorization");
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(
            body.as_object()
                .unwrap()
                .values()
                .next()
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    let p = Principal::local();
    let fields = models::list(&pool, &p).await.unwrap().models.remove(0);
    let update = UpdateModel {
        fields: fields.fields,
        expected_generation: fields.generation,
        idempotency_key: "http-model".into(),
    };
    let fields = compute::list(&pool, &p).await.unwrap().compute.remove(0);
    let compute_update = UpdateCompute {
        fields: fields.fields,
        expected_generation: fields.generation,
        idempotency_key: "http-compute".into(),
    };
    // An unconfigured host must not permit updates to private backends.
    let response = router
        .clone()
        .oneshot(
            Request::patch(format!("/v1/compute/{compute}"))
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&compute_update).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let router = magicmtn_engine::public_providers::Visibility::new(vec![
        compute_update.fields.backend.clone(),
        "ollama".into(),
    ])
    .unwrap()
    .apply(router);
    for (path, body) in [
        (format!("/v1/models/{model}"), json!(update)),
        (format!("/v1/compute/{compute}"), json!(compute_update)),
    ] {
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri(&path)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri(path)
                    .header("content-type", "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
}

#[sqlx::test(migrator = "magicmtn_engine::schema::MIGRATOR")]
async fn editor_drafts_publish_frozen_specs_and_rebase_after_external_changes(pool: PgPool) {
    use magicmtn_engine::agent::authoring::{self, Prepare};
    sqlx::raw_sql(include_str!("fixtures/authoring_host.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let (model, compute) = inventory(&pool).await;
    let mut spec = authoring::defaults(&pool).await.unwrap();
    assert_eq!(spec.default_model_id, Some(model));
    assert_eq!(spec.default_compute_id, Some(compute));
    spec.name = "  Reviewer  ".into();
    spec.instructions = "Review code".into();
    let id = Uuid::new_v4();
    let draft = authoring::create(&pool, id, spec).await.unwrap();
    assert_eq!(draft.document.name, "Reviewer");
    assert_eq!(
        authoring::save(&pool, id, draft.generation, draft.document.clone())
            .await
            .unwrap()
            .generation,
        draft.generation
    );
    let mut spec = draft.document.clone();
    spec.output_guidance = "Find defects".into();
    let saved = authoring::save(&pool, id, draft.generation, spec.clone())
        .await
        .unwrap();
    assert_eq!(saved.generation, draft.generation + 1);
    assert_eq!(
        authoring::save(&pool, id, draft.generation, spec)
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    let mut request = Prepare {
        expected_generation: saved.generation,
        expected_base_revision_id: None,
        expected_active_revision_id: None,
        idempotency_key: "editor-publish".into(),
        publish: true,
    };
    let published = authoring::prepare(&pool, id, request.clone())
        .await
        .unwrap();
    let revision: Uuid = serde_json::from_value(published["revision_id"].clone()).unwrap();
    assert_eq!(published["active_revision_id"], json!(revision));
    let frozen: Value =
        sqlx::query_scalar("SELECT document FROM agent_version_specs WHERE revision_id=$1")
            .bind(revision)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(frozen["output_guidance"], "Find defects");
    assert_eq!(
        authoring::rebase(&pool, id, request.clone())
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    request.expected_base_revision_id = Some(revision);
    request.expected_active_revision_id = Some(revision);
    let rebased = authoring::rebase(&pool, id, request).await.unwrap();
    assert_eq!(rebased.base_revision_id, Some(revision));
    assert!(authoring::issues(&pool, &rebased.document)
        .await
        .unwrap()
        .is_empty());
    let mut unavailable = rebased.document.clone();
    unavailable.instructions.clear();
    unavailable.default_model_id = None;
    unavailable.default_compute_id = None;
    assert_eq!(
        authoring::issues(&pool, &unavailable).await.unwrap().len(),
        3
    );
    unavailable.default_model_id = Some(Uuid::new_v4());
    unavailable.default_compute_id = Some(Uuid::new_v4());
    assert_eq!(
        authoring::issues(&pool, &unavailable).await.unwrap().len(),
        3
    );
    // Reconstruct a draft from the published document, then from a legacy identity.
    sqlx::query("DELETE FROM agent_drafts WHERE agent_id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        authoring::read(&pool, id).await.unwrap().document,
        rebased.document
    );
    let legacy = Uuid::new_v4();
    sqlx::query("INSERT INTO harnesses(id,name,workflow,description) VALUES($1,'Legacy','review','Legacy agent')").bind(legacy).execute(&pool).await.unwrap();
    let seeded = authoring::read(&pool, legacy).await.unwrap();
    assert_eq!(seeded.document.name, "Legacy");
    assert_eq!(seeded.document.category, "review");
    assert_eq!(
        authoring::read(&pool, Uuid::new_v4()).await.unwrap_err().0,
        StatusCode::NOT_FOUND
    );
    {
        use magicmtn_engine::agent::execution::{self, Execution, ExecutionContext};
        let execution_id = Uuid::new_v4();
        let execution:Execution=serde_json::from_value(json!({"id":execution_id,"harness_id":id,"harness_revision_id":revision,"deployment_id":null,"integration":"fixture","external_trace_id":"trace","initiator_ref":null,"workflow":"interactive","started_at":"2026-01-01T00:00:00Z","created_at":"2026-01-01T00:00:00Z"})).unwrap();
        let mut context:ExecutionContext=serde_json::from_value(json!({"id":Uuid::new_v4(),"execution_id":execution_id,"sequence":0,"effective_at":"2026-01-01T00:00:00Z","model":{"model":"alpha","provider":"ollama","version":null,"parameters":{}},"available_tools":[],"tools_completeness":"unknown","authorization_context":{"completeness":"unknown","bindings":[]},"environment_refs":[],"created_at":"2026-01-01T00:00:00Z"})).unwrap();
        context.compute_context = Some(sqlx::types::Json(
            magicmtn_contracts::compute::ActualCompute {
                compute_id: compute,
                backend: "apple-container".into(),
                binding_ref: "binding:self-apple".into(),
                configuration: magicmtn_contracts::compute::Configuration { image: None },
                backend_version: None,
                image_identity: None,
                sandbox_id: None,
                runner_ref: "fixture".into(),
                completeness: "unknown".into(),
                provenance: "selected".into(),
            },
        ));
        execution::register_execution(&pool, &execution, &context)
            .await
            .unwrap();
        assert!(execution::append_context(&pool, &context).await.is_err());
        context.id = Uuid::new_v4();
        context.sequence = 1;
        execution::append_context(&pool, &context).await.unwrap();
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM execution_contexts WHERE execution_id=$1")
                .bind(execution_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(count, 2);
        context.execution_id = Uuid::new_v4();
        assert!(execution::register_execution(&pool, &execution, &context)
            .await
            .is_err());
    }
    // Name-only clients create immutable drafts through the same revision path.
    let identity = Uuid::new_v4();
    let head = definition::save_local(
        &pool,
        definition::SaveDefinition {
            harness_id: identity,
            revision_id: Uuid::new_v4(),
            expected_base: None,
            expected_active: None,
            model_ids: vec![model],
            compute_selection: Some(ComputeSelection {
                compute_ids: vec![compute],
                default_compute_id: compute,
                refresh_snapshots: false,
            }),
            create: Some(definition::CreateDefinition {
                name: "Legacy form".into(),
                workflow: "interactive".into(),
                description: "".into(),
                system_prompt: "Review code".into(),
            }),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        definition::save_local(
            &pool,
            definition::SaveDefinition {
                harness_id: identity,
                revision_id: Uuid::new_v4(),
                expected_base: Some(head),
                expected_active: None,
                model_ids: vec![model],
                compute_selection: None,
                create: None
            }
        )
        .await
        .unwrap(),
        head
    );
}

fn reviewer(model: Uuid, compute: Uuid) -> CreateRequest {
    let runtime = magicmtn_engine::agent::runtime::interactive_runtime("ubuntu:24.04");
    CreateRequest {
        name: "HTTP reviewer".into(),
        description: None,
        workflow: "interactive".into(),
        model_ids: vec![model],
        compute_ids: vec![compute],
        default_compute_id: Some(compute),
        default_model_id: model,
        system_prompt: "Review code".into(),
        library_prompt_id: None,
        runtime_version: runtime.runtime_version,
        tool_manifest: runtime.tool_manifest,
        runtime_configuration: runtime.runtime_configuration,
        activation: Activation::Required,
        expected_active_revision_id: None,
        idempotency_key: "http-create".into(),
    }
}

#[sqlx::test(migrator = "magicmtn_engine::schema::MIGRATOR")]
async fn agent_http_routes_share_revision_validation_and_legacy_aliases(pool: PgPool) {
    use axum::{
        body::{to_bytes, Body},
        http::Request,
        Router,
    };
    use magicmtn_engine::auth::AuthPolicy;
    use tower::ServiceExt;
    async fn send(app: &Router, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes))),
        )
    }
    sqlx::raw_sql(include_str!("fixtures/authoring_host.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let (model, compute) = inventory(&pool).await;
    let app: Router = definition::router(definition::ConfigurationState {
        pool: pool.clone(),
        auth: AuthPolicy::local(),
    });
    assert_eq!(
        send(&app, "POST", "/v1/agents", json!({})).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let body = json!(reviewer(model, compute));
    let (status, created) = send(&app, "POST", "/v1/agents", body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(send(&app, "POST", "/v1/harnesses", body).await.1, created);
    let id = created["harness_id"].as_str().unwrap();
    let revision: Uuid = serde_json::from_value(created["revision_id"].clone()).unwrap();
    for root in ["agents", "harnesses"] {
        let base = format!("/v1/{root}/{id}");
        assert_eq!(
            send(&app, "GET", &format!("{base}/configuration"), json!(null))
                .await
                .1["artifact"]["system_prompt"],
            "Review code"
        );
        let save = SaveRequest {
            expected_base_revision_id: Some(revision),
            expected_active_revision_id: Some(revision),
            changes: Changes::default(),
            activation: Activation::Draft,
            idempotency_key: format!("{root}-noop"),
        };
        assert_eq!(
            send(&app, "POST", &format!("{base}/configuration"), json!(save))
                .await
                .1["outcome"],
            "unchanged"
        );
        let metadata = MetadataRequest {
            name: "HTTP reviewer".into(),
            description: None,
            expected_metadata_generation: 1,
            idempotency_key: format!("{root}-metadata"),
        };
        assert_eq!(
            send(&app, "PATCH", &base, json!(metadata)).await.1["outcome"],
            "unchanged"
        );
        for action in ["activate", "rollback"] {
            let request = ActivationRequest {
                expected_base_revision_id: Some(revision),
                expected_active_revision_id: Some(revision),
                revision_id: revision,
                idempotency_key: format!("{root}-{action}"),
            };
            assert_eq!(
                send(&app, "POST", &format!("{base}/{action}"), json!(request))
                    .await
                    .0,
                StatusCode::OK
            );
        }
    }
}

#[sqlx::test(migrator = "magicmtn_engine::schema::MIGRATOR")]
async fn organization_inventory_only_allows_availability_edits_for_registered_providers(
    pool: PgPool,
) {
    use magicmtn_engine::registry_scope::{OrganizationScope, ORGANIZATION};
    let (model, _) = inventory(&pool).await;
    sqlx::query(
        "CREATE TABLE organization_providers(organization_id uuid,provider text,status text)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let scope = OrganizationScope {
        organization_id: Uuid::new_v4(),
        user_id: Uuid::new_v4(),
    };
    ORGANIZATION
        .scope(scope, async {
            let p = Principal::local();
            let current = models::list(&pool, &p).await.unwrap().models.remove(0);
            let fields = current.fields;
            let create = CreateModel {
                fields: fields.clone(),
                idempotency_key: "new".into(),
            };
            assert_eq!(
                models::create(&pool, &p, create).await.unwrap_err().0,
                StatusCode::METHOD_NOT_ALLOWED
            );
            let mut request = UpdateModel {
                fields: fields.clone(),
                expected_generation: current.generation,
                idempotency_key: "availability".into(),
            };
            request.fields.display_name = "Different".into();
            assert_eq!(
                models::update(&pool, &p, model, request.clone())
                    .await
                    .unwrap_err()
                    .0,
                StatusCode::UNPROCESSABLE_ENTITY
            );
            request.fields = fields;
            request.fields.status = "enabled".into();
            assert_eq!(
                models::update(&pool, &p, model, request.clone())
                    .await
                    .unwrap_err()
                    .0,
                StatusCode::UNPROCESSABLE_ENTITY
            );
            sqlx::query("INSERT INTO organization_providers VALUES($1,$2,'enabled')")
                .bind(scope.organization_id)
                .bind(&request.fields.model_configuration.provider)
                .execute(&pool)
                .await
                .unwrap();
            assert_eq!(
                models::update(&pool, &p, model, request)
                    .await
                    .unwrap()
                    .model
                    .fields
                    .status,
                "enabled"
            );
        })
        .await;
}

#[sqlx::test(migrator = "magicmtn_engine::schema::MIGRATOR")]
async fn invalid_creation_leaves_the_identity_and_request_key_available(pool: PgPool) {
    sqlx::raw_sql(include_str!("fixtures/authoring_host.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let (model, compute) = inventory(&pool).await;
    let id = Uuid::new_v4();
    let request = reviewer(model, compute);
    let mut denied = Principal::local();
    denied.actions.clear();
    let create = |actor, r, identity| definition::create(&pool, actor, r, Some(identity));
    assert_eq!(
        create(Actor::Service(&denied), request.clone(), id)
            .await
            .unwrap_err()
            .0,
        StatusCode::FORBIDDEN
    );
    let invalid = StatusCode::UNPROCESSABLE_ENTITY;
    assert_eq!(
        create(Actor::Local, request.clone(), Uuid::nil())
            .await
            .unwrap_err()
            .0,
        invalid
    );
    for change in [
        json!({"name":" "}),
        json!({"idempotency_key":""}),
        json!({"default_compute_id":null}),
        json!({"model_ids":[model,model]}),
        json!({"default_model_id":id,"model_ids":[id]}),
        json!({"default_compute_id":id,"compute_ids":[id]}),
    ] {
        let mut body = json!(&request);
        body.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        let result = create(Actor::Local, serde_json::from_value(body).unwrap(), id).await;
        assert_eq!(result.unwrap_err().0, invalid, "{change}");
    }
    let mut missing = request.clone();
    missing.library_prompt_id = Some(Uuid::new_v4());
    assert_eq!(
        create(Actor::Local, missing, id).await.unwrap_err().0,
        StatusCode::NOT_FOUND
    );
    let mut stale = request.clone();
    stale.expected_active_revision_id = Some(id);
    assert_eq!(
        create(Actor::Local, stale, id).await.unwrap_err().0,
        StatusCode::CONFLICT
    );
    let created = create(Actor::Local, request.clone(), id).await.unwrap();
    assert_eq!(created["harness_id"], json!(id));
    for key in ["http-create", "other-key"] {
        let mut duplicate = request.clone();
        duplicate.name = "Another name".into();
        duplicate.idempotency_key = key.into();
        assert_eq!(
            create(Actor::Local, duplicate, id).await.unwrap_err().0,
            StatusCode::CONFLICT
        );
    }
}

#[sqlx::test(migrator = "magicmtn_engine::schema::MIGRATOR")]
async fn editor_imports_selections_and_guards_prepared_drafts(pool: PgPool) {
    use magicmtn_engine::agent::authoring;
    sqlx::raw_sql(include_str!("fixtures/authoring_host.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let (model, compute) = inventory(&pool).await;
    let id = Uuid::new_v4();
    let created = definition::create(&pool, Actor::Local, reviewer(model, compute), Some(id))
        .await
        .unwrap();
    let revision = serde_json::from_value(created["revision_id"].clone()).unwrap();
    let draft = authoring::read(&pool, id).await.unwrap();
    assert_eq!(draft.document.model_ids, [model]);
    assert_eq!(draft.document.compute_ids, [compute]);
    assert_eq!(draft.document.default_model_id, Some(model));
    assert_eq!(draft.document.default_compute_id, Some(compute));
    let mut request = authoring::Prepare {
        expected_generation: draft.generation + 1,
        expected_base_revision_id: Some(revision),
        expected_active_revision_id: Some(revision),
        idempotency_key: "prepare".into(),
        publish: false,
    };
    assert_eq!(
        authoring::prepare(&pool, id, request.clone())
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    request.expected_generation = draft.generation;
    request.expected_base_revision_id = None;
    assert_eq!(
        authoring::prepare(&pool, id, request.clone())
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    request.expected_base_revision_id = Some(revision);
    assert!(authoring::rebase(
        &pool,
        id,
        authoring::Prepare {
            expected_generation: draft.generation + 1,
            ..request.clone()
        }
    )
    .await
    .is_err());
    let guard = authoring::Guard {
        generation: draft.generation,
        document: json!({}),
    };
    let save = SaveRequest {
        expected_base_revision_id: Some(revision),
        expected_active_revision_id: Some(revision),
        activation: Activation::Draft,
        idempotency_key: "stale-document".into(),
        changes: Changes::default(),
    };
    assert_eq!(
        definition::save_authoring(&pool, Actor::Local, id, save, guard)
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    let prepared = authoring::prepare(&pool, id, request).await.unwrap();
    assert_eq!(prepared["active_revision_id"], json!(revision));
    assert_eq!(prepared["activation_state"], "draft");
}

#[sqlx::test(migrator = "magicmtn_engine::schema::MIGRATOR")]
async fn rejected_edits_and_activation_preserve_the_published_revision(pool: PgPool) {
    sqlx::raw_sql(include_str!("fixtures/authoring_host.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let (model, compute) = inventory(&pool).await;
    let id = Uuid::new_v4();
    let created = definition::create(&pool, Actor::Local, reviewer(model, compute), Some(id))
        .await
        .unwrap();
    let revision = serde_json::from_value(created["revision_id"].clone()).unwrap();
    let invalid = StatusCode::UNPROCESSABLE_ENTITY;
    let conflict = StatusCode::CONFLICT;
    for (generation, status) in [(0, invalid), (2, conflict)] {
        let metadata = MetadataRequest {
            name: "Changed".into(),
            description: None,
            expected_metadata_generation: generation,
            idempotency_key: "metadata".into(),
        };
        assert_eq!(
            definition::patch_metadata(&pool, Actor::Local, id, metadata)
                .await
                .unwrap_err()
                .0,
            status
        );
    }
    for (prompt, update_library) in [(" ", false), ("Inline", true)] {
        let changes = Changes {
            prompt: Some(PromptChange {
                system_prompt: prompt.into(),
                update_library,
                library_prompt_id: None,
                expected_library_content_digest: None,
            }),
            ..Default::default()
        };
        let request = SaveRequest {
            changes,
            expected_base_revision_id: Some(revision),
            expected_active_revision_id: Some(revision),
            activation: Activation::Draft,
            idempotency_key: "edit".into(),
        };
        assert_eq!(
            definition::save(&pool, Actor::Local, id, request)
                .await
                .unwrap_err()
                .0,
            invalid
        );
    }
    for ids in [vec![], vec![Uuid::new_v4()]] {
        let edit = definition::SaveDefinition {
            compute_selection: None,
            harness_id: id,
            revision_id: Uuid::new_v4(),
            expected_base: Some(revision),
            expected_active: Some(revision),
            model_ids: ids,
            create: None,
        };
        assert_eq!(
            definition::save_local(&pool, edit).await.unwrap_err().0,
            invalid
        );
    }
    let activate = |base, active| {
        definition::activate(
            &pool,
            Actor::Local,
            id,
            ActivationRequest {
                expected_base_revision_id: base,
                expected_active_revision_id: active,
                revision_id: revision,
                idempotency_key: "activate".into(),
            },
            false,
        )
    };
    let current = Some(revision);
    assert_eq!(activate(None, current).await.unwrap_err().0, conflict);
    assert_eq!(activate(current, None).await.unwrap_err().0, conflict);
    for update in [
        "UPDATE tenant_compute SET status='disabled'",
        "UPDATE tenant_models SET status='disabled'",
    ] {
        sqlx::query(update).execute(&pool).await.unwrap();
        assert_eq!(activate(current, current).await.unwrap_err().0, invalid);
    }
    let after = definition::read_configuration(&pool, Actor::Local, id)
        .await
        .unwrap();
    assert_eq!(after["artifact"]["harness_revision_id"], json!(revision));
    assert_eq!(after["artifact"]["system_prompt"], "Review code");
}

#[sqlx::test(migrator = "magicmtn_engine::schema::MIGRATOR")]
async fn runtime_must_match_the_selected_compute_image(pool: PgPool) {
    sqlx::raw_sql(include_str!("fixtures/authoring_host.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let (model, compute) = inventory(&pool).await;
    let id = Uuid::new_v4();
    sqlx::query("UPDATE tenant_compute SET configuration=$1 WHERE id=$2")
        .bind(json!({"image":"alpine:3"}))
        .bind(compute)
        .execute(&pool)
        .await
        .unwrap();
    let mut request = reviewer(model, compute);
    let invalid = StatusCode::UNPROCESSABLE_ENTITY;
    assert_eq!(
        definition::create(&pool, Actor::Local, request.clone(), Some(id))
            .await
            .unwrap_err()
            .0,
        invalid
    );
    request.runtime_configuration["sandbox_image"] = json!("alpine:3");
    let created = definition::create(&pool, Actor::Local, request, Some(id))
        .await
        .unwrap();
    let revision = serde_json::from_value(created["revision_id"].clone()).unwrap();
    let mut save = SaveRequest {
        expected_base_revision_id: Some(revision),
        expected_active_revision_id: Some(revision),
        activation: Activation::Draft,
        idempotency_key: "change-image".into(),
        changes: Changes {
            runtime: Some(magicmtn_engine::agent::runtime::interactive_runtime(
                "other:1",
            )),
            ..Default::default()
        },
    };
    assert_eq!(
        definition::save(&pool, Actor::Local, id, save.clone())
            .await
            .unwrap_err()
            .0,
        invalid
    );
    save.changes.runtime = None;
    save.changes.compute_selection = Some(ComputeSelection {
        compute_ids: vec![compute],
        default_compute_id: compute,
        refresh_snapshots: true,
    });
    sqlx::query("UPDATE tenant_compute SET status='disabled'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        definition::save(&pool, Actor::Local, id, save.clone())
            .await
            .unwrap_err()
            .0,
        invalid
    );
    sqlx::query("UPDATE tenant_compute SET configuration=$1,status='enabled'")
        .bind(json!({"image":"alpine:4"}))
        .execute(&pool)
        .await
        .unwrap();
    let saved = definition::save(&pool, Actor::Local, id, save)
        .await
        .unwrap();
    assert_eq!(saved["active_revision_id"], json!(revision));
    let current = definition::read_configuration(&pool, Actor::Local, id)
        .await
        .unwrap();
    assert_eq!(
        current["artifact"]["runtime_configuration"]["sandbox_image"],
        "alpine:4"
    );
}

#[sqlx::test(migrations = false)]
async fn unavailable_storage_returns_sanitized_authoring_errors(pool: PgPool) {
    use magicmtn_engine::agent::authoring;
    let id = Uuid::new_v4();
    let (status, message) = definition::read_configuration(&pool, Actor::Local, id)
        .await
        .unwrap_err();
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(message, "Could not save this agent.");
    let (status, message) = authoring::read(&pool, id).await.err().unwrap();
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(message, "Could not update the agent.");
}
