#![cfg(feature = "postgres-tests")]

use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
    Extension, Router,
};
use magicmtn_engine::{
    auth::AuthPolicy,
    compute::{self, ComputeApiState},
    image_registry::{self, ImageApiState},
    models::{self, ModelApiState},
    public_providers::Visibility,
    workspace::{self, WorkspaceContext},
};
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

fn inventory(pool: &PgPool, auth: AuthPolicy) -> Router {
    image_registry::router(ImageApiState {
        pool: pool.clone(),
        auth: auth.clone(),
    })
    .merge(compute::router(ComputeApiState {
        pool: pool.clone(),
        auth: auth.clone(),
    }))
    .merge(models::router(ModelApiState {
        pool: pool.clone(),
        auth,
    }))
}

#[sqlx::test(migrations = false)]
async fn workspace_images_separate_visible_metadata_from_launch_references(
    pool: PgPool,
) -> anyhow::Result<()> {
    magicmtn_local::initialize(&pool).await?;
    let org = workspace::current(&pool).await?;
    let app = inventory(&pool, AuthPolicy::local()).layer(Extension(WorkspaceContext {
        id: org,
        pool: pool.clone(),
    }));
    let enabled = Uuid::new_v4();
    let disabled = Uuid::new_v4();
    let foreign = Uuid::new_v4();
    let get = |path: String| {
        app.clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
    };
    for path in ["/v1/images".into(), format!("/v1/images/{enabled}")] {
        let response = get(path).await?;
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            to_bytes(response.into_body(), 1024).await?,
            "image inventory unavailable"
        );
    }
    sqlx::query(
        "CREATE TABLE organization_images (
        organization_id uuid, id uuid PRIMARY KEY, repository text, digest text, display_name text,
        description text DEFAULT '', is_default boolean, status text, generation bigint DEFAULT 1,
        created_at timestamptz DEFAULT now(), updated_at timestamptz DEFAULT now())",
    )
    .execute(&pool)
    .await?;
    for (id, owner, status, name) in [
        (disabled, org, "disabled", "Archived"),
        (enabled, org, "enabled", "Default"),
        (foreign, Uuid::new_v4(), "enabled", "Other"),
    ] {
        sqlx::query("INSERT INTO organization_images(id,organization_id,status,display_name,is_default,repository,digest) VALUES($1,$2,$3,$4,$5,'registry.example.test/image','sha256:abc')")
            .bind(id).bind(owner).bind(status).bind(name).bind(id==enabled).execute(&pool).await?;
    }
    let response = get("/v1/images".into()).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert!(response.headers()["vary"]
        .to_str()?
        .contains("x-magicmtn-organization"));
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await?)?;
    let images = body["images"].as_array().unwrap();
    assert_eq!(images.len(), 2);
    for (item, id) in images.iter().zip([enabled, disabled]) {
        assert_eq!(item["id"], json!(id));
        assert!(item.get("repository").is_none() && item.get("digest").is_none());
        let response = get(format!("/v1/images/{id}")).await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&to_bytes(response.into_body(), 65536).await?)?,
            *item
        );
    }
    assert_eq!(
        get(format!("/v1/images/{foreign}")).await?.status(),
        StatusCode::NOT_FOUND
    );
    for id in [disabled, foreign] {
        assert!(image_registry::resolve(&pool, id).await?.is_none());
    }
    assert_eq!(
        image_registry::resolve(&pool, enabled)
            .await?
            .unwrap()
            .digest,
        "sha256:abc"
    );
    assert!(image_registry::canonical("unknown").is_err());
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn inventory_authorization_and_compute_registration_follow_host_policy(
    pool: PgPool,
) -> anyhow::Result<()> {
    magicmtn_local::initialize(&pool).await?;
    let file = tempfile::NamedTempFile::new()?;
    std::fs::write(file.path(), r#"{"contract_version":1,"principals":[]}"#)?;
    let denied = inventory(&pool, AuthPolicy::new(file.path())?);
    for path in ["/v1/images", "/v1/models", "/v1/compute"] {
        assert_eq!(
            denied
                .clone()
                .oneshot(Request::get(path).body(Body::empty())?)
                .await?
                .status(),
            StatusCode::FORBIDDEN
        );
    }
    let app = inventory(&pool, AuthPolicy::local());
    let fixture: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/compute-examples.json"))?;
    let mut body = fixture["registration_create"].clone();
    let post = |body: &Value| {
        Request::post("/v1/compute")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    assert_eq!(
        app.clone().oneshot(post(&body)).await?.status(),
        StatusCode::NOT_FOUND
    );
    let app = Visibility::new(vec![body["backend"].as_str().unwrap().into()])?.apply(app);
    assert_eq!(
        app.clone().oneshot(post(&body)).await?.status(),
        StatusCode::OK
    );
    body["display_name"] = json!("Another name");
    assert_eq!(
        app.clone().oneshot(post(&body)).await?.status(),
        StatusCode::CONFLICT
    );
    pool.close().await;
    for path in ["/v1/models", "/v1/compute"] {
        let response = app
            .clone()
            .oneshot(Request::get(path).body(Body::empty())?)
            .await?;
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            to_bytes(response.into_body(), 1024).await?,
            "inventory operation failed"
        );
    }
    Ok(())
}
