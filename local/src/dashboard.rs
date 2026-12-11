//! Local browser dashboard. The browser credential is scoped to this process.
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Json, Router};
use base64::{engine::general_purpose::STANDARD, Engine};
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
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

/// A Pi session counts as working while its terminal produced output this recently.
const WORKING_WINDOW_SECONDS: u64 = 10;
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

pub(crate) fn router(database: Database, registry: Registry, password: &str) -> Router {
    let authorization = format!("Basic {}", STANDARD.encode(format!("magic:{password}")));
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
        .route("/compute/computers/:id/output", get(computer_output))
        .route("/compute/images", get(images))
        .with_state(database.clone())
        .merge(crate::templates::router(database.clone()))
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
        .layer(middleware::from_fn_with_state(
            Arc::new(authorization),
            authenticate,
        ))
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
    let activity = pi_activity(&database).await?;
    let mut details = computer_details(&database).await?;
    let mut computers = records
        .into_iter()
        .map(|record| computer_from(record, &activity, &mut details))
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
    let activity = pi_activity(&database).await?;
    let mut details = computer_details(&database).await?;
    let computer = computer_from(record, &activity, &mut details)?;
    html(ComputerPage { computer })
}

/// Loads expiry, end time, provider, pending cleanup, and template repositories
/// for every computer. Provider error text is left out because it can contain
/// credentials.
async fn computer_details(
    database: &Database,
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
        LEFT JOIN template_applications t ON t.sandbox_id=s.id",
    )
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

#[derive(Deserialize)]
struct OutputQuery {
    #[serde(default)]
    cursor: i64,
}

/// Returns Pi terminal output after `cursor` without attaching, so reading it
/// never takes over a CLI attachment or sends input.
async fn computer_output(
    State(database): State<Database>,
    Path(id): Path<Uuid>,
    Query(query): Query<OutputQuery>,
) -> Result<Json<Value>, StatusCode> {
    if query.cursor < 0 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let id = id.to_string();
    sqlx::query("SELECT 1 FROM local_pi_sessions WHERE id=?")
        .bind(&id)
        .fetch_optional(&database.pool)
        .await
        .map_err(internal)?
        .ok_or(StatusCode::NOT_FOUND)?;
    let chunks: Vec<(i64, Vec<u8>)> = sqlx::query_as(
        "SELECT start,data FROM local_pi_output WHERE session_id=? AND start+length(data)>? ORDER BY start LIMIT 16",
    )
    .bind(&id)
    .bind(query.cursor)
    .fetch_all(&database.pool)
    .await
    .map_err(internal)?;
    let size: Option<(i64, i64)> =
        sqlx::query_as("SELECT cols,rows FROM local_pi_clients WHERE session_id=?")
            .bind(&id)
            .fetch_optional(&database.pool)
            .await
            .map_err(internal)?;
    let (cols, rows) = size
        .filter(|(cols, rows)| *cols > 0 && *rows > 0)
        .unwrap_or((80, 24));
    let mut cursor = query.cursor;
    let mut output = Vec::new();
    for (start, data) in chunks {
        // Skip ahead past output that has been pruned.
        cursor = cursor.max(start);
        let offset = usize::try_from(cursor - start).map_err(internal)?;
        output.extend_from_slice(&data[offset..]);
        cursor = start + data.len() as i64;
    }
    Ok(Json(json!({
        "output": STANDARD.encode(output),
        "cursor": cursor,
        "cols": cols,
        "rows": rows,
    })))
}

