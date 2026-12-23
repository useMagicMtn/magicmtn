//! Local browser dashboard. Browser sessions are separate from API credentials.
use axum::extract::{Path, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::routing::post;
use axum::{Json, Router};
use base64::{engine::general_purpose::STANDARD, Engine};
use magicmtn_auth::{cookie, digest, secret, session_cookie};
use magicmtn_engine::{
    provider_connections::{dispatch_store, Binding},
    sandbox_images,
    sandbox_storage::{sqlite::Database, Store},
    sandboxes,
};
use magicmtn_provider_framework::host::Registry;
use magicmtn_sdk::plugin::{Operation, SandboxOperation, Value as ProviderValue};
use magicmtn_web_ui::{
    html, Computer, ComputerDetails, ComputerPage, Computers, ImageCatalog, ProviderRelease,
    Providers,
};
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;
use uuid::Uuid;

/// Reads processes, load, memory, and disk from `/proc` inside a computer.
const PROCESSES: &str = include_str!("../runtime/processes.py");
/// Runs a base64 script split across arguments, since providers bound each argument to 2 KiB.
const LAUNCH: &str = "import base64,sys;exec(base64.b64decode(''.join(sys.argv[1:])))";

fn sampler_arguments() -> Vec<String> {
    let encoded = STANDARD.encode(PROCESSES);
    let mut args = vec!["-c".to_owned(), LAUNCH.to_owned()];
    args.extend(
        encoded
            .as_bytes()
            .chunks(1600)
            .map(|chunk| String::from_utf8(chunk.to_vec()).unwrap()),
    );
    args
}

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
        .route("/compute/computers/:id", get(computer))
        .route("/compute/images", get(images))
        .with_state(database.clone())
        .merge(
            crate::templates::router(database.clone())
                .layer(axum::Extension(registry.package_registries().clone())),
        )
        .merge(
            Router::new()
                .route("/compute/computers/:id/processes", get(computer_processes))
                .with_state((database, registry.clone())),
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
    let records = database.records(None).await.map_err(internal)?;
    let mut details = computer_details(&database, None).await?;
    let mut computers = records
        .into_iter()
        .map(|record| computer_from(record, &mut details))
        .collect::<Result<Vec<_>, _>>()?;
    // Running computers first; the sort is stable so each group stays newest first.
    computers.sort_by_key(|computer| computer.status != "running");
    html(Computers { computers })
}

async fn computer(
    State(database): State<Database>,
    Path(id): Path<Uuid>,
) -> Result<Html<String>, StatusCode> {
    let record = database
        .get(id)
        .await
        .map_err(internal)?
        .ok_or(StatusCode::NOT_FOUND)?;
    let mut details = computer_details(&database, Some(id)).await?;
    let computer = computer_from(record, &mut details)?;
    html(ComputerPage { computer })
}

/// Loads expiry, end time, provider, pending cleanup, and template repositories
/// for one computer, or for every computer without an `id`. Provider error text is left out because it can contain
/// credentials.
async fn computer_details(
    database: &Database,
    id: Option<Uuid>,
) -> Result<HashMap<String, ComputerDetails>, StatusCode> {
    type Row = (
        String,
        Option<i64>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i64>,
        Option<sqlx::types::Json<Vec<String>>>,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT s.id,
            unixepoch(s.expires_at)-unixepoch(),
            strftime('%Y-%m-%dT%H:%M:%SZ',json_extract(s.record,'$.end_time_ms')/1000,'unixepoch'),
            json_extract(s.record,'$.metadata._magicmtn_connection.pin.name'),
            json_extract(s.record,'$.metadata._magicmtn_connection.pin.version'),
            j.attempts,
            t.github_repos
        FROM sandboxes s
        LEFT JOIN sandbox_lifecycle_jobs j
            ON j.sandbox_id=s.id AND j.operation='terminate' AND j.completed_at IS NULL
        LEFT JOIN template_applications t ON t.sandbox_id=s.id
        WHERE ?1 IS NULL OR s.id=?1",
    )
    .bind(id.map(|id| id.to_string()))
    .fetch_all(&database.pool)
    .await
    .map_err(internal)?;
    Ok(rows
        .into_iter()
        .map(
            |(id, expires_in, ended_at, name, version, attempts, repos)| {
                let provider = name.map(|name| match version {
                    Some(version) => format!("{name} {version}"),
                    None => name,
                });
                let details = ComputerDetails {
                    expires_in_seconds: expires_in,
                    ended_at,
                    provider,
                    cleanup_attempts: attempts,
                    repositories: repos.map(|repos| repos.0).unwrap_or_default(),
                };
                (id, details)
            },
        )
        .collect())
}

/// Samples the processes running inside a computer. The command only reads
/// `/proc`, so it never changes the computer.
pub(super) async fn computer_processes(
    State((database, registry)): State<(Database, Registry)>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, StatusCode> {
    let record = database
        .get(id)
        .await
        .map_err(internal)?
        .ok_or(StatusCode::NOT_FOUND)?;
    if record["status"] != "running" {
        return Err(StatusCode::CONFLICT);
    }
    let binding: Binding =
        serde_json::from_value(record["metadata"]["_magicmtn_connection"].clone())
            .map_err(|_| StatusCode::CONFLICT)?;
    if !binding
        .manifest
        .capabilities
        .sandbox_operations
        .contains(&SandboxOperation::ExecBounded)
    {
        return Err(StatusCode::CONFLICT);
    }
    let scope = record["metadata"]["_magicmtn_scope"]
        .as_str()
        .ok_or(StatusCode::CONFLICT)?;
    // Provider calls in one scope share a provider connection and run one at a
    // time, so each sample uses its own scope instead of delaying terminal IO.
    let scope = format!("{scope}:monitor:{}", Uuid::new_v4());
    let sandbox = sandboxes::execution_sandbox(&record).map_err(|_| StatusCode::CONFLICT)?;
    // A browser that leaves drops this handler. The task still finishes the
    // sample and closes its provider connection.
    let sample = tokio::spawn(async move {
        let result = dispatch_store(
            &Store::Sqlite(database),
            &registry,
            &binding,
            &scope,
            Operation::SandboxExecBounded {
                sandbox,
                command: "python3".into(),
                args: sampler_arguments(),
                timeout_ms: 10_000,
                // Providers cap bounded output at 16 KiB; the sampler stays well below.
                max_output_bytes: 16_384,
            },
            Duration::from_secs(30),
            false,
        )
        .await;
        registry.release(&scope).await;
        result
    });
    let result = sample
        .await
        .map_err(internal)?
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    let ProviderValue::Exec(output) = result else {
        return Err(StatusCode::BAD_GATEWAY);
    };
    serde_json::from_str(&output.stdout)
        .map(Json)
        .map_err(|_| StatusCode::BAD_GATEWAY)
}

fn computer_from(
    record: Value,
    details: &mut HashMap<String, ComputerDetails>,
) -> Result<Computer, StatusCode> {
    let mut computer: Computer = serde_json::from_value(record).map_err(internal)?;
    computer.details = details.remove(&computer.id).unwrap_or_default();
    Ok(computer)
}

fn internal(_: impl std::fmt::Debug) -> StatusCode {
    StatusCode::INTERNAL_SERVER_ERROR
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
    use serde_json::json;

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

    #[test]
    fn process_sampler_fits_provider_arguments() {
        // Providers bound bounded exec to 32 arguments of 2 KiB each.
        let args = sampler_arguments();
        assert!(args.len() <= 32, "{}", args.len());
        assert!(args.iter().all(|arg| arg.len() <= 2048));
    }

    async fn insert_sandbox(database: &Database, record: Value) -> anyhow::Result<()> {
        sqlx::query("INSERT INTO sandboxes(id,record) VALUES(?,?)")
            .bind(record["id"].as_str().unwrap_or_default().to_owned())
            .bind(record)
            .execute(&database.pool)
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn computers_show_details_and_running_first() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let database = Database::open(&dir.path().join("local.sqlite3")).await?;
        sqlx::query("UPDATE workspace_template SET github_repos='[\"octo/repo\"]'")
            .execute(&database.pool)
            .await?;
        let (ended, running) = (Uuid::new_v4(), Uuid::new_v4());
        insert_sandbox(
            &database,
            json!({
                "id": ended, "status": "ended", "template": "base",
                "shutdown_reason": "sandbox_ttl_expired", "end_time_ms": 1_700_000_000_000_i64,
                "metadata": {"_magicmtn_connection": {"pin": {"name": "native"}}},
            }),
        )
        .await?;
        insert_sandbox(
            &database,
            json!({
                "id": running, "status": "running", "template": "base",
                "ttl_seconds": 3600, "initiator_type": "cli",
                "expires_at": "2999-01-01T00:00:00Z",
                "metadata": {"_magicmtn_connection": {"pin": {"name": "native", "version": "1.2.3"}}},
            }),
        )
        .await?;
        sqlx::query("INSERT INTO sandbox_lifecycle_jobs(sandbox_id,operation,provider_scope,attempts) VALUES(?,'terminate','scope',2)")
            .bind(ended.to_string())
            .execute(&database.pool)
            .await?;
        let mut details = computer_details(&database, None).await.unwrap();
        assert_eq!(details.len(), 2);
        let first = computer_from(database.get(running).await?.unwrap(), &mut details).unwrap();
        assert_eq!(first.details.provider.as_deref(), Some("native 1.2.3"));
        assert_eq!(first.details.repositories, ["octo/repo"]);
        assert!(first.details.expires_in_seconds.unwrap() > 0);
        let second = computer_from(database.get(ended).await?.unwrap(), &mut details).unwrap();
        assert_eq!(second.details.provider.as_deref(), Some("native"));
        assert_eq!(second.details.cleanup_attempts, Some(2));
        assert!(second.details.ended_at.is_some());

        let one = computer_details(&database, Some(running)).await.unwrap();
        assert_eq!(one.keys().collect::<Vec<_>>(), [&running.to_string()]);

        let Html(list) = computers(State(database.clone())).await.unwrap();
        assert!(list.find(&running.to_string()) < list.find(&ended.to_string()));
        let Html(page) = computer(State(database.clone()), Path(running))
            .await
            .unwrap();
        assert!(page.contains(&running.to_string()));
        assert_eq!(
            computer(State(database), Path(Uuid::new_v4())).await.err(),
            Some(StatusCode::NOT_FOUND)
        );
        Ok(())
    }

    #[tokio::test]
    async fn processes_require_a_running_capable_computer() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let database = Database::open(&dir.path().join("local.sqlite3")).await?;
        let registry = Registry::from_releases(vec![])?;
        let (ended, unbound) = (Uuid::new_v4(), Uuid::new_v4());
        insert_sandbox(&database, json!({"id": ended, "status": "ended"})).await?;
        insert_sandbox(
            &database,
            json!({"id": unbound, "status": "running", "metadata": {}}),
        )
        .await?;
        let sample = |id| computer_processes(State((database.clone(), registry.clone())), Path(id));
        assert_eq!(
            sample(Uuid::new_v4()).await.err(),
            Some(StatusCode::NOT_FOUND)
        );
        assert_eq!(sample(ended).await.err(), Some(StatusCode::CONFLICT));
        assert_eq!(sample(unbound).await.err(), Some(StatusCode::CONFLICT));
        Ok(())
    }
}
