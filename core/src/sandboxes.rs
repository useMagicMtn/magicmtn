//! Shared sandbox API. The host authenticates requests and supplies resource scope and policy.
use crate::workspace::State;
use axum::{
    extract::Path,
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use magicmtn_provider_framework::host::Registry;
use magicmtn_sdk::computer::ComputerAllocation;
use magicmtn_sdk::plugin::{Operation, Value as ProviderValue};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::time::Duration;

use uuid::Uuid;
pub mod network;
mod workloads;
use crate::computer_selection::{Candidate, ComputerEligibleSetElectionDecider, ComputerFilters};
use crate::provider_connections::Binding;
use crate::sandbox_storage::Store;

#[derive(Clone)]
pub struct ServiceState {
    pub store: Store,
    pub registry: Registry,
}
impl From<SandboxState> for ServiceState {
    fn from(state: SandboxState) -> Self {
        Self {
            store: state.pool.into(),
            registry: state.registry,
        }
    }
}
impl crate::workspace::WorkspaceState for ServiceState {
    fn with_pool(mut self, pool: PgPool) -> Self {
        self.store = pool.into();
        self
    }
}

#[derive(Clone)]
pub struct SandboxState {
    pub pool: PgPool,
    pub registry: Registry,
}
pub type ApiError = (StatusCode, String);
type Reply = Result<Json<Value>, ApiError>;
pub type PolicyFuture<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), ApiError>> + Send + 'a>>;

/// Host policy around shared durable creation. Cloud owns billing and identity;
/// the local assembly supplies one resource scope and no spending admission.
pub trait SandboxPolicy: Send + Sync {
    fn network_default(&self) -> network::Network {
        network::Network::Unrestricted {}
    }

    /// SQLite hosts explicitly opt into admission without Cloud policy hooks.
    fn admit_local(&self) -> Result<(), ApiError> {
        Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "policy requires PostgreSQL".into(),
        ))
    }
    fn ttl_seconds(&self, _provider: &str) -> Result<u32, ApiError>;
    /// Trusted origin for brokered integrations, including template repository clones.
    fn integrations_origin(&self) -> Option<String> {
        None
    }

    /// Read the prior intent and the default template policy in one round trip.
    fn launch_lookup(&self) -> &'static str {
        r#"SELECT (SELECT to_jsonb(b) FROM sandboxes b WHERE id=$1), '{"internet":"unrestricted"}'::jsonb"#
    }
    fn default_template(&self) -> Option<String> {
        None
    }
    fn preferred_connection(&self, _provider: &str) -> Option<String> {
        None
    }
    fn computer_election(&self) -> ComputerEligibleSetElectionDecider<'_> {
        ComputerEligibleSetElectionDecider::default()
    }
    fn user_id(&self) -> Option<Uuid> {
        None
    }
    fn allow_provider(&self, _provider: &str) -> Result<(), ApiError> {
        Ok(())
    }
    fn public_record(&self, record: Value) -> Value {
        record
    }
    fn admit<'a>(
        &'a self,
        _tx: &'a mut sqlx::Transaction<'_, sqlx::Postgres>,
        _user: Option<Uuid>,
    ) -> PolicyFuture<'a> {
        Box::pin(async { Ok(()) })
    }
    /// Resolve a provider-native image for an explicit immutable template.
    fn prepared_resource<'a>(
        &'a self,
        _pool: &'a PgPool,
        _binding: &'a crate::provider_connections::Binding,
        _reference: &'a str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Option<String>, ApiError>> + Send + 'a>,
    > {
        Box::pin(async { Ok(None) })
    }
    /// Verify the final image before recording a new launch or dispatching a provider.
    fn validate_launch_image<'a>(
        &'a self,
        _pool: &'a PgPool,
        _binding: &'a crate::provider_connections::Binding,
        _id: Uuid,
        _image: Option<&'a crate::provider_connections::PreparedImage>,
    ) -> PolicyFuture<'a> {
        Box::pin(async { Ok(()) })
    }
    fn authorize<'a>(
        &'a self,
        _pool: &'a PgPool,
        _user: Option<Uuid>,
        _binding: &'a crate::provider_connections::Binding,
        _id: Uuid,
        _ttl_seconds: u32,
        _specification: &'a str,
    ) -> PolicyFuture<'a> {
        Box::pin(async { Ok(()) })
    }
}

