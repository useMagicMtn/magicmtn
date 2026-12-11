mod streaming;
use crate::{terminal_ui, Api};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use clap::Subcommand;
use reqwest::Method;
use serde_json::{json, Value};
use std::{
    fs,
    io::{IsTerminal, Read, Write},
    mem::DropGuard,
    path::PathBuf,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Subcommand)]
pub enum Commands {
    /// Print the current sign-in state and public account profile as JSON
    #[command(hide = true)]
    Account,
    /// Install Pi through the agent registry
    #[command(hide = true)]
    Install,
    /// Print available models and the default image as JSON
    #[command(hide = true)]
    Catalog {
        /// Refresh provider model discovery and replace the cached catalog
        #[arg(long)]
        refresh: bool,
    },
    /// Save the default inference model for this account and organization
    #[command(hide = true)]
    Defaults {
        #[arg(long, required_unless_present = "use_pi", conflicts_with = "use_pi")]
        model: Option<Uuid>,
        #[arg(long)]
        use_pi: bool,
    },
    /// List Pi workspaces; a table at a terminal, JSON otherwise
    #[command(
        after_help = "Examples:\n  magic pi list\n  magic pi list --all\n  magic pi list | jq '.workspaces[].id'"
    )]
    List {
        /// Include workspaces that have ended
        #[arg(long)]
        all: bool,
    },
    /// Create a workspace using MagicMtn Canonical
    Create {
        /// MagicMtn model registration for workspace inference
        #[arg(
            long,
            required_unless_present = "pi_connection",
            conflicts_with = "pi_connection"
        )]
        model: Option<Uuid>,
        /// Explicitly connected Pi inference profile (credentials stay in the gateway)
        #[arg(long)]
        pi_connection: Option<Uuid>,
        /// Require a specific verified Canonical revision
        #[arg(long)]
        canonical_revision: Option<i64>,
        /// Select an enabled sandbox connection in the workspace
        #[arg(long)]
        sandbox_connection_id: Option<Uuid>,
        /// UUID for this creation request (generated automatically if omitted).
        /// Reuse it only to inspect/recover the same creation request.
        #[arg(long, value_name = "UUID")]
        idempotency_key: Option<Uuid>,
    },
    /// Create a managed local Pi session using the prepared default image
    #[command(hide = true)]
    LocalCreate {
        #[arg(long)]
        provider: String,
        #[arg(long)]
        model: Option<Uuid>,
        #[arg(long)]
        idempotency_key: Option<Uuid>,
    },
    /// Connect an API-key Pi model to the trusted gateway; read JSON on stdin
    #[command(hide = true)]
    Connect,
    /// List this account's connected inference profiles (never credentials)
    Connections,
    /// Revoke gateway access to a connected inference credential
    Disconnect { id: Uuid },
    /// Show Pi's status in a workspace
    #[command(after_help = "Examples:\n  magic pi status 1a2b3c4d")]
    Status {
        /// Workspace ID or unique prefix
        id: String,
    },
    /// Stop Pi without deleting the computer
    #[command(
        after_help = "Examples:\n  magic pi stop 1a2b3c4d\n  magic pi attach 1a2b3c4d     # restarts Pi, then attaches"
    )]
    Stop {
        /// Workspace ID or unique prefix
        id: String,
    },
    /// Restart Pi using its saved conversation
    Restart {
        /// Workspace ID or unique prefix
        id: String,
    },
    /// Connect your terminal to Pi inside a workspace; Ctrl+] disconnects
    #[command(
        after_help = "Examples:\n  magic pi attach            # the only workspace, or choose from a list\n  magic pi attach 1a2b3c4d"
    )]
    Attach {
        /// Workspace ID or unique prefix; choose from a list when omitted
        id: Option<String>,
    },
    /// Terminate a workspace and delete its computer
    #[command(after_help = "Examples:\n  magic pi terminate 1a2b3c4d")]
    Terminate {
        /// Workspace ID or unique prefix
        id: String,
    },
    /// Issue a short-lived, model-scoped provider configuration for the pi extension
    #[command(hide = true)]
    Inference {
        #[arg(long)]
        model: Uuid,
    },
    /// Report a Pi extension operation failure without forwarding its message
    #[command(hide = true)]
    ReportError {
        #[arg(long, value_parser = ["attach", "create", "resume", "restart"])]
        operation: String,
    },
}
impl Commands {
    pub(crate) fn operation(&self) -> &'static str {
        match self {
            Self::Account => "account",
            Self::Install => "install",
            Self::Catalog { .. } => "catalog",
            Self::Defaults { .. } => "defaults",
            Self::List { .. } => "list",
            Self::Create { .. } => "create",
            Self::LocalCreate { .. } => "create",
            Self::Connect => "connect",
            Self::Connections => "connections",
            Self::Disconnect { .. } => "disconnect",
            Self::Status { .. } => "status",
            Self::Stop { .. } => "stop",
            Self::Restart { .. } => "restart",
            Self::Attach { .. } => "attach",
            Self::Terminate { .. } => "terminate",
            Self::Inference { .. } => "inference",
            Self::ReportError { .. } => "report",
        }
    }
}
pub(crate) fn install_extension() -> Result<PathBuf> {
    let root = std::env::var_os("PI_CODING_AGENT_DIR")
        .map(PathBuf::from)
        .unwrap_or(
            PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).join(".pi/agent"),
        );
    let directory = root.join("extensions/magicmtn");
    write_extension(&directory, &std::env::current_exe()?)?;
    Ok(directory)
}

