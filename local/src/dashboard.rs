//! Local browser dashboard. Browser sessions are separate from API credentials.
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::Router;
use axum::{routing::post, Json};
use magicmtn_auth::{cookie, digest, secret, session_cookie};
use magicmtn_engine::{sandbox_images, sandbox_storage::sqlite::Database};
use magicmtn_provider_framework::host::Registry;
use magicmtn_web_ui::{html, Computers, ImageCatalog, ProviderRelease, Providers};

use magicmtn_auth::SESSION_SECONDS as AGE;
const COOKIE: &str = "magicmtn_dashboard";

#[derive(Clone)]
pub(crate) struct Dashboard {
    database: Database,
    authority: String,
}

impl Dashboard {
    pub fn new(database: Database, address: std::net::SocketAddr) -> Self {
        let authority = if address.ip() == std::net::Ipv4Addr::LOCALHOST {
            format!(
                "magic-{}.localhost:{}",
                database.id.simple(),
                address.port()
            )
        } else {
            address.to_string()
        };
        Self {
            database,
            authority,
        }
    }

    pub fn origin(&self) -> String {
        format!("http://{}", self.authority)
    }

    pub async fn link(&self) -> Result<String, sqlx::Error> {
        let token = secret();
        sqlx::query("DELETE FROM dashboard_credentials WHERE expires_at <= unixepoch()")
            .execute(&self.database.pool)
            .await?;
        sqlx::query("INSERT INTO dashboard_credentials VALUES (?, 'link', unixepoch()+60)")
            .bind(digest(&token))
            .execute(&self.database.pool)
            .await?;
        Ok(format!("{}/auth/login#{token}", self.origin()))
    }

    pub fn controls(&self) -> Router {
        Router::new()
            .route("/dashboard/login", post(issue))
            .route("/dashboard/logout", post(revoke))
            .with_state(self.clone())
    }

    fn router(self, pages: Router) -> Router {
        pages
        .route("/auth/account",get(||async{Html("<!doctype html><title>MagicMtn</title><h1>Local dashboard</h1><p>Run <code>magic logout</code> on the host to revoke local sessions.</p><a href='/'>Back to dashboard</a>")}))
            .layer(middleware::from_fn_with_state(self.clone(), authenticate))
            .merge(
                Router::new()
                    .route(
                        "/auth/login",
                        get(|| async { Html(include_str!("signin.html")) }).post(exchange),
                    )
                    .with_state(self.clone()),
            )
            .layer(middleware::from_fn_with_state(self, protect))
    }
}

pub(super) struct Routes {
    pub public: Router,
    pub controls: Router,
    pub origin: String,
    pub startup: Option<String>,
}

pub(super) async fn assemble(
    database: Database,
    registry: Registry,
    address: std::net::SocketAddr,
    host: Option<crate::production::Host>,
    ttl_seconds: u32,
) -> anyhow::Result<Routes> {
    use std::io::IsTerminal;
    let pages = pages(database.clone(), registry.clone());
    let (public, controls, origin, startup) = if let Some(host) = host {
        let api = crate::production::api(database, registry, ttl_seconds);
        (host.router(pages, api), host.controls(), host.origin, None)
    } else {
        let local = Dashboard::new(database, address);
        let link = if std::io::stderr().is_terminal() {
            Some(local.link().await?)
        } else {
            None
        };
        let controls = local.controls();
        let origin = local.origin();
        (local.router(pages), controls, origin, link)
    };
    Ok(Routes {
        public: public.layer(middleware::from_fn(headers)),
        controls,
        origin,
        startup,
    })
}

pub(super) async fn headers(req: Request, next: Next) -> Response {
    let mut response = next.run(req).await;
    for (name, value) in [
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ] {
        response
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    }
    response
}

fn pages(database: Database, registry: Registry) -> Router {
    Router::new()
        .route(
            "/",
            get(|| async { Redirect::temporary("/compute/computers") }),
        )
        .route(
            "/mcp",
            get(|| async {
                html(magicmtn_web_ui::McpPage {
                    services: magicmtn_web_ui::mcp::SERVICES,
                })
            }),
        )
        .route("/compute/computers", get(computers))
        .route("/compute/images", get(images))
        .with_state(database.clone())
        .merge(
            crate::templates::router(database)
                .layer(axum::Extension(registry.package_registries().clone())),
        )
        .merge(
            Router::new()
                .route("/providers", get(providers))
                .with_state(registry),
        )
        .merge(magicmtn_web_ui::assets())
}

async fn issue(State(ui): State<Dashboard>) -> Result<Json<serde_json::Value>, StatusCode> {
    let url = ui.link().await.map_err(storage_error)?;
    Ok(Json(serde_json::json!({"url":url})))
}

async fn revoke(State(ui): State<Dashboard>) -> Result<Json<serde_json::Value>, StatusCode> {
    sqlx::query("DELETE FROM dashboard_credentials")
        .execute(&ui.database.pool)
        .await
        .map_err(storage_error)?;
    Ok(Json(serde_json::json!({"signed_out":true})))
}

fn storage_error(err: sqlx::Error) -> StatusCode {
    tracing::error!(%err,"dashboard storage failed");
    StatusCode::INTERNAL_SERVER_ERROR
}

#[derive(serde::Deserialize)]
struct Login {
    token: String,
}