pub struct LocalPolicy {
    pub ttl_seconds: u32,
}
impl SandboxPolicy for LocalPolicy {
    fn default_template(&self) -> Option<String> {
        let platform = magicmtn_sdk::image_registry::local_platform().ok()?;
        let image = crate::image_registry::canonical(platform).ok()?;
        Some(format!("image:{}", image.reference()))
    }
    fn admit_local(&self) -> Result<(), ApiError> {
        Ok(())
    }
    fn preferred_connection(&self, provider: &str) -> Option<String> {
        Some(format!("connection:self-{provider}"))
    }
    fn ttl_seconds(&self, _provider: &str) -> Result<u32, ApiError> {
        if !(1..=86400).contains(&self.ttl_seconds) {
            return Err(invalid(
                "sandbox lifetime must be between 1 and 86400 seconds",
            ));
        }
        Ok(self.ttl_seconds)
    }
}

fn failed(error: impl std::fmt::Display) -> (StatusCode, String) {
    tracing::error!(%error, "sandbox operation failed");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "sandbox operation failed".into(),
    )
}
fn invalid(message: &str) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, message.into())
}
fn image_specification(selection: &str, id: Uuid) -> Result<String, (StatusCode, String)> {
    let image = selection
        .strip_prefix("image:")
        .ok_or_else(|| invalid("sandbox creation requires an image reference"))?;
    if image.is_empty()
        || image.len() > 512
        || image.starts_with('-')
        || !image
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/_.:@-".contains(&c))
    {
        return Err(invalid("invalid OCI image reference"));
    }
    Ok(format!("image:{image}|{id}"))
}
pub fn router(state: impl Into<ServiceState>, policy: std::sync::Arc<dyn SandboxPolicy>) -> Router {
    Router::new()
        .route("/v1/sandboxes", get(list).post(create))
        .route(
            "/v1/sandboxes/:id/exec",
            post(workloads::execute).layer(axum::extract::DefaultBodyLimit::max(192 * 1024)),
        )
        .route("/v1/sandboxes/:id", get(show))
        .route("/v1/sandboxes/:id/terminate", post(terminate))
        .layer(axum::Extension(policy))
        .with_state(state.into())
}
async fn list(
    State(s): State<ServiceState>,
    axum::Extension(policy): axum::Extension<std::sync::Arc<dyn SandboxPolicy>>,
) -> Reply {
    let records = s.store.records(None).await.map_err(failed)?;
    Ok(Json(json!(records
        .into_iter()
        .map(|record| policy.public_record(record))
        .collect::<Vec<_>>())))
}
fn valid_prefix(id: &str) -> bool {
    !id.is_empty() && id.len() <= 36 && id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-')
}
pub async fn resolve(pool: &PgPool, id: &str) -> Result<Value, (StatusCode, String)> {
    resolve_store(&pool.clone().into(), id).await
}