fn write_extension(directory: &std::path::Path, executable: &std::path::Path) -> Result<()> {
    fs::create_dir_all(directory)?;
    fs::write(
        directory.join("index.js"),
        include_str!("../../interfaces/pi/index.js").replace(
            "const magicExecutable = null;",
            &format!(
                "const magicExecutable = {};",
                serde_json::to_string(executable)?
            ),
        ),
    )?;
    fs::write(
        directory.join("workspace.js"),
        include_str!("../../interfaces/pi/workspace.js"),
    )?;
    fs::write(
        directory.join("picker.js"),
        include_str!("../../interfaces/pi/picker.js"),
    )?;
    fs::write(
        directory.join("inference.js"),
        include_str!("../../interfaces/pi/inference.js"),
    )?;
    fs::write(
        directory.join("local.js"),
        include_str!("../../interfaces/pi/local.js"),
    )?;
    fs::write(directory.join("package.json"), "{\"type\":\"module\"}\n")?;
    Ok(())
}
pub async fn run(api: &Api, command: Commands) -> Result<()> {
    if api.local && !matches!(&command, Commands::Account | Commands::Install) {
        return run_local(api, command).await;
    }
    let result = match command {
        Commands::Account => crate::authentication::account(api).await?,
        Commands::Install => {
            return crate::agents::run(
                api,
                crate::agents::Commands::Install { agent: "pi".into() },
            )
            .await;
        }
        Commands::Catalog { refresh } => catalog_with_refresh(api, refresh).await?,
        Commands::Defaults { model, use_pi } => {
            let catalog = catalog(api).await?;
            let selected_model = use_pi
                || catalog["models"]
                    .as_array()
                    .context("model catalog missing")?
                    .iter()
                    .any(|m| {
                        Some(m["id"].as_str().unwrap_or_default())
                            == model.as_ref().map(|id| id.to_string()).as_deref()
                    });
            ensure!(selected_model, "select an available MagicMtn model");
            let path = defaults_path(api, &catalog)?;
            let mut file = tempfile::NamedTempFile::new_in(
                path.parent().context("preferences directory missing")?,
            )?;
            let mut defaults =
                json!({"model_id":model,"inference_source":if use_pi{"pi"}else{"magicmtn"}});
            if let Some(connection) = catalog["defaults"].get("pi_connection_id") {
                defaults["pi_connection_id"] = connection.clone();
            }
            serde_json::to_writer(&mut file, &defaults)?;
            file.flush()?;
            file.as_file().sync_all()?;
            file.persist(path).context("saving workspace defaults")?;
            json!({"saved":true})
        }
        Commands::List { all } => return list_workspaces(api, all).await,
        Commands::Create {
            model,
            pi_connection,
            canonical_revision,
            sandbox_connection_id,
            idempotency_key,
        } => {
            let key = idempotency_key.unwrap_or_else(Uuid::new_v4);
            eprintln!("Creating workspace {key}. If interrupted, inspect `magic pi list`; do not create a replacement blindly.");
            let mut body =
                json!({"model_id":model,"pi_connection_id":pi_connection,"idempotency_key":key});
            if let Some(revision) = canonical_revision {
                body["canonical_revision"] = json!(revision);
            }
            if let Some(connection) = sandbox_connection_id {
                body["sandbox_connection_id"] = json!(connection);
            }
            api.request(
                Method::POST,
                "v1/pi/workspaces",
                Some(crate::configuration::creation_body(body)?),
            )
            .await?
        }
        Commands::LocalCreate { .. } => bail!("local-create requires local mode"),
        Commands::Connect => {
            let mut input = String::new();
            std::io::stdin().take(32769).read_to_string(&mut input)?;
            ensure!(input.len() <= 32768, "connection input too large");
            let value: Value =
                serde_json::from_str(&input).context("expected model and api_key JSON on stdin")?;
            let connection = api
                .request(Method::POST, "v1/pi/inference-connections", Some(value))
                .await?;
            let catalog = catalog(api).await?;
            let path = defaults_path(api, &catalog)?;
            let mut defaults = catalog["defaults"].clone();
            defaults["pi_connection_id"] = connection["id"].clone();
            let mut file = tempfile::NamedTempFile::new_in(
                path.parent().context("preferences directory missing")?,
            )?;
            serde_json::to_writer(&mut file, &defaults)?;
            file.flush()?;
            file.as_file().sync_all()?;
            file.persist(path)
                .context("saving connected Pi inference")?;
            connection
        }
        Commands::Connections => {
            api.request(Method::GET, "v1/gateway-inference-connections", None)
                .await?
        }
        Commands::Disconnect { id } => {
            api.request(
                Method::POST,
                &format!("v1/gateway-inference-connections/{id}/revoke"),
                Some(json!({})),
            )
            .await?
        }
        Commands::Status { id } => return show_status(api, id).await,
        Commands::Stop { id } => {
            let id = workspace(api, Some(id)).await?;
            api.request(
                Method::POST,
                &format!("v1/pi/workspaces/{id}/stop"),
                Some(json!({})),
            )
            .await?
        }
        Commands::Restart { id } => {
            let id = workspace(api, Some(id)).await?;
            api.request(
                Method::POST,
                &format!("v1/pi/workspaces/{id}/restart"),
                Some(json!({})),
            )
            .await?
        }
        Commands::Attach { id } => return resume(api, id).await,
        Commands::Terminate { id } => {
            let id = workspace(api, Some(id)).await?;
            api.request(
                Method::POST,
                &format!("v1/pi/workspaces/{id}/terminate"),
                Some(json!({})),
            )
            .await?
        }
        Commands::Inference { model } => {
            api.request(
                Method::POST,
                "v1/pi/inference",
                Some(json!({"model_id":model})),
            )
            .await?
        }
        Commands::ReportError { operation } => {
            crate::telemetry::report(
                "pi-extension",
                &operation,
                &anyhow::anyhow!("Pi extension operation failed"),
            );
            json!({"reported":true})
        }
    };
    print_result(&result)
}

