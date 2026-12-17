//! Single workspace behind a terminating HTTPS proxy. Only the public
//! dashboard, auth endpoints and selected sandbox routes are mounted here.
mod accounts;
mod desktop;
mod oidc;
#[cfg(feature = "passkeys")]
mod passkeys;
pub(super) mod postgres;

use anyhow::{ensure, Context, Result};
use axum::{
    extract::{DefaultBodyLimit, Extension, Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Json, Router,
};
use magicmtn_auth::{
    bearer, digest, secret, session_cookie,
    sessions::{self, Credential, COOKIE as SESSION},
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::{path::Path, sync::Arc};
use uuid::Uuid;

const DENIED: StatusCode = StatusCode::FORBIDDEN;
const INVALID: StatusCode = StatusCode::UNAUTHORIZED;
type Web<T> = Result<T, StatusCode>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    #[serde(default)]
    pub(super) postgres_sandboxes: Option<postgres::Configuration>,
    origin: String,
    database_url_file: std::path::PathBuf,
    oidc: Option<oidc::Settings>,
}

#[derive(Clone)]
pub(super) struct Host {
    pub(super) origin: String,
    pool: PgPool,
    provider: Option<Arc<oidc::Provider>>,
    hashing: Arc<tokio::sync::Semaphore>,
}

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Ord,
    PartialOrd,
    Deserialize,
    serde::Serialize,
    sqlx::Type,
)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub(super) enum Role {
    Admin,
    Member,
    #[default]
    Viewer,
}

#[derive(Clone, sqlx::FromRow)]
struct User {
    id: Uuid,
    email: String,
    role: Role,
    service: bool,
}

fn storage(err: sqlx::Error) -> StatusCode {
    tracing::error!(code=?err.as_database_error().and_then(|e|e.code()),"authentication database failed");
    StatusCode::SERVICE_UNAVAILABLE
}

impl Settings {
    pub(super) fn load(path: &Path) -> Result<Self> {
        toml::from_str(&std::fs::read_to_string(path)?)
            .map_err(|_| anyhow::anyhow!("invalid authentication settings"))
    }
}

impl Host {
    pub(super) async fn from_settings(
        settings: Settings,
        id: Uuid,
        shared_database: bool,
    ) -> Result<Self> {
        let origin = settings.origin;
        let url = reqwest::Url::parse(&origin)?;
        ensure!(
            url.scheme() == "https" && url.origin().ascii_serialization() == origin,
            "set origin to the exact public HTTPS origin without a trailing slash"
        );
        let db = std::fs::read_to_string(settings.database_url_file)
            .context("reading authentication database URL")?;
        let mut options: sqlx::postgres::PgConnectOptions = db.trim().parse()?;
        if shared_database {
            options = options.options([("search_path", "magicmtn_auth")]);
        }
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(8)
            .connect_with(options)
            .await
            .context("connecting to authentication database")?;
        sqlx::migrate!("./auth_migrations").run(&pool).await?;
        let authority = settings.oidc.as_ref().map_or_else(
            || "password".to_string(),
            |o| format!("oidc:{}:{}", o.issuer, o.client_id),
        );
        sqlx::query("INSERT INTO workspace(installation,origin,authority) VALUES($1,$2,$3) ON CONFLICT DO NOTHING").bind(id).bind(&origin).bind(&authority).execute(&pool).await?;
        let matches: bool = sqlx::query_scalar(
            "SELECT installation=$1 AND origin=$2 AND authority=$3 FROM workspace",
        )
        .bind(id)
        .bind(&origin)
        .bind(&authority)
        .fetch_one(&pool)
        .await?;
        ensure!(matches,"authentication database belongs to a different installation, origin or identity provider");
        let provider = match settings.oidc {
            None => None,
            Some(o) => Some(Arc::new(oidc::Provider::discover(o, &origin).await?)),
        };
        Ok(Self {
            origin,
            pool,
            provider,
            hashing: Arc::new(tokio::sync::Semaphore::new(2)),
        })
    }

    // Only reachable with the installation's private operator credential.
    pub fn controls(&self) -> Router {
        Router::new()
            .route("/dashboard/login", post(accounts::bootstrap))
            .route("/dashboard/logout", post(accounts::revoke))
            .route("/dashboard/recover", post(accounts::recover))
            .with_state(self.clone())
    }

    fn protected(&self, routes: Router, access: Access) -> Router {
        routes.route_layer(middleware::from_fn_with_state(
            (self.clone(), access),
            authorize,
        ))
    }