pub async fn resolve_store(store: &Store, id: &str) -> Result<Value, ApiError> {
    if !valid_prefix(id) {
        return Err(invalid("expected a sandbox UUID or hexadecimal prefix"));
    }
    let records = store.records(Some(id)).await.map_err(failed)?;
    match records.as_slice() {
        [record] => Ok(record.clone()),
        [] => Err((StatusCode::NOT_FOUND, "sandbox not found".into())),
        _ => Err((
            StatusCode::CONFLICT,
            "sandbox prefix is ambiguous; use the full UUID".into(),
        )),
    }
}
async fn show(
    State(s): State<ServiceState>,
    Path(id): Path<String>,
    axum::Extension(policy): axum::Extension<std::sync::Arc<dyn SandboxPolicy>>,
) -> Reply {
    resolve_store(&s.store, &id)
        .await
        .map(|record| Json(policy.public_record(record)))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    #[serde(default)]
    pub network: Option<network::Network>,
    #[serde(skip)]
    pub runtime_origins: Vec<String>,
    #[serde(default)]
    pub template: String,
    #[serde(default)]
    pub provider: String,
    pub filters: Option<ComputerFilters>,
    pub connection_id: Option<Uuid>,
    pub idempotency_key: Option<Uuid>,
    pub secret_binding: Option<String>,
    pub notes: Option<String>,
}
/// Providers advertising the secret_bindings setup option publish an operator-owned
/// map of names to native references. Clients may select only a configured name.
fn validate_secret_binding(binding: &Binding, name: &str) -> Result<(), ApiError> {
    if name.is_empty()
        || name.len() > 128
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(invalid("invalid secret binding name"));
    }
    if binding.runner_id.is_some()
        || binding.manifest.credential.is_none()
        || !binding
            .manifest
            .capabilities
            .setup
            .as_ref()
            .is_some_and(|setup| setup.options.contains_key("secret_bindings"))
    {
        return Err(invalid(
            "provider connection does not support secret bindings",
        ));
    }
    let key = format!(
        "MAGICMTN_{}_SECRET_BINDINGS",
        binding.pin.name.to_ascii_uppercase().replace('-', "_")
    );
    let entries = binding
        .configuration
        .get(&key)
        .and_then(|map| serde_json::from_str::<serde_json::Map<String, Value>>(map).ok());
    if !entries.is_some_and(|entries| entries.contains_key(name)) {
        return Err(invalid("unknown secret binding for provider connection"));
    }
    Ok(())
}
async fn create(
    State(s): State<ServiceState>,
    axum::Extension(policy): axum::Extension<std::sync::Arc<dyn SandboxPolicy>>,
    Json(body): Json<Create>,
) -> Reply {
    if !body.provider.is_empty() || body.filters.is_none() {
        policy.allow_provider(&body.provider)?;
    }
    create_record(s, body, None, policy.as_ref())
        .await
        .map(|record| Json(policy.public_record(record)))
}

async fn select_computer(
    s: &ServiceState,
    body: &Create,
    filters: &ComputerFilters,
    policy: &dyn SandboxPolicy,
    managed: bool,
) -> Result<(Binding, Candidate), ApiError> {
    let bindings = match &s.store {
        Store::Postgres(pool) => {
            let rows = sqlx::query("SELECT c.* FROM provider_connections c
                WHERE c.organization_id=magicmtn_current_organization() AND c.status='enabled'
                  AND ($1::uuid IS NULL OR c.id=$1) AND ($2='' OR c.provider=$2)
                  AND NOT EXISTS (SELECT FROM organization_providers op WHERE op.organization_id=c.organization_id
                      AND op.provider=c.provider AND op.status='disabled')
                  AND (c.runner_id IS NULL OR EXISTS (SELECT FROM provider_runners r WHERE r.id=c.runner_id
                      AND r.organization_id=c.organization_id AND r.revoked_at IS NULL AND r.last_seen_at>now()-interval '15 seconds'))")
                .bind(body.connection_id).bind(&body.provider).fetch_all(pool).await.map_err(failed)?;
            rows.iter()
                .map(Binding::decode)
                .collect::<anyhow::Result<Vec<_>>>()
                .map_err(failed)?
        }
        #[cfg(feature = "sqlite")]
        Store::Sqlite(db) => {
            let rows:Vec<Value> = sqlx::query_scalar("SELECT binding FROM provider_connections WHERE status='enabled' AND (? IS NULL OR id=?) AND (?='' OR provider=?)")
                .bind(body.connection_id.map(|id| id.to_string())).bind(body.connection_id.map(|id| id.to_string()))
                .bind(&body.provider).bind(&body.provider).fetch_all(&db.pool).await.map_err(failed)?;
            rows.into_iter()
                .map(serde_json::from_value)
                .collect::<Result<Vec<_>, _>>()
                .map_err(failed)?
        }
    };
    let election = policy.computer_election();
    let mut winner: Option<(Binding, Candidate)> = None;
    for binding in bindings {
        if (!managed && policy.allow_provider(&binding.pin.name).is_err())
            || body
                .secret_binding
                .as_ref()
                .is_some_and(|name| validate_secret_binding(&binding, name).is_err())
            || crate::provider_connections::ensure_sandbox(&binding).is_err()
            || crate::provider_connections::admit_credential(&s.registry, &binding).is_err()
        {
            continue;
        }
        let Some(candidate) = election
            .elect(
                filters,
                binding
                    .manifest
                    .capabilities
                    .computer_offerings
                    .iter()
                    .map(|o| (binding.pin.name.as_str(), binding.connection_id, o)),
            )
            .map_err(|e| invalid(&e.to_string()))?
        else {
            continue;
        };
        #[cfg(feature = "sqlite")]
        if let Store::Sqlite(db) = &s.store {
            let mut template = body.template.clone();
            match crate::sandbox_images::resolve_launch(
                db,
                &mut binding.clone(),
                &mut template,
                None,
            )
            .await
            {
                // The local image registry currently prepares Linux artifacts.
                Ok(Some(_)) if filters.os != magicmtn_sdk::computer::OperatingSystem::Linux => {
                    continue
                }
                Err(error) if error.is::<sqlx::Error>() => return Err(failed(error)),
                Err(_) => continue,
                Ok(_) => {}
            }
        }
        if winner
            .as_ref()
            .is_none_or(|(_, best)| election.compare(&candidate, best).is_lt())
        {
            winner = Some((binding, candidate));
        }
    }
    winner.ok_or_else(|| {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            "no available computer offering matches the requested resources and image".into(),
        )
    })
}