async fn run_local(api: &Api, command: Commands) -> Result<()> {
    let result = match command {
        Commands::Catalog { refresh } => crate::model_catalog::catalog(api, refresh).await?,
        Commands::Defaults { model: Some(model), use_pi: false } => api.request(Method::POST, "v1/pi/defaults", Some(json!({"model_id":model}))).await?,
        Commands::List { all } => return list_workspaces(api, all).await,
        Commands::LocalCreate { provider, model, idempotency_key } => {
            let id = idempotency_key.unwrap_or_else(Uuid::new_v4);
            eprintln!("Creating local Pi session {id}");
            api.request(Method::POST, "v1/pi/workspaces", Some(json!({"provider":provider,"model_id":model,"idempotency_key":id}))).await?
        }
        Commands::Status { id } => return show_status(api, id).await,
        Commands::Stop { id } => { let id = workspace(api, Some(id)).await?; api.request(Method::POST, &format!("v1/pi/workspaces/{id}/stop"), Some(json!({}))).await? }
        Commands::Restart { id } => { let id = workspace(api, Some(id)).await?; api.request(Method::POST, &format!("v1/pi/workspaces/{id}/restart"), Some(json!({}))).await? }
        Commands::Terminate { id } => { let id = workspace(api, Some(id)).await?; api.request(Method::POST, &format!("v1/pi/workspaces/{id}/terminate"), Some(json!({}))).await? }
        Commands::Attach { id } => return resume(api, id).await,
        _ => bail!("use /magic default to choose local inference and /magic new to choose the sandbox backend"),
    };
    print_result(&result)
}

/// `pi list` and `pi status` print tables for people at a terminal. Piped
/// output, which the Pi extension reads, stays compact JSON.
/// Results for scripts and the Pi extension: one line of compact JSON.
fn print_result(result: &Value) -> Result<()> {
    println!("{}", serde_json::to_string(result)?);
    Ok(())
}

/// Whether Pi's workspace still exists. Lists and pickers hide the others.
fn is_active(status: &str) -> bool {
    !matches!(status, "terminated" | "terminating" | "ended")
}

/// `pi list`: a table of active workspaces at a terminal, JSON otherwise.
async fn list_workspaces(api: &Api, all: bool) -> Result<()> {
    let list = api.request(Method::GET, "v1/pi/workspaces", None).await?;
    if !std::io::stdout().is_terminal() {
        return print_result(&list);
    }
    let workspaces = list["workspaces"]
        .as_array()
        .context("invalid Pi workspace list")?;
    let shown = workspaces
        .iter()
        .filter(|workspace| all || is_active(workspace["status"].as_str().unwrap_or("")));
    let rows = workspace_rows(shown, workspaces, &models(api).await);
    let header = ["ID", "STATUS", "PROVIDER", "MODEL"];
    for line in terminal_ui::render_table(Some(&header), &rows) {
        println!("{line}");
    }
    if workspaces.is_empty() {
        eprintln!("No Pi workspaces. Start one with /magic new in Pi.");
    }
    match workspaces.len() - rows.len() {
        0 => {}
        1 => eprintln!("Hidden: 1 workspace that has ended; show it with --all."),
        hidden => eprintln!("Hidden: {hidden} workspaces that have ended; show them with --all."),
    }
    Ok(())
}

/// `pi status`: the fields people need at a terminal, JSON otherwise.
async fn show_status(api: &Api, id: String) -> Result<()> {
    let id = workspace(api, Some(id)).await?;
    let session = api
        .request(Method::GET, &format!("v1/pi/workspaces/{id}/session"), None)
        .await?;
    if !std::io::stdout().is_terminal() {
        return print_result(&session);
    }
    for line in status_view(&session, &models(api).await) {
        println!("{line}");
    }
    Ok(())
}