/// Samples the processes running inside a computer. The command only reads
/// `/proc`, so it never changes the computer.
async fn computer_processes(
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
    let sandbox = sandboxes::execution_sandbox(&record).map_err(|_| StatusCode::CONFLICT)?;
    let result = dispatch_store(
        &Store::Sqlite(database),
        &registry,
        &binding,
        scope,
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
    .await
    .map_err(|_| StatusCode::BAD_GATEWAY)?;
    let ProviderValue::Exec(output) = result else {
        return Err(StatusCode::BAD_GATEWAY);
    };
    if output.timed_out || output.truncated || output.exit_code != Some(0) {
        return Err(StatusCode::BAD_GATEWAY);
    }
    serde_json::from_str(&output.stdout)
        .map(Json)
        .map_err(|_| StatusCode::BAD_GATEWAY)
}

/// Maps each Pi session id to its activity, or `None` when it is not running.
async fn pi_activity(
    database: &Database,
) -> Result<HashMap<String, Option<&'static str>>, StatusCode> {
    let sessions: Vec<(String, String, Value)> =
        sqlx::query_as("SELECT id,desired,snapshot FROM local_pi_sessions")
            .fetch_all(&database.pool)
            .await
            .map_err(internal)?;
    let now = now();
    Ok(sessions
        .into_iter()
        .map(|(id, desired, snapshot)| (id, activity_of(&desired, &snapshot, now)))
        .collect())
}

fn activity_of(desired: &str, snapshot: &Value, now: u64) -> Option<&'static str> {
    if desired != "running" || snapshot["status"] != "running" {
        return None;
    }
    let recent = snapshot["last_output_at"]
        .as_u64()
        .is_some_and(|at| now.saturating_sub(at) < WORKING_WINDOW_SECONDS);
    Some(if recent { "working" } else { "idle" })
}