// Pi workspaces share the same durable create receipts and lifecycle as every
// other sandbox. Their immutable launch selections are saved before dispatch.
pub async fn create_record(
    s: impl Into<ServiceState>,
    body: Create,
    workspace: Option<Value>,
    policy: &dyn SandboxPolicy,
) -> Result<Value, (StatusCode, String)> {
    create_record_with_image(s, body, workspace, policy, None).await
}

/// Trusted hosts can pin a provider-native artifact prepared for the selected connection.
pub async fn create_record_with_image(
    s: impl Into<ServiceState>,
    body: Create,
    workspace: Option<Value>,
    policy: &dyn SandboxPolicy,
    prepared: Option<crate::provider_connections::PreparedImage>,
) -> Result<Value, (StatusCode, String)> {
    create_record_with_election(s, body, workspace, policy, prepared, None).await
}

/// Carry a trusted host election into durable creation. A concurrent change to
/// the connection invalidates that election before any provider dispatch.
pub async fn create_record_with_election(
    s: impl Into<ServiceState>,
    mut body: Create,
    workspace: Option<Value>,
    policy: &dyn SandboxPolicy,
    prepared: Option<crate::provider_connections::PreparedImage>,
    elected: Option<(i64, ComputerAllocation)>,
) -> Result<Value, ApiError> {
    let s = s.into();
    let id = body.idempotency_key.unwrap_or_else(Uuid::new_v4);
    if body.template.is_empty() && matches!(&s.store, Store::Postgres(_)) {
        if let Some(default) = policy.default_template() {
            // A retry retains its original image across upgrades to the default.
            body.template = match s.store.get(id).await.map_err(failed)? {
                Some(saved) => saved["template"].as_str().unwrap_or("").to_owned(),
                None => default,
            };
        }
    }
    if !body.template.is_empty() || matches!(&s.store, Store::Postgres(_)) {
        image_specification(&body.template, id)?;
    }
    let snapshot_key = match workspace.as_ref().and_then(|w| w["kind"].as_str()) {
        Some("workload") => "_magicmtn_workload",
        Some("general-agent") => "_magicmtn_general_agent",
        _ => "_magicmtn_workspace",
    };
    let mut allocation = None;
    let binding = if let Some(filters) = &body.filters {
        filters.validate().map_err(|e| invalid(&e.to_string()))?;
        if let Some(saved) = s.store.get(id).await.map_err(failed)? {
            let binding = &saved["metadata"]["_magicmtn_connection"];
            let request_template = &saved["metadata"]["_magicmtn_requested_template"];
            if saved["metadata"]["_magicmtn_secret_binding"] != json!(body.secret_binding)
                || !network::matches_saved(&body.network, &saved["metadata"])
                || saved["metadata"]["_magicmtn_filters"] != json!(filters)
                || (!body.provider.is_empty() && binding["pin"]["name"] != body.provider)
                || body
                    .connection_id
                    .is_some_and(|id| binding["connection_id"] != json!(id))
                || request_template != &json!(body.template)
                || saved["metadata"].get(snapshot_key) != workspace.as_ref()
            {
                return Err(invalid("idempotency key conflicts"));
            }
            return Ok(saved);
        }
        let (binding, candidate) = if let Some((generation, expected)) = elected {
            let id = body
                .connection_id
                .ok_or_else(|| invalid("missing elected connection"))?;
            let binding = s
                .store
                .binding(Some(id), None, &body.provider)
                .await
                .map_err(failed)?;
            let candidate = policy
                .computer_election()
                .elect(
                    filters,
                    binding
                        .manifest
                        .capabilities
                        .computer_offerings
                        .iter()
                        .filter(|o| o.id == expected.offering_id)
                        .map(|o| (binding.pin.name.as_str(), id, o)),
                )
                .map_err(failed)?
                .filter(|c| {
                    c.allocation == expected
                        && binding.generation == generation
                        && binding.pin.name == body.provider
                })
                .ok_or_else(|| {
                    (
                        StatusCode::CONFLICT,
                        "elected computer offering changed".into(),
                    )
                })?;
            (binding, candidate)
        } else {
            select_computer(&s, &body, filters, policy, workspace.is_some()).await?
        };
        allocation = Some(candidate.allocation);
        body.provider = binding.pin.name.clone();
        body.connection_id = Some(binding.connection_id);
        binding
    } else {
        s.store
            .binding(
                body.connection_id,
                policy.preferred_connection(&body.provider).as_deref(),
                &body.provider,
            )
            .await
            .map_err(|error| {
                if error.is::<crate::sandbox_storage::ConnectionSelectionRequired>() {
                    invalid("select an explicit provider connection")
                } else {
                    failed(error)
                }
            })?
    };
    let requested_template = body.template.clone();
    if binding.pin.name != body.provider {
        return Err(invalid("provider differs from connection"));
    }
    #[cfg(feature = "sqlite")]
    let mut binding = binding;
    #[cfg(feature = "sqlite")]
    let image_selection = if let Store::Sqlite(db) = &s.store {
        crate::sandbox_images::seed(db).await.map_err(failed)?;
        let saved = s.store.get(id).await.map_err(failed)?;
        crate::sandbox_images::resolve_launch(db, &mut binding, &mut body.template, saved.as_ref())
            .await
            .map_err(|error| invalid(&error.to_string()))?
    } else {
        None
    };
    let specification = image_specification(&body.template, id)?;
    crate::provider_connections::ensure_sandbox(&binding).map_err(failed)?;
    let pin = binding.pin.clone();
    if body
        .notes
        .as_ref()
        .is_some_and(|notes| notes.chars().count() > 30)
    {
        return Err(invalid("notes must be at most 30 characters"));
    }
    let (saved, sqlx::types::Json(default_network)): (Option<Value>, sqlx::types::Json<network::Network>) = match &s.store {
        Store::Postgres(pool) => sqlx::query_as(policy.launch_lookup()).bind(id).fetch_one(pool).await.map_err(failed)?,
        #[cfg(feature = "sqlite")]
        Store::Sqlite(db) => sqlx::query_as("SELECT (SELECT record FROM sandboxes WHERE id=?), network FROM workspace_template WHERE singleton=1")
            .bind(id.to_string()).fetch_one(&db.pool).await.map_err(failed)?,
    };
    if let Some(saved) = saved {
        if saved["metadata"]["_magicmtn_secret_binding"] != json!(body.secret_binding)
            || !network::matches_saved(&body.network, &saved["metadata"])
            || saved["metadata"]["_magicmtn_filters"] != json!(body.filters)
            || saved["template"] != body.template
            || saved["metadata"]["_magicmtn_connection"]["connection_id"]
                != json!(binding.connection_id)
            || saved["metadata"].get(snapshot_key) != workspace.as_ref()
        {
            return Err(invalid("idempotency key conflicts"));
        }
        return Ok(saved);
    }
    let catalog = s.registry.package_registries();
    let effective = network::effective(
        catalog,
        body.network.clone(),
        default_network,
        s.registry
            .network_default()
            .cloned()
            .unwrap_or_else(|| policy.network_default()),
    )
    .map_err(invalid)?;
    if matches!(effective, network::Network::Restricted { .. }) {
        body.runtime_origins.extend(policy.integrations_origin());
    }
    let egress = network::resolve(catalog, &effective, &body.runtime_origins).map_err(invalid)?;
    let scope = format!("sandbox:{id}");
    let admission =
        crate::provider_connections::admit_credential(&s.registry, &binding).map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "provider credential unavailable".into(),
            )
        })?;
    let mut metadata =
        json!({"_magicmtn_connection":binding,"_magicmtn_provider":pin,"_magicmtn_scope":scope});
    if let Some(name) = &body.secret_binding {
        validate_secret_binding(&binding, name)?;
        metadata["_magicmtn_secret_binding"] = json!(name);
    }
    metadata["_magicmtn_requested_network"] = json!(body.network);
    metadata["_magicmtn_network"] = json!(effective);
    metadata["_magicmtn_egress"] = json!(egress);
    if let Some(filters) = body.filters {
        metadata["_magicmtn_filters"] = json!(filters);
        metadata["_magicmtn_allocation"] = json!(allocation);
        metadata["_magicmtn_requested_template"] = json!(requested_template);
    }
    #[cfg(feature = "sqlite")]
    if let Some(name) = &image_selection {
        metadata["_magicmtn_image_selection"] = json!(name);
    }
    if let Some(workspace) = &workspace {
        metadata[snapshot_key] = workspace.clone();
    }
    let prepared = match (
        &s.store,
        &workspace,
        prepared,
        body.template.strip_prefix("image:"),
    ) {
        (Store::Postgres(pool), None, None, Some(reference)) => policy
            .prepared_resource(pool, &binding, reference)
            .await?
            .map(|resource| crate::provider_connections::PreparedImage {
                connection_id: binding.connection_id,
                generation: binding.generation,
                reference: reference.to_owned(),
                resource,
            }),
        (_, _, prepared, _) => prepared,
    };
    if let Some(image) = &prepared {
        if image.connection_id != binding.connection_id
            || image.generation != binding.generation
            || body.template != format!("image:{}", image.reference)
        {
            return Err(invalid("prepared image does not match sandbox binding"));
        }
        metadata["_magicmtn_prepared_resource"] = json!(image.resource);
    }
    match &s.store {
        Store::Postgres(pool) => {
            policy
                .validate_launch_image(pool, &binding, id, prepared.as_ref())
                .await?
        }
        #[cfg(feature = "sqlite")]
        Store::Sqlite(_) => {}
    }
    let user = policy.user_id();
    let ttl_seconds = policy.ttl_seconds(&binding.pin.name)?;
    s.store
        .reserve(
            id,
            &body,
            &metadata,
            snapshot_key,
            user,
            ttl_seconds,
            policy,
        )
        .await?;
    match &s.store {
        Store::Postgres(pool) => {
            if let Err(error) = policy
                .authorize(pool, user, &binding, id, ttl_seconds, &specification)
                .await
            {
                s.store
                    .failure(id, "failed", "spending authorization failed")
                    .await
                    .map_err(failed)?;
                return Err(error);
            }
        }
        #[cfg(feature = "sqlite")]
        Store::Sqlite(_) => {}
    }
    let result = crate::provider_connections::dispatch_with_image(
        &s.store,
        &s.registry,
        &binding,
        &scope,
        match allocation {
            Some(allocation) => Operation::ComputerCreate {
                egress,
                template: specification,
                ttl_seconds,
                allocation,
            },
            None => Operation::SandboxCreate {
                egress,
                template: specification,
                ttl_seconds: Some(ttl_seconds),
            },
        },
        Duration::from_secs(120),
        crate::provider_connections::DispatchOptions {
            cleanup: false,
            image: prepared.as_ref(),
            secret_binding: body.secret_binding.as_deref(),
            admission,
        },
    )
    .await;
    let mut sandbox = match result {
        Ok(ProviderValue::Sandbox(sandbox)) => sandbox,
        Err(error) if error.is::<crate::provider_connections::CredentialUnavailable>() => {
            s.store
                .failure(id, "failed", "provider credential unavailable")
                .await
                .map_err(failed)?;
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "provider credential unavailable".into(),
            ));
        }
        other => {
            s.store
                .failure(id, "uncertain", "create outcome uncertain; do not replay")
                .await
                .map_err(failed)?;
            return Err(failed(match other {
                Err(error) => error,
                _ => anyhow::anyhow!("invalid sandbox response"),
            }));
        }
    };
    // Preserve the exact host-owned snapshot already used for admission and recovery.
    if let Some(Value::Object(fields)) = sandbox.metadata.take() {
        for (key, value) in fields {
            if !key.starts_with("_magicmtn_") {
                metadata[key] = value;
            }
        }
    }
    metadata["provider"] = json!(pin.name);
    sandbox.metadata = Some(metadata);
    s.store.attach(id, &sandbox, false).await.map_err(failed)?;
    s.store
        .get(id)
        .await
        .map_err(failed)?
        .ok_or_else(|| failed("sandbox missing"))
}
async fn terminate(
    State(s): State<ServiceState>,
    Path(prefix): Path<String>,
    axum::Extension(policy): axum::Extension<std::sync::Arc<dyn SandboxPolicy>>,
) -> Reply {
    terminate_record(s, &prefix)
        .await
        .map(|record| Json(policy.public_record(record)))
}