async fn exchange(
    State(ui): State<Dashboard>,
    Json(login): Json<Login>,
) -> Result<Response, StatusCode> {
    let mut tx = ui.database.pool.begin().await.map_err(storage_error)?;
    let result=sqlx::query("DELETE FROM dashboard_credentials WHERE digest=? AND purpose='link' AND expires_at>unixepoch()").bind(digest(&login.token)).execute(&mut *tx).await.map_err(storage_error)?;
    if result.rows_affected() != 1 {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let session = secret();
    sqlx::query("INSERT INTO dashboard_credentials VALUES (?, 'session', unixepoch()+?)")
        .bind(digest(&session))
        .bind(i64::from(AGE))
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;
    tx.commit().await.map_err(storage_error)?;
    Ok((
        StatusCode::NO_CONTENT,
        [(
            header::SET_COOKIE,
            session_cookie(COOKIE, &session, AGE, false),
        )],
    )
        .into_response())
}

async fn images(State(database): State<Database>) -> Result<Html<String>, StatusCode> {
    let catalog = sandbox_images::list(&database)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let catalog: ImageCatalog =
        serde_json::from_value(catalog).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    html(catalog)
}

async fn computers(State(database): State<Database>) -> Result<Html<String>, StatusCode> {
    let records = database
        .records(None)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let computers = records
        .into_iter()
        .map(serde_json::from_value)
        .collect::<Result<_, _>>()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    html(Computers { computers })
}

async fn providers(State(registry): State<Registry>) -> Result<Html<String>, StatusCode> {
    let releases = registry
        .list()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let installed = releases
        .into_iter()
        .map(|release| ProviderRelease {
            name: release.package.name,
            version: release.package.version,
            platform: format!("{} / {}", release.package.os, release.package.arch),
            active: release.active,
        })
        .collect();
    html(Providers { installed })
}

async fn authenticate(State(ui): State<Dashboard>, request: Request, next: Next) -> Response {
    if let Some(session) = cookie(request.headers(), COOKIE) {
        match sqlx::query("SELECT 1 FROM dashboard_credentials WHERE digest=? AND purpose='session' AND expires_at>unixepoch()").bind(digest(&session)).fetch_optional(&ui.database.pool).await{
            Ok(Some(_))=>return next.run(request).await,
            Ok(None)=>{},
            Err(err)=>return storage_error(err).into_response(),
        }
    }
    (StatusCode::UNAUTHORIZED, Html(include_str!("signin.html"))).into_response()
}

async fn protect(State(ui): State<Dashboard>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    if host != Some(&ui.authority) {
        if request.method() == "GET" && request.uri().path() == "/" {
            Redirect::temporary(&format!("{}/", ui.origin())).into_response()
        } else {
            StatusCode::FORBIDDEN.into_response()
        }
    } else if !request.method().is_safe() && origin != Some(&ui.origin()) {
        StatusCode::FORBIDDEN.into_response()
    } else {
        next.run(request).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sessions_survive_restart_and_expired_links_fail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.sqlite3");
        let addr = "127.0.0.1:1900".parse().unwrap();
        let ui = Dashboard::new(Database::open(&path).await.unwrap(), addr);
        let login = |url: String| {
            Json(Login {
                token: url.split_once('#').unwrap().1.to_owned(),
            })
        };
        let response = exchange(State(ui.clone()), login(ui.link().await.unwrap()))
            .await
            .unwrap();
        let expired = login(ui.link().await.unwrap());
        sqlx::query("UPDATE dashboard_credentials SET expires_at=unixepoch() WHERE purpose='link'")
            .execute(&ui.database.pool)
            .await
            .unwrap();
        assert_eq!(
            exchange(State(ui.clone()), expired).await.unwrap_err(),
            StatusCode::UNAUTHORIZED
        );
        ui.database.pool.close().await;
        let restarted = Dashboard::new(Database::open(&path).await.unwrap(), addr);
        assert_eq!(ui.origin(), restarted.origin());
        let app =
            Router::new()
                .route("/", get(|| async { "ok" }))
                .layer(middleware::from_fn_with_state(
                    restarted.clone(),
                    authenticate,
                ));
        let request = || {
            Request::builder()
                .header(
                    header::COOKIE,
                    response.headers()[header::SET_COOKIE].clone(),
                )
                .body(axum::body::Body::empty())
                .unwrap()
        };
        use tower::ServiceExt;
        assert_eq!(app.clone().oneshot(request()).await.unwrap().status(), 200);
        sqlx::query("UPDATE dashboard_credentials SET expires_at=0")
            .execute(&restarted.database.pool)
            .await
            .unwrap();
        assert_eq!(app.clone().oneshot(request()).await.unwrap().status(), 401);
        restarted.database.pool.close().await;
        assert_eq!(app.oneshot(request()).await.unwrap().status(), 500);
    }

    #[tokio::test]
    async fn dashboard_redirects_only_root_and_checks_the_request_origin() {
        use tower::ServiceExt;
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("local.sqlite"))
            .await
            .unwrap();
        let ui = Dashboard::new(db, "[::1]:8010".parse().unwrap());
        assert_eq!(ui.origin(), "http://[::1]:8010");
        let app = Router::new()
            .route("/", get(|| async { "page" }).post(|| async { "ok" }))
            .layer(middleware::from_fn_with_state(ui.clone(), protect));
        for (method, host, origin, status) in [
            ("GET", "other.test", "", StatusCode::TEMPORARY_REDIRECT),
            (
                "POST",
                "other.test",
                ui.origin().as_str(),
                StatusCode::FORBIDDEN,
            ),
            (
                "POST",
                &ui.authority,
                "http://other.test",
                StatusCode::FORBIDDEN,
            ),
            ("POST", &ui.authority, &ui.origin(), StatusCode::OK),
        ] {
            let request = Request::builder()
                .method(method)
                .header(header::HOST, host)
                .header(header::ORIGIN, origin)
                .body(axum::body::Body::empty())
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), status);
            if status.is_redirection() {
                assert_eq!(
                    response.headers()[header::LOCATION],
                    format!("{}/", ui.origin())
                );
            }
        }
    }
}