fn computer_from(
    record: Value,
    activity: &HashMap<String, Option<&'static str>>,
    details: &mut HashMap<String, ComputerDetails>,
) -> Result<Computer, StatusCode> {
    let mut computer: Computer = serde_json::from_value(record).map_err(internal)?;
    computer.details = details.remove(&computer.id).unwrap_or_default();
    computer.pi_session = activity.contains_key(&computer.id);
    if computer.status == "running" {
        computer.activity = activity.get(&computer.id).copied().flatten();
    }
    Ok(computer)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default()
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

async fn authenticate(
    State(expected): State<Arc<String>>,
    request: Request,
    next: Next,
) -> Response {
    let supplied = request
        .headers()
        .get(header::AUTHORIZATION)
        .map(HeaderValue::as_bytes)
        .unwrap_or_default();
    let mut response = if super::credential_matches(supplied, expected.as_bytes()) {
        next.run(request).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            [(
                header::WWW_AUTHENTICATE,
                "Basic realm=\"MagicMtn dashboard\"",
            )],
        )
            .into_response()
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
        .headers_mut()
        .insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_sampler_fits_provider_arguments() {
        // Providers bound bounded exec to 32 arguments of 2 KiB each.
        let args = sampler_arguments();
        assert!(args.len() <= 32, "{}", args.len());
        assert!(args.iter().all(|arg| arg.len() <= 2048));
    }

    #[test]
    fn activity_follows_recent_output() {
        let now = 1_000;
        let running = |at: u64| json!({"status": "running", "last_output_at": at});
        assert_eq!(activity_of("running", &running(995), now), Some("working"));
        assert_eq!(activity_of("running", &running(980), now), Some("idle"));
        assert_eq!(
            activity_of("running", &json!({"status": "running"}), now),
            Some("idle")
        );
        assert_eq!(activity_of("stopped", &running(999), now), None);
        assert_eq!(
            activity_of("running", &json!({"status": "starting"}), now),
            None
        );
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
        let (ended, running, model) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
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
        sqlx::query("INSERT INTO local_models(id,binding,model) VALUES(?,'{}','{}')")
            .bind(model.to_string())
            .execute(&database.pool)
            .await?;
        sqlx::query(
            "INSERT INTO local_pi_sessions(id,model_id,provider,snapshot) VALUES(?,?,'test',?)",
        )
        .bind(running.to_string())
        .bind(model.to_string())
        .bind(json!({"status": "running", "last_output_at": now()}))
        .execute(&database.pool)
        .await?;

        let mut details = computer_details(&database).await.unwrap();
        let activity = pi_activity(&database).await.unwrap();
        let first = computer_from(
            database.get(running).await?.unwrap(),
            &activity,
            &mut details,
        )
        .unwrap();
        assert_eq!(first.activity, Some("working"));
        assert!(first.pi_session);
        assert_eq!(first.details.provider.as_deref(), Some("native 1.2.3"));
        assert_eq!(first.details.repositories, ["octo/repo"]);
        assert!(first.details.expires_in_seconds.unwrap() > 0);
        let second =
            computer_from(database.get(ended).await?.unwrap(), &activity, &mut details).unwrap();
        assert_eq!(second.activity, None);
        assert_eq!(second.details.provider.as_deref(), Some("native"));
        assert_eq!(second.details.cleanup_attempts, Some(2));
        assert!(second.details.ended_at.is_some());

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

    #[tokio::test]
    async fn router_serves_computer_routes() -> anyhow::Result<()> {
        use tower::ServiceExt;
        let dir = tempfile::tempdir()?;
        let database = Database::open(&dir.path().join("local.sqlite3")).await?;
        let id = Uuid::new_v4();
        insert_sandbox(&database, json!({"id": id, "status": "ended"})).await?;
        let app = router(database, Registry::from_releases(vec![])?, "secret");
        let authorization = format!("Basic {}", STANDARD.encode("magic:secret"));
        for (path, status) in [
            (format!("/compute/computers/{id}"), StatusCode::OK),
            (
                format!("/compute/computers/{id}/output"),
                StatusCode::NOT_FOUND,
            ),
            (
                format!("/compute/computers/{id}/processes"),
                StatusCode::CONFLICT,
            ),
        ] {
            let request = Request::builder()
                .uri(&path)
                .header(header::AUTHORIZATION, &authorization)
                .body(axum::body::Body::empty())?;
            assert_eq!(
                app.clone().oneshot(request).await?.status(),
                status,
                "{path}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn output_rejects_negative_cursor() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let database = Database::open(&dir.path().join("local.sqlite3")).await?;
        assert_eq!(
            computer_output(
                State(database),
                Path(Uuid::new_v4()),
                Query(OutputQuery { cursor: -1 })
            )
            .await
            .err(),
            Some(StatusCode::BAD_REQUEST)
        );
        Ok(())
    }

    #[tokio::test]
    async fn output_streams_from_cursor_without_attaching() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let database = Database::open(&dir.path().join("local.sqlite3")).await?;
        let (model, id) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query("INSERT INTO local_models(id,binding,model) VALUES(?,'{}','{}')")
            .bind(model.to_string())
            .execute(&database.pool)
            .await?;
        sqlx::query(
            "INSERT INTO local_pi_sessions(id,model_id,provider,snapshot) VALUES(?,?,'test',?)",
        )
        .bind(id.to_string())
        .bind(model.to_string())
        .bind(json!({"status": "running", "last_output_at": now()}))
        .execute(&database.pool)
        .await?;
        for (start, data) in [(0, "hello "), (6, "world")] {
            sqlx::query("INSERT INTO local_pi_output VALUES(?,?,?)")
                .bind(id.to_string())
                .bind(start)
                .bind(data.as_bytes())
                .execute(&database.pool)
                .await?;
        }
        let read = |cursor| {
            computer_output(
                State(database.clone()),
                Path(id),
                Query(OutputQuery { cursor }),
            )
        };
        let Json(body) = read(3)
            .await
            .map_err(|status| anyhow::anyhow!("{status}"))?;
        assert_eq!(
            STANDARD.decode(body["output"].as_str().unwrap())?,
            b"lo world"
        );
        assert_eq!(body["cursor"], 11);
        assert_eq!(
            (body["cols"].as_i64(), body["rows"].as_i64()),
            (Some(80), Some(24))
        );
        let Json(body) = read(11)
            .await
            .map_err(|status| anyhow::anyhow!("{status}"))?;
        assert_eq!(body["output"], "");
        let clients: i64 = sqlx::query_scalar("SELECT count(*) FROM local_pi_clients")
            .fetch_one(&database.pool)
            .await?;
        assert_eq!(clients, 0);
        assert_eq!(
            read(0).await.err(),
            None,
            "a fresh viewer reads from the oldest retained output"
        );
        assert_eq!(
            computer_output(
                State(database),
                Path(Uuid::new_v4()),
                Query(OutputQuery { cursor: 0 })
            )
            .await
            .err(),
            Some(StatusCode::NOT_FOUND)
        );
        Ok(())
    }
}