pub async fn terminate_record(s: impl Into<ServiceState>, prefix: &str) -> Result<Value, ApiError> {
    let s = s.into();
    let record = resolve_store(&s.store, prefix).await?;
    let id: Uuid = serde_json::from_value(record["id"].clone()).map_err(failed)?;
    s.store
        .request_termination(id, "sandbox_terminated")
        .await
        .map_err(failed)?;
    // The intent is already durable. Provider failures leave a visible
    // terminating record and are retried by the independent server worker.
    crate::sandbox_lifecycle::run_one_store(&s.store, &s.registry, Some(id))
        .await
        .map_err(failed)?;
    resolve_store(&s.store, &id.to_string()).await
}

impl crate::workspace::WorkspaceState for SandboxState {
    fn with_pool(mut self, pool: PgPool) -> Self {
        self.pool = pool;
        self
    }
}

/// Validate availability consistently for bounded commands and local terminals.
pub fn execution_sandbox(saved: &Value) -> Result<magicmtn_sdk::ProviderSandbox, ApiError> {
    if !matches!(
        saved["status"].as_str(),
        Some("running" | "starting" | "RUNNING" | "ready" | "PENDING" | "STARTING" | "pending")
    ) || saved["provider_id"]
        .as_str()
        .is_none_or(|id| id.starts_with("pending:"))
    {
        return Err((
            StatusCode::CONFLICT,
            "sandbox is not available for execution".into(),
        ));
    }
    if let Some(expires) = saved["expires_at"].as_str() {
        if chrono::DateTime::parse_from_rfc3339(expires).map_err(failed)? <= chrono::Utc::now() {
            return Err((StatusCode::CONFLICT, "sandbox has expired".into()));
        }
    }
    Ok(magicmtn_sdk::ProviderSandbox {
        provider_id: saved["provider_id"].as_str().unwrap().into(),
        status: saved["status"].as_str().map(str::to_owned),
        create_time_ms: saved["create_time_ms"].as_i64(),
        metadata: Some(saved["metadata"].clone()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn image_launch_preserves_provider_protocol() {
        let id = Uuid::new_v4();
        for image in [
            "image:localhost/my-agent:dev",
            "image:registry.example/magicmtn-default@sha256:abc",
        ] {
            assert_eq!(
                image_specification(image, id).unwrap(),
                format!("{image}|{id}")
            );
        }
        for invalid_image in [
            "browser_use",
            "/tmp/Containerfile",
            "image:",
            "image:-invalid",
            "image:bad image",
        ] {
            assert_eq!(
                image_specification(invalid_image, id).unwrap_err().0,
                StatusCode::BAD_REQUEST
            );
        }
    }

    #[tokio::test]
    async fn named_templates_are_unavailable_without_accessing_resources() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        let directory = tempfile::tempdir().unwrap();
        let app = router(
            SandboxState {
                pool: PgPool::connect_lazy("postgresql://unused@127.0.0.1/unused").unwrap(),
                registry: Registry::new(directory.path().into()).unwrap(),
            },
            std::sync::Arc::new(LocalPolicy { ttl_seconds: 3600 }),
        );
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/sandbox-templates")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/sandboxes")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"template":"browser_use","provider":"apple-container"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}