fn status_view(session: &Value, models: &[Value]) -> Vec<String> {
    let field = |key: &str| session[key].as_str().unwrap_or("").to_owned();
    let mut rows = vec![
        vec!["Workspace".to_owned(), terminal_ui::short_id(field("id"))],
        vec!["Status".to_owned(), field("status")],
        vec!["Model".to_owned(), model_name(models, &session["model_id"])],
        vec!["Provider".to_owned(), field("provider")],
    ];
    if let Some(code) = session["exit_code"].as_i64() {
        rows.push(vec!["Exit code".to_owned(), code.to_string()]);
    }
    if !field("error_category").is_empty() {
        rows.push(vec!["Error".to_owned(), field("error_category")]);
    }
    terminal_ui::render_table(None, &rows)
}

/// The model catalog, for display names. A convenience: without it, short
/// model IDs show.
async fn models(api: &Api) -> Vec<Value> {
    match crate::model_catalog::catalog(api, false).await {
        Ok(catalog) => catalog["models"].as_array().cloned().unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

fn model_name(models: &[Value], id: &Value) -> String {
    models
        .iter()
        .find(|model| &model["id"] == id)
        .and_then(|model| model["display_name"].as_str())
        .map(|name| crate::table_cell(name, 32))
        .unwrap_or_else(|| terminal_ui::short_id(id.as_str().unwrap_or("")))
}

/// One row per workspace for the list and the picker. IDs are as short as
/// they can be while staying unique among `all`, since prefixes are matched
/// against every workspace.
fn workspace_rows<'a>(
    shown: impl IntoIterator<Item = &'a Value>,
    all: &[Value],
    models: &[Value],
) -> Vec<Vec<String>> {
    let length = crate::short_id_length(all);
    shown
        .into_iter()
        .map(|workspace| {
            let id = workspace["id"].as_str().unwrap_or("");
            vec![
                id.get(..length).unwrap_or(id).to_owned(),
                workspace["status"].as_str().unwrap_or("").to_owned(),
                workspace["provider"].as_str().unwrap_or("").to_owned(),
                model_name(models, &workspace["model_id"]),
            ]
        })
        .collect()
}

/// Resolve a workspace from a full ID or unique prefix. With no ID, use the
/// only active workspace or ask in a terminal.
async fn workspace(api: &Api, id: Option<String>) -> Result<Uuid> {
    let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    workspace_in(api, id, interactive).await
}

async fn workspace_in(api: &Api, id: Option<String>, interactive: bool) -> Result<Uuid> {
    if let Some(full) = id.as_deref().and_then(|id| id.parse::<Uuid>().ok()) {
        return Ok(full);
    }
    if let Some(id) = &id {
        crate::validate_id(id).context("expected a Pi workspace ID or unique prefix")?;
    }
    let list = api.request(Method::GET, "v1/pi/workspaces", None).await?;
    let workspaces = list["workspaces"]
        .as_array()
        .context("invalid Pi workspace list")?;
    let chosen = match &id {
        Some(prefix) => match_prefix(workspaces, prefix)?,
        None => {
            let active: Vec<&Value> = workspaces
                .iter()
                .filter(|workspace| is_active(workspace["status"].as_str().unwrap_or("")))
                .collect();
            match active.as_slice() {
                [] => bail!("no active Pi workspaces; start one with /magic new in Pi"),
                [only] => {
                    let id = only["id"].as_str().unwrap_or_default().to_owned();
                    eprintln!(
                        "Using Pi workspace {}, the only active workspace",
                        terminal_ui::short_id(&id)
                    );
                    id
                }
                _ => {
                    ensure!(
                        interactive,
                        "specify a Pi workspace ID; run `magic pi list` to see workspaces"
                    );
                    // The same columns as `magic pi list`, noting which
                    // workspaces need Pi restarted.
                    let mut rows =
                        workspace_rows(active.iter().copied(), workspaces, &models(api).await);
                    for (row, workspace) in rows.iter_mut().zip(&active) {
                        if needs_restart(workspace["status"].as_str().unwrap_or("")) {
                            row.push("(attaching restarts Pi)".to_owned());
                        }
                    }
                    let choices: Vec<(String, String)> = active
                        .iter()
                        .map(|workspace| workspace["id"].as_str().unwrap_or_default().to_owned())
                        .zip(terminal_ui::render_table(None, &rows))
                        .collect();
                    terminal_ui::pick_in_terminal("Choose a Pi workspace", &choices)?
                }
            }
        }
    };
    chosen.parse().context("invalid Pi workspace ID")
}

fn match_prefix(workspaces: &[Value], prefix: &str) -> Result<String> {
    let prefix = prefix.to_ascii_lowercase();
    let matches: Vec<&str> = workspaces
        .iter()
        .filter_map(|workspace| workspace["id"].as_str())
        .filter(|id| id.starts_with(&prefix))
        .collect();
    match matches.as_slice() {
        [only] => Ok((*only).to_owned()),
        [] => bail!("no Pi workspace matches `{prefix}`; run `magic pi list` to see workspaces"),
        _ => bail!(
            "more than one Pi workspace ID starts with `{prefix}`; use more characters of the ID"
        ),
    }
}

pub(crate) fn defaults_path(api: &Api, catalog: &Value) -> Result<PathBuf> {
    use sha2::{Digest, Sha256};
    let organization: Uuid = catalog["scope"]["organization_id"]
        .as_str()
        .context("organization missing")?
        .parse()?;
    let user: Uuid = catalog["scope"]["user_id"]
        .as_str()
        .context("account missing")?
        .parse()?;
    let key = Sha256::digest(format!("{}|{organization}|{user}", api.base).as_bytes());
    let directory = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?)
        .join(".config/magicmtn/cli");
    fs::create_dir_all(&directory)?;
    Ok(directory.join(format!("defaults-{key:x}.json")))
}

