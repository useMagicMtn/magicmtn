//! PostgreSQL-backed shared sandbox service.
use super::{Host, Settings, WorkspacePolicy};
use crate::{authenticate, save_connection, LocalPolicy, Options, ServiceState, Store};
use anyhow::{ensure, Context, Result};
use axum::{
    extract::{rejection::JsonRejection, DefaultBodyLimit, Path, State},
    http::StatusCode,
    middleware,
    routing::{get, post, put},
    Json, Router,
};
use magicmtn_engine::{provider_connections::Binding, provider_credentials, sandboxes};
use magicmtn_provider_framework::host::{PreparedCredential, ProcessEnvironment, Registry};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::{collections::BTreeMap, fs, path::PathBuf, sync::Arc};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Configuration {
    default_image: Option<String>,
    #[serde(default)]
    providers: BTreeMap<String, Provider>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Provider {
    credential_file: PathBuf,
    #[serde(default)]
    options: BTreeMap<String, String>,
}

async fn configure(
    pool: &PgPool,
    registry: &Registry,
    name: &str,
    provider: &Provider,
    supplied: Option<SetupRequest>,
) -> Result<()> {
    let release = registry.registry_release(name)?;
    let bytes = zeroize::Zeroizing::new(fs::read(&provider.credential_file)?);
    let values = provider_credentials::parse_bundle(&bytes)?;
    let mut options = provider.options.clone();
    let explicit = supplied.is_some();
    if let Some(request) = supplied {
        ensure!(
            values.0 == request.credential.0,
            "credential differs from the mounted provider source"
        );
        options.extend(request.options);
    }
    let pin = release.pin();
    let reference = format!("connection:self-{name}");
    let prior = sqlx::query("SELECT * FROM provider_connections WHERE connection_ref=$1")
        .bind(&reference)
        .fetch_optional(pool)
        .await?;
    let fingerprint = hex::encode(Sha256::digest(serde_json::to_vec(&provider.options)?));
    let saved = prior.as_ref().map(Binding::decode).transpose()?;
    let environment = ProcessEnvironment {
        values: saved
            .as_ref()
            .map(|b| b.configuration.clone())
            .unwrap_or_default(),
    };
    let account_ref = |account: &str| {
        provider_credentials::managed_reference(&format!("managed:{name}"), account)
    };
    let mut verified = None;
    if let Some(binding) = &saved {
        let account = registry
            .verify_credential(&pin, &environment, &values)
            .await?;
        ensure!(
            binding.credential_ref.as_ref() == Some(&account_ref(&account)?),
            "provider account changed"
        );
        verified = Some(account);
    }
    let unchanged = prior.as_ref().is_some_and(|row| {
        row.get::<String, _>("status") == "enabled"
            && row
                .get::<Option<String>, _>("bootstrap_options_sha256")
                .as_ref()
                == Some(&fingerprint)
    });
    let (binding, account) = match (saved, verified) {
        (Some(binding), Some(account)) if !explicit && unchanged && binding.pin == pin => {
            (binding, account)
        }
        _ => {
            let setup = registry
                .configure_credential(&pin, &environment, &values, &options)
                .await?;
            let row = sqlx::query(
                "INSERT INTO provider_connections(id,connection_ref,display_name,provider,provider_pin,manifest,configuration,credential_ref,bootstrap_options_sha256)
                 VALUES($1,$2,$3,$3,$4,$5,$6,$7,$8)
                 ON CONFLICT(organization_id,connection_ref) DO UPDATE SET
                     provider_pin=excluded.provider_pin, manifest=excluded.manifest,
                     generation=provider_connections.generation + CASE WHEN (provider_connections.provider_pin,provider_connections.configuration)
                         IS DISTINCT FROM (excluded.provider_pin,excluded.configuration) THEN 1 ELSE 0 END,
                     configuration=excluded.configuration, bootstrap_options_sha256=excluded.bootstrap_options_sha256
                 WHERE provider_connections.credential_ref=excluded.credential_ref AND provider_connections.status='enabled'
                 RETURNING *")
                .bind(Uuid::new_v4()).bind(&reference).bind(name).bind(json!(pin)).bind(json!(release.manifest))
                .bind(json!(setup.configuration)).bind(account_ref(&setup.account)?).bind(fingerprint)
                .fetch_optional(pool).await?.context("provider account changed or connection disabled")?;
            (Binding::decode(&row)?, setup.account)
        }
    };
    let update = registry.begin_credential_update(provider_credentials::reference(&binding)?)?;
    registry.publish_credential(
        update,
        PreparedCredential {
            version: Uuid::new_v4().to_string(),
            account,
            values: Arc::new(values),
            expires_at: None,
        },
    )?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupRequest {
    credential: magicmtn_sdk::plugin::CredentialValues,
    #[serde(default)]
    options: BTreeMap<String, String>,
}

struct Operator {
    providers: BTreeMap<String, Provider>,
    registry: Registry,
    pool: PgPool,
    writes: tokio::sync::Mutex<()>,
}

async fn setup(
    State(operator): State<Arc<Operator>>,
    Path(name): Path<String>,
    input: Result<Json<SetupRequest>, JsonRejection>,
) -> Result<Json<serde_json::Value>, (StatusCode, &'static str)> {
    let provider = operator
        .providers
        .get(&name)
        .ok_or((StatusCode::NOT_FOUND, "unknown configured provider"))?;
    let Json(request) =
        input.map_err(|_| (StatusCode::BAD_REQUEST, "invalid provider setup request"))?;
    let _guard = operator.writes.lock().await;
    configure(
        &operator.pool,
        &operator.registry,
        &name,
        provider,
        Some(request),
    )
    .await
    .map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            "check the mounted credential, provider account and setup options",
        )
    })?;
    Ok(Json(json!({"provider":name,"status":"ready"})))
}