    pub fn router(&self, pages: Router, api: Router) -> Router {
        let account = Router::new()
            .route("/auth/me", get(me))
            .route(
                "/auth/organizations",
                get(|| async { Json(json!([{"display_name":"Workspace"}])) }),
            )
            .route("/auth/logout", post(logout));
        let admin = Router::new().route("/auth/admin", post(accounts::manage));
        let browser = Router::new().route("/auth/desktop/approve", post(desktop::approve));
        let pages = pages.route("/auth/account", get(page));
        let public = desktop::public().route("/auth/config", get(config));
        #[cfg(feature = "passkeys")]
        let (public, browser) = if self.provider.is_none() {
            (
                public.merge(passkeys::public()),
                browser.merge(passkeys::private()),
            )
        } else {
            (public, browser)
        };
        let public = if self.provider.is_some() {
            public
                .route("/auth/login", get(oidc::start))
                .route("/auth/callback", get(oidc::callback))
        } else {
            public
                .route("/auth/login", get(page).post(accounts::password))
                .route("/auth/enroll", get(page).post(accounts::enroll))
        };
        public
            .layer(DefaultBodyLimit::max(16384))
            .with_state(self.clone())
            .merge(self.protected(account.with_state(self.clone()), Access::Session))
            .merge(self.protected(admin.with_state(self.clone()), Access::Admin))
            .merge(self.protected(browser.with_state(self.clone()), Access::Browser))
            .merge(self.protected(
                Router::new().route("/auth/desktop", get(page)),
                Access::Desktop,
            ))
            .merge(self.protected(pages, Access::Dashboard))
            .merge(self.protected(api, Access::Sandbox))
            .layer(middleware::from_fn_with_state(self.clone(), boundary))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Access {
    Session,
    Browser,
    Desktop,
    Dashboard,
    Admin,
    Sandbox,
}

async fn boundary(State(host): State<Host>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    if headers.get(header::HOST).and_then(|h| h.to_str().ok())
        != host.origin.strip_prefix("https://")
    {
        return DENIED.into_response();
    }
    let browser = headers.contains_key(header::ORIGIN);
    if (browser || (!req.method().is_safe() && bearer(headers).is_none()))
        && headers.get(header::ORIGIN).and_then(|h| h.to_str().ok()) != Some(&host.origin)
    {
        return DENIED.into_response();
    }
    let auth_page = req.uri().path().starts_with("/auth/");
    let mut response = next.run(req).await;
    if auth_page {
        response.headers_mut().insert(header::CONTENT_SECURITY_POLICY,HeaderValue::from_static("default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'"));
    }
    response
}

async fn authorize(
    State((host, access)): State<(Host, Access)>,
    mut req: Request,
    next: Next,
) -> Web<Response> {
    let Some(credential) = Credential::read(req.headers()) else {
        return anonymous(&host, access, &req);
    };
    if access == Access::Sandbox
        && (credential.browser || req.headers().contains_key(header::ORIGIN))
    {
        return Err(INVALID);
    }
    let user = sqlx::query_as::<_, User>(
        "SELECT id,email,role,service FROM principals JOIN sessions ON principal=id
         WHERE enabled AND digest=$1 AND browser=$2 AND expires_at>now()",
    )
    .bind(&credential.hash)
    .bind(credential.browser)
    .fetch_optional(&host.pool)
    .await
    .map_err(storage)?;
    let Some(user) = user else {
        if credential.browser {
            return anonymous(&host, access, &req);
        }
        return Err(INVALID);
    };
    let read = req.method().is_safe();
    let allowed = match access {
        Access::Sandbox => read || user.role != Role::Viewer,
        Access::Dashboard => read || user.role == Role::Admin,
        Access::Admin => credential.browser && user.role == Role::Admin && !user.service,
        Access::Browser | Access::Desktop => credential.browser,
        Access::Session => true,
    };
    if !allowed {
        return Err(DENIED);
    }
    req.extensions_mut().insert(credential);
    req.extensions_mut().insert(user);
    Ok(next.run(req).await)
}

fn anonymous(host: &Host, access: Access, req: &Request) -> Web<Response> {
    if access == Access::Desktop {
        return desktop::redirect(host, req);
    }
    if access != Access::Dashboard || req.method() != "GET" {
        return Err(INVALID);
    }
    Ok(Redirect::to(&format!("{}/auth/login", host.origin)).into_response())
}

async fn me(Extension(user): Extension<User>) -> Json<Value> {
    Json(
        json!({"email":user.email,"display_name":user.email,"role":user.role,"service":user.service}),
    )
}
async fn page() -> Html<&'static str> {
    Html(include_str!("account.html"))
}
async fn config(State(h): State<Host>) -> Json<Value> {
    Json(
        json!({"origin":h.origin,"mode":"standalone","oidc":h.provider.is_some(),"passkeys":cfg!(feature="passkeys") && h.provider.is_none()}),
    )
}

async fn logout(
    State(h): State<Host>,
    Extension(credential): Extension<Credential>,
) -> Web<Response> {
    credential.revoke(&h.pool).await.map_err(storage)?;
    Ok((
        [(header::SET_COOKIE, session_cookie(SESSION, "", 0, true))],
        Json(json!({})),
    )
        .into_response())
}

pub(super) fn api(
    database: super::Database,
    registry: super::Registry,
    ttl_seconds: u32,
) -> Router {
    use super::{LocalPolicy, ServiceState, Store};
    magicmtn_engine::sandboxes::router(
        ServiceState {
            store: Store::Sqlite(database.clone()),
            registry,
        },
        Arc::new(WorkspacePolicy(LocalPolicy { ttl_seconds }, None)),
    )
    .route(
        "/v1/images",
        get(move || async move {
            magicmtn_engine::sandbox_images::list(&database)
                .await
                .map(Json)
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
        }),
    )
}

/// Reuse local placement and lifetime decisions without returning private
/// provider bindings or provider-specific metadata to remote clients.
pub(super) struct WorkspacePolicy(pub super::LocalPolicy, Option<String>);
impl magicmtn_engine::sandboxes::SandboxPolicy for WorkspacePolicy {
    fn admit_local(&self) -> Result<(), magicmtn_engine::sandboxes::ApiError> {
        self.0.admit_local()
    }
    fn ttl_seconds(&self, provider: &str) -> Result<u32, magicmtn_engine::sandboxes::ApiError> {
        self.0.ttl_seconds(provider)
    }
    fn preferred_connection(&self, provider: &str) -> Option<String> {
        self.0.preferred_connection(provider)
    }
    fn default_template(&self) -> Option<String> {
        self.1.clone().or_else(|| self.0.default_template())
    }
    fn public_record(&self, mut record: Value) -> Value {
        record["metadata"] = json!({});
        record
    }
}

#[cfg(all(test, feature = "postgres-tests"))]
mod tests;