async fn catalog(api: &Api) -> Result<Value> {
    catalog_with_refresh(api, false).await
}

async fn catalog_with_refresh(api: &Api, refresh: bool) -> Result<Value> {
    let mut catalog = crate::model_catalog::catalog(api, refresh).await?;
    let saved = match fs::read(defaults_path(api, &catalog)?) {
        Ok(bytes) => Some(
            serde_json::from_slice::<Value>(&bytes).context("invalid saved workspace defaults")?,
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error).context("reading workspace defaults"),
    };
    if let Some(saved) = saved {
        if let Some(connection) = saved.get("pi_connection_id") {
            catalog["defaults"]["pi_connection_id"] = connection.clone();
        }
        catalog["defaults"]["inference_source"] = saved
            .get("inference_source")
            .cloned()
            .unwrap_or(json!("magicmtn"));
        if catalog["models"]
            .as_array()
            .is_some_and(|models| models.iter().any(|m| m["id"] == saved["model_id"]))
        {
            catalog["defaults"]["model_id"] = saved["model_id"].clone();
        }
    }
    Ok(catalog)
}

pub(crate) async fn managed_creation_body(
    api: &Api,
    model: Option<Uuid>,
    pi_connection: Option<Uuid>,
    key: Uuid,
) -> Result<Value> {
    let mut body = json!({"idempotency_key": key});
    if let Some(model) = model {
        body["model_id"] = json!(model);
    } else if let Some(connection) = pi_connection {
        body["pi_connection_id"] = json!(connection);
    } else {
        let catalog = catalog(api).await?;
        let defaults = &catalog["defaults"];
        if defaults["inference_source"] == "pi" {
            let connection: Uuid = serde_json::from_value(defaults["pi_connection_id"].clone())
                .context(
                "Connect your Pi inference with /magic new, or select --model or --pi-connection",
            )?;
            body["pi_connection_id"] = json!(connection);
        } else {
            let model: Uuid = serde_json::from_value(defaults["model_id"].clone())
                .context("Select an available inference model with /magic default or --model")?;
            body["model_id"] = json!(model);
        }
    }
    crate::configuration::creation_body(body)
}
/// Pi has stopped inside the workspace, so attaching would only replay its
/// last screen. The Pi extension's Resume restarts it first; so does attach.
fn needs_restart(status: &str) -> bool {
    matches!(status, "exited" | "stopped")
}

/// Attach to a workspace, restarting Pi first when it has exited or stopped.
async fn resume(api: &Api, id: Option<String>) -> Result<()> {
    let id = workspace(api, id).await?;
    let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    ensure_running(api, id, interactive, Duration::from_millis(500), |status| {
        let question = format!(
            "Pi has {status} in {}. Restart it and attach?",
            terminal_ui::short_id(id)
        );
        terminal_ui::yes_no_in_terminal(&question, true)
    })
    .await?;
    attach(api, id).await
}

/// Make sure Pi is running in the workspace, restarting it if the person
/// agrees; `ask` receives Pi's current status.
async fn ensure_running(
    api: &Api,
    id: Uuid,
    interactive: bool,
    poll: Duration,
    ask: impl FnOnce(&str) -> Result<bool>,
) -> Result<()> {
    let path = format!("v1/pi/workspaces/{id}/session");
    let session = api.request(Method::GET, &path, None).await?;
    let status = session["status"].as_str().unwrap_or("").to_owned();
    if !needs_restart(&status) {
        return Ok(());
    }
    ensure!(
        interactive,
        "Pi has {status} in workspace {}; run `magic pi restart {}`, then attach",
        terminal_ui::short_id(id),
        terminal_ui::short_id(id)
    );
    if !ask(&status)? {
        return Err(terminal_ui::Cancelled.into());
    }
    api.request(
        Method::POST,
        &format!("v1/pi/workspaces/{id}/restart"),
        Some(json!({})),
    )
    .await?;
    eprintln!("Restarting Pi in {}…", terminal_ui::short_id(id));
    let started = Instant::now();
    loop {
        let session = api.request(Method::GET, &path, None).await?;
        match session["status"].as_str().unwrap_or("") {
            "running" => return Ok(()),
            "" | "starting" | "pending" => {}
            status => bail!(
                "Pi is {status} after restarting; see `magic pi status {}`",
                terminal_ui::short_id(id)
            ),
        }
        ensure!(
            started.elapsed() < Duration::from_secs(120),
            "Pi is still starting; try `magic pi attach {}` again shortly",
            terminal_ui::short_id(id)
        );
        tokio::time::sleep(poll).await;
    }
}

async fn attach(api: &Api, id: Uuid) -> Result<()> {
    terminal(
        api,
        &format!("v1/pi/workspaces/{id}/terminal"),
        &format!("workspace {id}"),
    )
    .await
}

pub(crate) async fn sandbox_shell(api: &Api, id: &str) -> Result<()> {
    terminal(
        api,
        &format!("v1/sandboxes/{id}/terminal"),
        &format!("computer {id}"),
    )
    .await
}