async fn verify(
    State(operator): State<Arc<Operator>>,
    Path(name): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let org = magicmtn_engine::workspace::current(&operator.pool)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let binding = magicmtn_engine::provider_connections::by_ref(
        &operator.pool,
        org,
        &format!("connection:self-{name}"),
        &name,
    )
    .await
    .map_err(|_| StatusCode::NOT_FOUND)?;
    let key = provider_credentials::reference(&binding).map_err(|_| StatusCode::BAD_REQUEST)?;
    operator
        .registry
        .verify_connection(
            &key,
            &binding.pin,
            &ProcessEnvironment {
                values: binding.configuration,
            },
        )
        .await
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    Ok(Json(json!({"provider":name,"status":"ready"})))
}

pub(crate) async fn serve(
    options: Options,
    settings: Settings,
    deployment: Configuration,
    registry: Registry,
    ready: impl FnOnce() -> Result<()>,
) -> Result<()> {
    ensure!(
        !options.directory.join("magicmtn.sqlite3").exists(),
        "select a fresh directory to store computer records in PostgreSQL"
    );
    let url = fs::read_to_string(&settings.database_url_file)?;
    let pool = PgPool::connect(url.trim()).await?;
    crate::initialize(&pool).await?;
    sqlx::query("CREATE SCHEMA IF NOT EXISTS magicmtn_auth")
        .execute(&pool)
        .await?;
    let installation = magicmtn_engine::workspace::current(&pool).await?;
    let default_template = deployment
        .default_image
        .map(|reference| format!("image:{reference}"));
    let host = Host::from_settings(settings, installation, true).await?;
    for (name, provider) in &deployment.providers {
        configure(&pool, &registry, name, provider, None).await?;
    }
    magicmtn_engine::provider_connections::validate_catalog_references(&pool, &registry).await?;
    let state = ServiceState {
        store: Store::Postgres(pool.clone()),
        registry: registry.clone(),
    };
    let api = sandboxes::router(
        state,
        Arc::new(WorkspacePolicy(
            LocalPolicy {
                ttl_seconds: options.ttl_seconds,
            },
            default_template,
        )),
    );
    let pages = Router::new().route(
        "/",
        get(|| async { axum::response::Redirect::temporary("/auth/account") }),
    );
    let public = host
        .router(pages, api.clone())
        .layer(middleware::from_fn(crate::dashboard::headers));
    let listener = tokio::net::TcpListener::bind(options.bind).await?;
    let ui = tokio::net::TcpListener::bind(options.ui_bind).await?;
    for marker in ["postgres-sandboxes", "production-auth"] {
        fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(options.directory.join(marker))?
            .sync_all()?;
    }
    let info = save_connection(
        &options.directory,
        format!("http://{}", listener.local_addr()?),
    )?;
    let (stop, stopping) = tokio::sync::watch::channel(false);
    let shutdown = stop.clone();
    let provider_api = Router::new()
        .route("/v1/providers/:name/configure", put(setup))
        .route("/v1/providers/:name/verify", post(verify))
        .layer(DefaultBodyLimit::max(
            provider_credentials::MAX_BUNDLE_BYTES,
        ))
        .with_state(Arc::new(Operator {
            providers: deployment.providers,
            registry: registry.clone(),
            pool: pool.clone(),
            writes: Default::default(),
        }));
    let controls = host
        .controls()
        .merge(provider_api)
        .merge(api)
        .route(
            "/health",
            get(|| async { Json(json!({"status":"ok","mode":"local"})) }),
        )
        .route(
            "/shutdown",
            post(move || async move {
                let _ = shutdown.send(true);
            }),
        )
        .layer(middleware::from_fn_with_state(
            Arc::new(info.token),
            authenticate,
        ));
    ready()?;
    let worker = tokio::spawn(magicmtn_engine::sandbox_lifecycle::run(
        pool.clone(),
        registry.clone(),
    ));
    let result = crate::serve_listeners((listener, controls), (ui, public), stop, stopping).await;
    worker.abort();
    let _ = worker.await;
    registry.shutdown().await;
    result?;
    Ok(())
}