pub(crate) async fn terminal(api: &Api, path: &str, label: &str) -> Result<()> {
    ensure!(
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        "this command requires an interactive terminal"
    );
    let (cols, rows) = crossterm::terminal::size()?;
    eprintln!("Connecting {label} (Ctrl+] disconnects; the computer keeps running)…");
    let attached = api
        .request(Method::POST, path, Some(json!({"cols":cols,"rows":rows,"error_reporting":crate::configuration::error_reporting()?})))
        .await?;
    // WebSocket upgrades require HTTP/1.1 at TLS negotiation too. A request's
    // version alone does not prevent ALPN from choosing HTTP/2 and dropping
    // the Connection/Upgrade headers at the HTTPS ingress.
    let gateway_client = crate::http_client_builder()?.http1_only().build()?;
    let gateway = attached["poll_url"]
        .as_str()
        .map(url_for_gateway)
        .transpose()?;
    let attachment_token = attached["token"].as_str();
    ensure!(
        gateway.is_some() == attachment_token.is_some(),
        "incomplete gateway attachment"
    );
    let client_id = attached["client_id"]
        .as_str()
        .context("terminal client ID missing")?;
    let mut cursor = attached["cursor"]
        .as_u64()
        .context("terminal cursor missing")?;
    crossterm::terminal::enable_raw_mode()?;
    let _terminal = DropGuard::new((), |()| {
        // Remote pi can still be running when we detach. Restore the keyboard,
        // mouse and paste modes that its normal exit would have released.
        let _ = std::io::stdout().write_all(b"\x1b[?2004l\x1b[<u\x1b[>4;0m\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l\x1b[?1006l\x1b[?2031l\x1b[?2026l\x1b[0m");
        let _ = crossterm::execute!(
            std::io::stdout(),
            crossterm::terminal::LeaveAlternateScreen,
            crossterm::cursor::Show
        );
        let _ = crossterm::terminal::disable_raw_mode();
    });
    // A separate screen keeps the suspended local pi display intact.
    crossterm::execute!(std::io::stdout(), crossterm::terminal::EnterAlternateScreen)?;
    // Native thread: a blocked stdin read must not keep the Tokio runtime alive
    // after detach. Bounded buffering also prevents unlimited pasted input.
    let (sender, mut receiver) = tokio::sync::mpsc::channel::<Vec<u8>>(8);
    std::thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        loop {
            let mut buffer = vec![0; 4096];
            match input.read(&mut buffer) {
                Ok(0) | Err(_) => {
                    let _ = sender.blocking_send(vec![]);
                    break;
                }
                Ok(n) => {
                    buffer.truncate(n);
                    if sender.blocking_send(buffer).is_err() {
                        break;
                    }
                }
            }
        }
    });
    if let Some(stream) = attached["stream_url"].as_str() {
        return streaming::attach(
            gateway_client,
            url_for_gateway(stream)?,
            gateway,
            attachment_token.context("terminal stream token missing")?,
            client_id,
            cursor,
            receiver,
        )
        .await;
    }
    let mut seq = 0_u64;
    let mut input_tail = Vec::new();
    let mut pending_input = Vec::new();
    let mut stdout = std::io::stdout();
    loop {
        let mut input = std::mem::take(&mut pending_input);
        while input.len() < 20 * 1024 {
            match receiver.try_recv() {
                Ok(bytes) if bytes.is_empty() => return Ok(()),
                Ok(bytes) => input.extend(bytes),
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => break,
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => return Ok(()),
            }
        }
        let mut inspected = input_tail;
        inspected.extend(&input);
        if detach_requested(&inspected) {
            return Ok(());
        }
        input_tail = inspected[inspected.len().saturating_sub(32)..].to_vec();
        seq += 1;
        let (cols, rows) = crossterm::terminal::size()?;
        let body = json!({"client_id":client_id,"seq":seq,"input":B64.encode(input),"cursor":cursor,"cols":cols,"rows":rows});
        let poll_path = format!("{path}/poll");
        let started = Instant::now();
        let response = loop {
            let request = if let Some(url) = &gateway {
                gateway_client
                    .post(url.clone())
                    .bearer_auth(attachment_token.unwrap())
            } else {
                api.authenticated(api.client.post(api.base.join(&poll_path)?))
            };
            let result = request
                .timeout(Duration::from_secs(5))
                .json(&body)
                .send()
                .await;
            match result {
                Ok(response) if response.status().is_success() => {
                    break response.json::<Value>().await?
                }
                Ok(response)
                    if response.status().is_client_error()
                        && response.status() != reqwest::StatusCode::TOO_MANY_REQUESTS =>
                {
                    bail!("terminal disconnected: {}", response.text().await?)
                }
                _ if started.elapsed() > Duration::from_secs(15) => {
                    bail!("terminal connection lost; reconnect to {label}")
                }
                _ => tokio::time::sleep(Duration::from_millis(250)).await,
            }
        };
        if response["lost"] == true {
            stdout.write_all(b"\r\n[Some earlier terminal output is no longer buffered.]\r\n")?;
        }
        let output = B64.decode(
            response["output"]
                .as_str()
                .context("terminal output missing")?,
        )?;
        stdout.write_all(&output)?;
        stdout.flush()?;
        cursor = response["cursor"]
            .as_u64()
            .context("terminal cursor missing")?;
        if let Some(code) = response["exit_code"].as_i64() {
            if code != 0 {
                bail!("remote terminal exited with status {code}");
            }
            return Ok(());
        }
        if output.is_empty() {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(60)) => {},
                bytes = receiver.recv() => match bytes {
                    Some(bytes) if !bytes.is_empty() => pending_input = bytes,
                    _ => return Ok(()),
                },
            }
        }
    }
}

// Match legacy, Kitty and xterm modifyOtherKeys encodings of Ctrl+]. A short
// tail is retained by attach() because terminal sequences can span reads.
fn detach_requested(bytes: &[u8]) -> bool {
    bytes.contains(&0x1d)
        || [
            b"\x1b[93;5u".as_slice(),
            b"\x1b[93;5:1u",
            b"\x1b[93;5:2u",
            b"\x1b[27;5;93~",
        ]
        .iter()
        .any(|sequence| {
            bytes
                .windows(sequence.len())
                .any(|window| window == *sequence)
        })
}
fn url_for_gateway(value: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(value)?;
    ensure!(
        url.scheme() == "https"
            || (url.scheme() == "http"
                && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))),
        "gateway attachment requires HTTPS"
    );
    ensure!(
        url.username().is_empty() && url.password().is_none() && url.fragment().is_none(),
        "invalid gateway URL"
    );
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extension_records_the_installing_executable_as_a_javascript_string() -> Result<()> {
        let root = tempfile::tempdir()?;
        let executable = root.path().join("bin with spaces/ma\"gic");
        write_extension(root.path(), &executable)?;
        let source = fs::read_to_string(root.path().join("index.js"))?;
        assert!(source.contains(&format!(
            "const magicExecutable = {};",
            serde_json::to_string(&executable)?
        )));
        assert!(!source.contains("const magicExecutable = null;"));
        Ok(())
    }

    #[test]
    fn creating_a_workspace_requires_a_magicmtn_model() {
        use clap::Parser;
        let args = ["magic", "pi", "create"];
        assert_eq!(
            crate::Cli::try_parse_from(args).err().unwrap().kind(),
            clap::error::ErrorKind::MissingRequiredArgument
        );
    }
    const ONE: &str = "1a2b3c4d-1111-4111-8111-111111111111";
    const TWO: &str = "1a2b3c4d-2222-4111-8111-111111111111";
    const DONE: &str = "9f8e7d6c-1111-4111-8111-111111111111";

    async fn fake_server(workspaces: Value) -> (Api, tokio::task::JoinHandle<()>) {
        use axum::{routing::get, Json, Router};
        let app = Router::new().route(
            "/v1/pi/workspaces",
            get(move || async move { Json(json!({"workspaces": workspaces})) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = Api::new(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (api, server)
    }

    #[tokio::test]
    async fn workspaces_resolve_from_ids_prefixes_or_the_only_active_one() {
        let (api, server) = fake_server(json!([
            {"id": ONE, "status": "running"},
            {"id": DONE, "status": "terminated"},
        ]))
        .await;
        let full = workspace_in(&api, Some(TWO.into()), false).await.unwrap();
        assert_eq!(full.to_string(), TWO, "a full ID needs no lookup");
        let prefix = workspace_in(&api, Some("9F8E".into()), false)
            .await
            .unwrap();
        assert_eq!(prefix.to_string(), DONE);
        let only = workspace_in(&api, None, false).await.unwrap();
        assert_eq!(
            only.to_string(),
            ONE,
            "terminated workspaces are not attached"
        );
        let invalid = workspace_in(&api, Some("xyz".into()), false)
            .await
            .unwrap_err();
        assert!(invalid.to_string().contains("Pi workspace ID"), "{invalid}");
        server.abort();
    }

    #[tokio::test]
    async fn choosing_among_workspaces_needs_a_terminal() {
        let (api, server) = fake_server(json!([
            {"id": ONE, "status": "running"},
            {"id": TWO, "status": "stopped"},
        ]))
        .await;
        let error = workspace_in(&api, None, false).await.unwrap_err();
        assert!(
            error.to_string().starts_with("specify a Pi workspace ID"),
            "{error}"
        );
        server.abort();
        let (api, server) = fake_server(json!([{"id": DONE, "status": "terminated"}])).await;
        let error = workspace_in(&api, None, true).await.unwrap_err();
        assert!(
            error.to_string().contains("no active Pi workspaces"),
            "{error}"
        );
        server.abort();
    }

    #[test]
    fn status_shows_what_people_need() {
        let model = "cec34cb3-7824-5a10-31f4-339d654c59e8";
        let models = [json!({"id": model, "display_name": "Inkling NVFP4"})];
        let session = json!({"id": ONE, "status": "exited", "exit_code": 1,
            "error_category": null, "generation": 2, "sandbox_id": ONE,
            "model_id": model, "provider": "apple-container", "desired": "running"});
        assert_eq!(
            status_view(&session, &models),
            [
                "Workspace  1a2b3c4d",
                "Status     exited",
                "Model      Inkling NVFP4",
                "Provider   apple-container",
                "Exit code  1",
            ]
        );
        let failed = json!({"id": ONE, "status": "failed", "error_category": "provider"});
        assert!(status_view(&failed, &[]).contains(&"Error      provider".to_owned()));
    }

    /// A fake server for one workspace whose session reports `before` until
    /// it is restarted, then `after`. Returns the API and the restart count.
    async fn restartable(
        before: &'static str,
        after: &'static str,
    ) -> (
        Api,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        use axum::{
            routing::{get, post},
            Json, Router,
        };
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        let restarts = Arc::new(AtomicUsize::new(0));
        let (seen, done) = (restarts.clone(), restarts.clone());
        let app = Router::new()
            .route(
                "/v1/pi/workspaces/:id/session",
                get(move || {
                    let status = if seen.load(Ordering::SeqCst) == 0 {
                        before
                    } else {
                        after
                    };
                    async move { Json(json!({"status": status})) }
                }),
            )
            .route(
                "/v1/pi/workspaces/:id/restart",
                post(move || {
                    done.fetch_add(1, Ordering::SeqCst);
                    async { Json(json!({"status": "starting"})) }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = Api::new(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (api, restarts, server)
    }

    #[tokio::test]
    async fn attach_restarts_exited_pi_only_with_consent() {
        use std::sync::atomic::Ordering;
        let id: Uuid = ONE.parse().unwrap();
        let poll = Duration::from_millis(5);

        let (api, restarts, server) = restartable("running", "running").await;
        ensure_running(&api, id, false, poll, |_| unreachable!())
            .await
            .unwrap();
        assert_eq!(
            restarts.load(Ordering::SeqCst),
            0,
            "running Pi is attached as is"
        );
        server.abort();

        let (api, restarts, server) = restartable("exited", "running").await;
        let error = ensure_running(&api, id, false, poll, |_| unreachable!())
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("magic pi restart 1a2b3c4d"),
            "{error}"
        );
        let declined = ensure_running(&api, id, true, poll, |_| Ok(false)).await;
        assert!(declined.unwrap_err().is::<terminal_ui::Cancelled>());
        assert_eq!(
            restarts.load(Ordering::SeqCst),
            0,
            "no restart without consent"
        );
        let mut asked = String::new();
        let ready = ensure_running(&api, id, true, poll, |status| {
            asked = status.to_owned();
            Ok(true)
        });
        ready.await.unwrap();
        assert_eq!(
            (asked.as_str(), restarts.load(Ordering::SeqCst)),
            ("exited", 1)
        );
        server.abort();

        let (api, _, server) = restartable("stopped", "failed").await;
        let error = ensure_running(&api, id, true, poll, |_| Ok(true))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("Pi is failed after restarting"),
            "{error}"
        );
        server.abort();
    }

    #[test]
    fn workspaces_show_model_names_when_the_catalog_has_them() {
        let model = "cec34cb3-7824-5a10-31f4-339d654c59e8";
        let workspaces = [
            json!({"id": ONE, "status": "exited", "model_id": model}),
            json!({"id": DONE, "status": "exited", "model_id": "abcdef12-0000-4000-8000-000000000000"}),
        ];
        let models = [json!({"id": model, "display_name": "Inkling NVFP4"})];
        let rows = workspace_rows(&workspaces, &workspaces, &models);
        assert_eq!(rows[0][3], "Inkling NVFP4");
        assert_eq!(rows[1][3], "abcdef12", "unknown models keep their short ID");
    }

    #[test]
    fn workspace_prefixes_must_be_unique() {
        let workspaces = [
            json!({"id": "1a2b3c4d-1111-4111-8111-111111111111"}),
            json!({"id": "1a2b3c4d-2222-4111-8111-111111111111"}),
            json!({"id": "9f8e7d6c-1111-4111-8111-111111111111"}),
        ];
        assert_eq!(
            match_prefix(&workspaces, "9F8E").unwrap(),
            "9f8e7d6c-1111-4111-8111-111111111111"
        );
        assert!(match_prefix(&workspaces, "1a2b")
            .unwrap_err()
            .to_string()
            .contains("more than one"));
        assert!(match_prefix(&workspaces, "0000")
            .unwrap_err()
            .to_string()
            .contains("no Pi workspace"));
    }

    #[test]
    fn workspace_rows_use_short_unique_ids() {
        let workspaces = [
            json!({"id": "1a2b3c4d-1111-4111-8111-111111111111", "status": "running",
            "provider": "apple-container", "model_id": "abcdef12-0000-4000-8000-000000000000"}),
            json!({"id": "1a2b3c4d-2222-4111-8111-111111111111", "status": "terminated"}),
        ];
        assert_eq!(
            workspace_rows(&workspaces[..1], &workspaces, &[]),
            [["1a2b3c4d-1", "running", "apple-container", "abcdef12"]]
        );
    }

    #[test]
    fn detach_handles_terminal_keyboard_protocols() {
        for sequence in [
            b"\x1d".as_slice(),
            b"\x1b[93;5u",
            b"\x1b[93;5:1u",
            b"\x1b[27;5;93~",
        ] {
            assert!(detach_requested(sequence));
        }
        assert!(!detach_requested("ordinary input 雪".as_bytes()));
        assert!(!detach_requested(b"\x1b[93u"));
    }
}
