use anyhow::{bail, Context, Result};
use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use clap_complete::Shell;
use serde_json::{json, Value};
use std::{
    fs,
    io::{IsTerminal, Write},
    path::{Path, PathBuf},
};

mod agents;
mod authentication;
mod completions;
mod computer_target;
mod configuration;
mod execution;
mod images;
mod mcp;
mod mode;
mod model_catalog;
mod opencode;
mod pi;
mod provider_registry;
mod release;
mod sandbox_scp;
mod sandbox_shell;
mod telemetry;
mod terminal_ui;
mod uninstall;
mod update;

#[derive(Parser)]
#[command(
    name = "magic",
    about = concat!("MagicMtn CLI ", env!("CARGO_PKG_VERSION")),
    version
)]
struct Cli {
    /// Connect to the single-user server started by `magic server start`
    #[arg(long, global = true, conflicts_with = "server_url")]
    local: bool,
    /// Select a server explicitly; credentials remain scoped to that URL
    #[arg(long, global = true)]
    server_url: Option<String>,
    #[command(subcommand)]
    command: Option<Commands>,
}

impl Cli {
    fn target(&self) -> Result<mode::Selection> {
        let cloud = matches!(
            self.command,
            Some(Commands::Login { .. } | Commands::Logout)
        );
        anyhow::ensure!(
            !cloud || !self.local,
            "Cloud login and logout use the Cloud server; omit --local"
        );
        if self.local {
            let directory = if std::env::var_os("MAGICMTN_LOCAL_DIRECTORY").is_some()
                || std::env::var_os("MAGICMTN_CONFIG_DIRECTORY").is_some()
            {
                magicmtn_local::directory()?
            } else if let Some(mode::Selection::Local { directory }) = mode::selected()? {
                directory
            } else {
                magicmtn_local::directory()?
            };
            return Ok(mode::Selection::Local { directory });
        }
        if let Some(server) = &self.server_url {
            return Ok(mode::Selection::Cloud {
                server: server.clone(),
            });
        }
        if cloud {
            if cfg!(feature = "development-server") && mode::selected()?.is_none() {
                return Ok(mode::Selection::Cloud {
                    server: mode::default_server().to_owned(),
                });
            }
            return Ok(mode::Selection::Cloud {
                server: mode::cloud_server()?,
            });
        }
        if let Some(selection) = mode::selected()? {
            return Ok(selection);
        }
        Ok(mode::Selection::Cloud {
            server: std::env::var("MAGICMTN_SERVER_URL")
                .unwrap_or_else(|_| mode::default_server().to_owned()),
        })
    }

    fn server_url(&self) -> Result<String> {
        match self.target()? {
            mode::Selection::Cloud { server } => Ok(server),
            mode::Selection::Local { directory } => Ok(magicmtn_local::connection(&directory)?.url),
        }
    }
}

#[cfg(all(test, not(feature = "development-server")))]
#[test]
fn cloud_is_default_and_server_selection_is_explicit() {
    assert_eq!(mode::default_server(), "https://api.magicmtn.ai");
    let cli = Cli::try_parse_from(["magic", "--server-url", "http://127.0.0.1:1924"]).unwrap();
    assert_eq!(cli.server_url().unwrap(), "http://127.0.0.1:1924");
    assert!(
        Cli::try_parse_from(["magic", "--local", "--server-url", "http://127.0.0.1:1924"]).is_err()
    );
}

#[derive(Subcommand)]
enum Commands {
    /// Run the single-user MagicMtn server on this machine
    #[command(display_order = 8)]
    Server {
        #[command(subcommand)]
        command: ServerCommands,
    },
    /// Manage sandbox images
    #[command(arg_required_else_help = true, display_order = 9)]
    Images {
        #[command(subcommand)]
        command: ImageCommands,
    },
    /// Expose MagicMtn sandbox tools to MCP clients
    #[command(display_order = 5)]
    Mcp {
        #[command(subcommand)]
        command: mcp::Commands,
    },
    /// Update magic to the latest public release
    #[command(display_order = 6)]
    Update,
    /// Sign in through the MagicMtn web app
    #[command(display_order = 0)]
    Login {
        /// Application initiating the browser sign-in
        #[arg(long, value_parser = ["cli", "pi"], default_value = "cli")]
        client: String,
    },
    /// Revoke the saved CLI session and sign out
    #[command(display_order = 1001)]
    Logout,
    /// Show your signed-in account
    #[command(display_order = 7)]
    Whoami,
    /// Manage Pi workspaces and inference
    #[command(display_order = 1)]
    Pi {
        #[command(subcommand)]
        command: pi::Commands,
    },
    /// Manage OpenCode workspaces
    #[command(name = "opencode")]
    OpenCode {
        #[command(subcommand)]
        command: opencode::Commands,
    },
    /// Install agents in your MagicMtn workspace
    #[command(display_order = 4)]
    Agents {
        #[command(subcommand)]
        command: agents::Commands,
    },
    /// Install and manage local providers
    #[command(display_order = 3)]
    Provider {
        #[command(subcommand)]
        command: ProviderCommands,
    },
    /// Manage standalone and session machines
    #[command(arg_required_else_help = true, display_order = 2)]
    Computer {
        #[command(subcommand)]
        command: ComputerCommands,
    },
    /// Generate and install shell completions (detect the shell if omitted)
    #[command(display_order = 1000)]
    Completion {
        #[arg(value_enum)]
        shell: Option<CompletionShell>,
        /// Print the completion script without changing shell configuration
        #[arg(long)]
        print: bool,
        /// Also add this absolute directory to your shell PATH
        #[arg(long, conflicts_with = "print")]
        path: Option<PathBuf>,
        /// Allow shell configuration changes without prompting
        #[arg(long, conflicts_with = "print")]
        yes: bool,
    },
    /// Uninstall this CLI and its shell and agent integrations after confirmation
    #[command(display_order = 1002)]
    Uninstall,
}

#[derive(Subcommand)]
enum ImageCommands {
    /// List images available in the selected deployment
    List {
        #[arg(long, value_enum, default_value = "human")]
        format: ShowFormat,
    },
    /// Register a custom OCI image in the local deployment
    Add {
        name: String,
        #[arg(long)]
        from: String,
    },
    /// Prepare a registered image on a connected sandbox provider
    Prepare {
        name: String,
        #[arg(long)]
        provider: String,
    },
}

#[derive(Subcommand)]
enum ServerCommands {
    /// Show whether the local server is running, its address, and its computers
    Status,
    /// Stop the local server after active requests finish
    Stop,
    /// Initialize local state and serve sandbox operations until interrupted
    Start {
        /// Read server settings from this TOML file (default: ./magicmtn.toml)
        #[arg(long, value_name = "PATH")]
        config: Option<PathBuf>,
        #[arg(long, default_value = "127.0.0.1:1924")]
        bind: std::net::SocketAddr,
        /// Loopback address for the web dashboard
        #[arg(long, default_value = "127.0.0.1:1900")]
        ui_bind: std::net::SocketAddr,
        #[arg(long, default_value_t = 86400, value_parser = clap::value_parser!(u32).range(1..=86400))]
        ttl_seconds: u32,
        /// Override the Apple Container network for new sandboxes; use none for isolation
        #[arg(long, value_parser = magicmtn_local::network_name)]
        network: Option<String>,
    },
}

#[derive(Subcommand)]
enum ProviderCommands {
    /// Remove all locally installed versions of a provider
    Uninstall { name: String },
    /// Install providers from the MagicMtn Registry or one local package
    Install {
        #[arg(num_args = 1.., required_unless_present = "file", conflicts_with = "file", value_name = "NAME")]
        names: Vec<String>,
        /// Install a local provider package instead of downloading from the Registry
        #[arg(long, value_name = "PACKAGE")]
        file: Option<PathBuf>,
    },
    /// Configure an installed provider account; prompts for missing secrets in a terminal
    Configure {
        name: String,
        #[arg(long, conflicts_with = "secret_file", value_name = "JSON")]
        secret_string: Option<String>,
        #[arg(long, value_name = "PATH")]
        secret_file: Option<PathBuf>,
        /// Provider setup option, such as app=magicmtn; may be repeated
        #[arg(long = "option", value_name = "KEY=VALUE")]
        options: Vec<String>,
    },
    /// Check the configured account without creating provider resources
    Verify { name: String },
    /// List locally installed providers, or full metadata as JSON
    List {
        #[arg(long, value_enum, default_value = "human")]
        format: ShowFormat,
    },
}

fn parse_quantity(value: &str) -> Result<serde_json::Value, String> {
    let number = |s: &str| {
        s.parse::<u32>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| "expected a positive integer".to_owned())
    };
    if value == "any" {
        return Ok(json!("any"));
    }
    if let Some((lo, hi)) = value.split_once("..") {
        let (lo, hi) = (number(lo)?, number(hi)?);
        if lo > hi {
            return Err("range endpoints must be ordered".into());
        }
        return Ok(json!([lo, hi]));
    }
    Ok(json!(number(value)?))
}

#[derive(Subcommand)]
enum ComputerCommands {
    /// Create a managed computer, or use an explicit provider image
    #[command(
        after_help = "Examples:\n  magic computer new\n  magic computer new --image canonical --provider apple-container --notes my-dev\n  magic computer new --ram 4..8 --vcpu 2"
    )]
    New {
        /// Guest operating system
        #[arg(long, value_parser = ["linux","windows","macos"], default_value="linux")]
        os: String,
        /// RAM in GiB, an inclusive range such as 4..8, or any
        #[arg(long, default_value="1", value_parser=parse_quantity)]
        ram: serde_json::Value,
        /// vCPU count, inclusive range, or any
        #[arg(long, default_value="1", value_parser=parse_quantity)]
        vcpu: serde_json::Value,
        /// Minimum disk in GiB, inclusive range, or any (5–100 GiB provisioned)
        #[arg(long, default_value="10", value_parser=parse_quantity)]
        disk: serde_json::Value,
        #[arg(long)]
        image: Option<String>,
        /// Select a MagicMtn inference model (defaults to your saved Pi preference)
        #[arg(long, conflicts_with_all = ["image", "pi_connection"])]
        model: Option<uuid::Uuid>,
        /// Use an explicitly connected Pi inference profile
        #[arg(long, conflicts_with = "image")]
        pi_connection: Option<uuid::Uuid>,
        #[arg(long)]
        provider: Option<String>,
        #[arg(long, requires = "image")]
        connection: Option<String>,
        #[arg(long)]
        notes: Option<String>,
    },
    /// Execute a bounded command in a computer
    #[command(
        after_help = "Examples:\n  magic computer exec 1a2b3c4d -- /bin/echo hello\n  magic computer exec 1a2b3c4d -- sh -c 'ls /workspace | wc -l'"
    )]
    Exec {
        /// Computer ID or prefix
        id: String,
        #[arg(long, default_value_t = 30000, value_parser = clap::value_parser!(u64).range(1..=30000))]
        timeout_ms: u64,
        #[arg(required = true, trailing_var_arg = true)]
        command: Vec<String>,
    },
    /// Open an interactive shell; exit returns to your terminal
    #[command(after_help = "Examples:\n  magic computer ssh 1a2b3c4d")]
    Ssh {
        /// Computer ID or prefix; defaults to the only running computer
        id: Option<String>,
    },
    /// Copy a local file into the computer's default working directory
    #[command(after_help = "Examples:\n  magic computer scp 1a2b3c4d ./notes.txt")]
    Scp { id: String, file: PathBuf },
    /// List active computers, including those created by agent sessions
    #[command(
        after_help = "Examples:\n  magic computer list\n  magic computer list --all\n  magic computer list --format json"
    )]
    List {
        /// Include all computers regardless of status
        #[arg(long)]
        all: bool,
        #[arg(long, value_enum, default_value = "human")]
        format: ShowFormat,
    },
    /// Show a computer's details
    #[command(
        after_help = "Examples:\n  magic computer show            # the only running computer\n  magic computer show 1a2b3c4d --format json"
    )]
    Show {
        /// Computer ID or prefix; defaults to the only running computer
        id: Option<String>,
        #[arg(long, value_enum, default_value = "human")]
        format: ShowFormat,
    },
    /// Terminate a computer and end any attached sessions
    #[command(
        after_help = "Examples:\n  magic computer terminate       # choose from a list\n  magic computer terminate 1a2b3c4d --yes"
    )]
    Terminate {
        /// Computer ID or prefix; choose from a list when omitted
        #[arg(required_if_eq("yes", "true"))]
        id: Option<String>,
        /// Skip the confirmation prompt
        #[arg(short, long)]
        yes: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum ShowFormat {
    Human,
    Json,
}
#[derive(Clone, Copy, ValueEnum)]
enum CompletionShell {
    Bash,
    Zsh,
    Fish,
}
impl From<CompletionShell> for Shell {
    fn from(shell: CompletionShell) -> Self {
        match shell {
            CompletionShell::Bash => Self::Bash,
            CompletionShell::Zsh => Self::Zsh,
            CompletionShell::Fish => Self::Fish,
        }
    }
}

fn append_line_if_missing(path: &Path, line: &str) -> Result<()> {
    if path.exists()
        && fs::read_to_string(path)?
            .lines()
            .any(|existing| existing == line)
    {
        return Ok(());
    }
    let mut file = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)?;
    writeln!(file, "\n{line}")?;
    Ok(())
}

fn prepend_line_if_missing(path: &Path, line: &str) -> Result<()> {
    let existing = match fs::read_to_string(path) {
        Ok(existing) => existing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    if existing.lines().any(|candidate| candidate == line) {
        return Ok(());
    }
    fs::write(path, format!("{line}\n{existing}"))?;
    Ok(())
}

fn shell_named(name: &str) -> Option<Shell> {
    let name = Path::new(name).file_name()?.to_str()?;
    match name.trim_start_matches('-') {
        "bash" => Some(Shell::Bash),
        "zsh" => Some(Shell::Zsh),
        "fish" => Some(Shell::Fish),
        _ => None,
    }
}

fn process_field(pid: u32, field: &str) -> Option<String> {
    let output = std::process::Command::new("ps")
        .args(["-o", field, "-p", &pid.to_string()])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8(output.stdout).ok()?.trim().to_owned())
}

fn parent_shell() -> Option<Shell> {
    // Follow the installer shell (for example, `curl | sh`) to the shell that
    // launched it. SHELL is the fallback when no supported parent is found.
    let mut pid = std::process::id();
    for _ in 0..2 {
        pid = process_field(pid, "ppid=")?.parse().ok()?;
        if pid <= 1 {
            break;
        }
        if let Some(shell) = shell_named(&process_field(pid, "comm=")?) {
            return Some(shell);
        }
    }
    None
}

fn current_shell() -> Option<Shell> {
    parent_shell().or_else(|| {
        let shell = std::env::var_os("SHELL")?;
        shell_named(shell.to_str()?)
    })
}

fn completion_auto(path: Option<&Path>, yes: bool) -> Result<()> {
    match current_shell() {
        Some(shell) => completion(shell, false, path, yes),
        None => {
            eprintln!("Shell completions skipped: set SHELL to bash, zsh, or fish, or run `magic completion <shell>`.");
            Ok(())
        }
    }
}

fn completion(shell: Shell, print: bool, install_dir: Option<&Path>, yes: bool) -> Result<()> {
    let mut command = Cli::command();
    let script = completions::generate(shell, &mut command);
    if print {
        std::io::stdout().write_all(&script)?;
        return Ok(());
    }
    let home = PathBuf::from(std::env::var("HOME").context("HOME environment variable not set")?);
    let (directory, filename) = match shell {
        Shell::Bash => (home.join(".local/share/magic/completions"), "magic.bash"),
        Shell::Zsh => (home.join(".local/share/magic/completions"), "_magic"),
        Shell::Fish => (completions::fish_directory(&home), "magic.fish"),
        _ => bail!("unsupported shell"),
    };
    let path = directory.join(filename);
    let quote = |path: &Path| path.to_string_lossy().replace('\'', "'\\''");
    let rc = match shell {
        Shell::Bash if cfg!(target_os = "macos") => [".bash_profile", ".bash_login", ".profile"]
            .iter()
            .map(|name| home.join(name))
            .find(|path| path.exists())
            .unwrap_or_else(|| home.join(".bash_profile")),
        Shell::Bash => home.join(".bashrc"),
        Shell::Zsh => std::env::var_os("ZDOTDIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.clone())
            .join(".zshrc"),
        Shell::Fish => directory
            .parent()
            .context("missing fish directory")?
            .join("conf.d/magic-path.fish"),
        _ => bail!("unsupported shell"),
    };
    let mut lines = Vec::new();
    if let Some(install_dir) = install_dir {
        anyhow::ensure!(
            install_dir.is_absolute(),
            "--path must be an absolute directory"
        );
        let quoted = quote(install_dir);
        let line = if shell == Shell::Fish {
            // Fish single quotes escape backslashes as well as apostrophes.
            let quoted = install_dir
                .to_string_lossy()
                .replace('\\', "\\\\")
                .replace('\'', "\\'");
            format!("fish_add_path -- '{quoted}'")
        } else {
            format!("export PATH='{quoted}':\"$PATH\"")
        };
        println!("To use magic in this shell now, run: {line}");
        lines.push(line);
    }
    match shell {
        Shell::Bash => lines.push(format!("source '{}'", quote(&path))),
        Shell::Zsh => lines.push(format!("fpath=('{}' $fpath)", quote(&directory))),
        _ => (),
    }
    let existing = match fs::read_to_string(&rc) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    lines.retain(|line| !existing.lines().any(|existing| existing == line));
    // Fish loads its completion file automatically, so creating it is also a
    // shell configuration change even when there is no rc line to add.
    let needs_consent = !lines.is_empty() || (shell == Shell::Fish && !path.exists());
    if needs_consent && !yes {
        let prompt = format!(
            "Set up magic {} in {} and {}? [Y/n] ",
            if install_dir.is_some() {
                "PATH and completions"
            } else {
                "completions"
            },
            rc.display(),
            directory.display()
        );
        if !confirm_shell_setup(&prompt)? {
            println!("Shell setup skipped. Run magic completion {shell} --yes to install completions later.");
            return Ok(());
        }
    }
    fs::create_dir_all(&directory)?;
    fs::write(&path, script)?;
    if !lines.is_empty() {
        fs::create_dir_all(
            rc.parent()
                .context("missing shell configuration directory")?,
        )?;
        // Zsh's fpath must be set before an existing compinit invocation.
        if shell == Shell::Zsh {
            prepend_line_if_missing(&rc, &lines.join("\n"))?;
        } else {
            append_line_if_missing(&rc, &lines.join("\n"))?;
        }
    }
    println!(
        "Installed {shell} completions for magic. Restart your shell to load the configuration."
    );
    if shell == Shell::Fish {
        println!(
            "Reload completions in your current shell: magic completion fish --print | source"
        );
    }
    Ok(())
}

fn confirm_shell_setup(prompt: &str) -> Result<bool> {
    // curl | sh consumes stdin. Ask on the controlling terminal instead, and
    // leave configuration untouched when there is no interactive terminal.
    let Ok(mut terminal) = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
    else {
        return Ok(false);
    };
    write!(terminal, "{prompt}")?;
    terminal.flush()?;
    let mut answer = String::new();
    use std::io::BufRead;
    if std::io::BufReader::new(&terminal).read_line(&mut answer)? == 0 {
        return Ok(false);
    }
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "" | "y" | "yes"
    ))
}

struct Api {
    client: reqwest::Client,
    base: reqwest::Url,
    token: Option<String>,
    local: bool,
}
fn http_client() -> Result<reqwest::Client> {
    Ok(http_client_builder()?.build()?)
}

fn http_client_builder() -> Result<reqwest::ClientBuilder> {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(600));
    let certificate_path = std::env::var_os("MAGICMTN_CA_CERT").or_else(|| {
        let setting =
            std::path::PathBuf::from(std::env::var_os("HOME")?).join(".config/magicmtn/ca-cert");
        std::fs::read_to_string(setting)
            .ok()
            .map(|s| std::ffi::OsString::from(s.trim()))
    });
    if let Some(path) = certificate_path {
        let bytes = std::fs::read(path).context("reading MAGICMTN_CA_CERT")?;
        for certificate in reqwest::Certificate::from_pem_bundle(&bytes)? {
            builder = builder.add_root_certificate(certificate);
        }
    }
    Ok(builder)
}
impl Api {
    fn new(base: &str) -> Result<Self> {
        let base = reqwest::Url::parse(&format!("{}/", base.trim_end_matches('/')))?;
        anyhow::ensure!(
            matches!(base.scheme(), "http" | "https")
                && base.username().is_empty()
                && base.password().is_none()
                && base.query().is_none()
                && base.fragment().is_none(),
            "invalid server URL"
        );
        Ok(Self {
            client: http_client()?,
            base,
            token: None,
            local: false,
        })
    }
    fn authenticated(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.token {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }
    async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        self.request_with_headers(method, path, body, &[]).await
    }

    async fn request_with_headers(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
        headers: &[(&str, &str)],
    ) -> Result<Value> {
        let mut request = self.authenticated(self.client.request(method, self.base.join(path)?));
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        if self.local && path.starts_with("v1/images/") && path.ends_with("/prepare") {
            request = request.timeout(std::time::Duration::from_secs(1800));
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.context(if self.local {
            "could not reach the local MagicMtn server; run `magic server start` and retry"
        } else {
            "could not reach MagicMtn server"
        })?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            if self.local {
                bail!("local server rejected its private credential; restart the local server and retry");
            }
            bail!("not signed in or session expired; run `magic login` for this server");
        }
        if !status.is_success() {
            let body = response.text().await?;
            return Err(ServerError {
                status,
                message: server_error_message(status, path, &body),
            }
            .into());
        }
        model_catalog::observe(self, response.headers());
        Ok(response.json().await?)
    }
}
/// A non-success server response, worded for people. Telemetry reads the
/// status without copying the message.
#[derive(Debug)]
pub(crate) struct ServerError {
    pub(crate) status: reqwest::StatusCode,
    message: String,
}
impl std::fmt::Display for ServerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}
impl std::error::Error for ServerError {}

/// Explain common failures with a next step; keep the server's words otherwise.
fn server_error_message(status: reqwest::StatusCode, path: &str, body: &str) -> String {
    use reqwest::StatusCode;
    let target = |prefix: &str| {
        path.strip_prefix(prefix)
            .and_then(|rest| rest.split('/').next())
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
    };
    if let Some(id) = target("v1/sandboxes/") {
        // Other 404s under this path (a missing sub-route) keep the server's words.
        if status == StatusCode::NOT_FOUND && body.contains("sandbox not found") {
            return format!(
                "no computer matches `{id}`; run `magic computer list --all` to see computers"
            );
        }
        if status == StatusCode::CONFLICT && body.contains("ambiguous") {
            return format!(
                "more than one computer ID starts with `{id}`; use more characters of the ID"
            );
        }
    }
    if status == StatusCode::SERVICE_UNAVAILABLE && body.contains("credential unavailable") {
        return "the provider's credential is unavailable; check it with `magic provider list` and `magic provider verify <name>`".into();
    }
    format!("server returned {status}: {body}")
}

#[cfg(test)]
#[test]
fn server_errors_name_the_next_step() {
    use reqwest::StatusCode;
    let message = server_error_message(
        StatusCode::NOT_FOUND,
        "v1/sandboxes/ab12/exec",
        "sandbox not found",
    );
    assert_eq!(
        message,
        "no computer matches `ab12`; run `magic computer list --all` to see computers"
    );
    let message = server_error_message(
        StatusCode::CONFLICT,
        "v1/sandboxes/ab",
        "sandbox prefix is ambiguous; use the full UUID",
    );
    assert!(
        message.starts_with("more than one computer ID starts with `ab`"),
        "{message}"
    );
    let message = server_error_message(
        StatusCode::NOT_FOUND,
        "v1/sandboxes/ab12/terminal",
        "Not Found",
    );
    assert_eq!(message, "server returned 404 Not Found: Not Found");
    let message = server_error_message(StatusCode::BAD_REQUEST, "v1/sandboxes", "bad body");
    assert_eq!(message, "server returned 400 Bad Request: bad body");
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}
fn validate_id(id: &str) -> Result<()> {
    anyhow::ensure!(
        !id.is_empty() && id.len() <= 36 && id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-'),
        "expected a computer ID or unique ID prefix"
    );
    Ok(())
}
fn table_cell(value: &str, width: usize) -> String {
    let mut chars = value.chars().map(|c| if c.is_control() { ' ' } else { c });
    let mut cell: String = chars.by_ref().take(width).collect();
    if chars.next().is_some() {
        cell = cell.chars().take(width - 3).collect();
        cell.push_str("...");
    }
    cell
}
fn sandbox_image(record: &Value) -> &str {
    text(record, "template").trim_prefix("image:")
}
fn print_list(items: &[Value]) {
    println!(
        "{:<36} | {:<12} | {:<20} | {:<16} | created",
        "id", "state", "notes", "image"
    );
    for item in items {
        println!(
            "{:<36} | {:<12} | {:<20} | {:<16} | {}",
            text(item, "id"),
            text(item, "status"),
            table_cell(text(item, "notes"), 20),
            table_cell(sandbox_image(item), 16),
            text(item, "created_at")
                .get(..19)
                .unwrap_or_else(|| text(item, "created_at"))
        );
    }
}

/// The shortest prefix, at least 8 characters, that identifies each ID among
/// `all`. The server resolves prefixes against every record, so ended
/// computers count too.
fn short_id_length(all: &[Value]) -> usize {
    let ids: Vec<&str> = all.iter().map(|record| text(record, "id")).collect();
    (8..36)
        .find(|&length| {
            let mut prefixes = std::collections::HashSet::new();
            ids.iter()
                .all(|id| prefixes.insert(id.get(..length).unwrap_or(id)))
        })
        .unwrap_or(36)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// A compact age such as `45s`, `3m`, `2h` or `4d`.
fn age(record: &Value, now_ms: u64) -> String {
    let Some(created) = record["create_time_ms"].as_u64() else {
        return text(record, "created_at")
            .get(..10)
            .unwrap_or("")
            .to_owned();
    };
    let seconds = now_ms.saturating_sub(created) / 1000;
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m", seconds / 60),
        3600..86400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86400),
    }
}

/// The image's repository name without registry, namespace or digest.
fn image_label(record: &Value) -> &str {
    let image = sandbox_image(record);
    let image = image.split('@').next().unwrap_or(image);
    image.rsplit('/').next().unwrap_or(image)
}

/// One row per computer for the terminal list and the picker. IDs are as
/// short as they can be while staying unique among `all`.
fn computer_rows(items: &[Value], all: &[Value], now_ms: u64) -> Vec<Vec<String>> {
    let length = short_id_length(all);
    items
        .iter()
        .map(|item| {
            let id = text(item, "id");
            vec![
                id.get(..length).unwrap_or(id).to_owned(),
                text(item, "status").to_owned(),
                table_cell(text(item, "notes"), 24),
                table_cell(image_label(item), 24),
                table_cell(provider_label(item), 20),
                age(item, now_ms),
            ]
        })
        .collect()
}

/// `computer show` at a terminal: the details people act on. Everything
/// else is in `--format json`.
fn computer_details(record: &Value, now_ms: u64) -> Vec<String> {
    let mut rows = vec![
        ("ID", text(record, "id").to_owned()),
        ("Status", text(record, "status").to_owned()),
        ("Notes", text(record, "notes").to_owned()),
        ("Image", image_label(record).to_owned()),
        ("Provider", provider_label(record).to_owned()),
        ("Age", age(record, now_ms)),
        ("Error", text(record, "runtime_error").to_owned()),
        ("Shut down", text(record, "shutdown_reason").to_owned()),
    ];
    rows.retain(|(_, value)| !value.is_empty());
    let rows: Vec<Vec<String>> = rows
        .into_iter()
        .map(|(label, value)| vec![label.to_owned(), value])
        .collect();
    terminal_ui::render_table(None, &rows)
}

#[cfg(test)]
#[test]
fn computer_details_leave_out_internal_and_empty_fields() {
    let record = json!({"id": "1a2b3c4d-1111-4111-8111-111111111111", "status": "running",
        "provider_id": "magicmtn-session-1a2b", "notes": "", "runtime_error": null,
        "template": "image:ghcr.io/usemagicmtn/canonical@sha256:abc",
        "create_time_ms": 1_000_000_u64,
        "metadata": {"_magicmtn_connection": {"pin": {"name": "apple-container"}}}});
    assert_eq!(
        computer_details(&record, 1_000_000 + 120_000),
        [
            "ID        1a2b3c4d-1111-4111-8111-111111111111",
            "Status    running",
            "Image     canonical",
            "Provider  apple-container",
            "Age       2m",
        ]
    );
}

/// The provider a computer runs on, such as `apple-container`.
fn provider_label(record: &Value) -> &str {
    record["metadata"]["_magicmtn_connection"]["pin"]["name"]
        .as_str()
        .unwrap_or("")
}

fn terminal_list(items: &[Value], all: &[Value], now_ms: u64) -> String {
    let header = ["ID", "STATE", "NOTES", "IMAGE", "PROVIDER", "AGE"];
    let rows = computer_rows(items, all, now_ms);
    let mut output = terminal_ui::render_table(Some(&header), &rows).join("\n");
    output.push('\n');
    output
}

#[cfg(test)]
#[test]
fn terminal_list_uses_short_unique_ids_and_ages() {
    let all = [
        json!({"id": "1a2b3c4d-1111-4111-8111-111111111111", "status": "running",
            "notes": "Pi", "template": "image:ghcr.io/usemagicmtn/canonical@sha256:abc",
            "create_time_ms": 1_000_000_u64,
            "metadata": {"_magicmtn_connection": {"pin": {"name": "apple-container"}}}}),
        json!({"id": "1a2b3c4d-9999-4111-8111-111111111111", "status": "ended"}),
    ];
    assert_eq!(short_id_length(&all), 10);
    assert_eq!(short_id_length(&all[..1]), 8);
    let output = terminal_list(&all[..1], &all, 1_000_000 + 3 * 3_600_000);
    assert_eq!(
        output,
        "ID          STATE    NOTES  IMAGE      PROVIDER         AGE\n\
         1a2b3c4d-1  running  Pi     canonical  apple-container  3h\n"
    );
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let operation = match &cli.command {
        Some(Commands::Pi { command }) => Some(command.operation()),
        _ => None,
    };
    let server_url = cli.server_url().unwrap_or_default();
    let operation = operation.filter(|_| {
        server_url == "https://api.magicmtn.ai" && configuration::error_reporting().unwrap_or(false)
    });
    let sentry = operation.map(|_| telemetry::init());
    let result = match run(cli).await {
        Err(error) if error.is::<terminal_ui::Cancelled>() => {
            eprintln!("Cancelled.");
            Ok(())
        }
        result => result,
    };
    if let (Some(operation), Err(error)) = (operation, &result) {
        telemetry::report("magic-cli", operation, error);
    }
    drop(sentry);
    result
}

async fn run(mut cli: Cli) -> Result<()> {
    let Some(command) = cli.command.take() else {
        Cli::command().print_help()?;
        return Ok(());
    };
    if let Commands::Server { command } = command {
        return match command {
            ServerCommands::Start {
                config,
                bind,
                ui_bind,
                ttl_seconds,
                network,
            } => {
                let transition = mode::transition()?;
                authentication::Credentials::new()?
                    .ensure_signed_out(&reqwest::Url::parse(&mode::cloud_server()?)?)?;
                let directory = std::path::absolute(magicmtn_local::directory()?)?;
                let mut running = mode::server()?;
                drop(transition);
                magicmtn_local::run_with_ready(
                    magicmtn_local::Options {
                        configuration: config,
                        bind,
                        ui_bind,
                        ttl_seconds,
                        network,
                        directory: directory.clone(),
                        provider_directory: configuration::directory()?.join("providers"),
                    },
                    || {
                        mode::ready(&mut running, &directory)?;
                        mode::select(&mode::Selection::Local { directory })
                    },
                )
                .await
            }
            ServerCommands::Status => server_status().await,
            ServerCommands::Stop => {
                let _transition = mode::transition()?;
                let directory = match mode::running_directory()? {
                    Some(directory) => directory,
                    None => magicmtn_local::directory()?,
                };
                anyhow::ensure!(
                    magicmtn_local::is_running(&directory)?,
                    "local MagicMtn server is stopped"
                );
                let info = magicmtn_local::connection(&directory)?;
                let mut api = Api::new(&info.url)?;
                anyhow::ensure!(
                    api.base.scheme() == "http"
                        && matches!(
                            api.base.host_str(),
                            Some("127.0.0.1" | "localhost" | "[::1]")
                        ),
                    "local connection must use loopback HTTP"
                );
                api.token = Some(info.token);
                api.request(reqwest::Method::POST, "shutdown", None).await?;
                tokio::time::timeout(std::time::Duration::from_secs(30), async {
                    while magicmtn_local::is_running(&directory)?
                        || mode::running_directory()?.as_ref() == Some(&directory)
                    {
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    }
                    anyhow::Ok(())
                })
                .await
                .context("waiting for local MagicMtn server to stop")??;
                println!("MagicMtn local server stopped.");
                Ok(())
            }
        };
    }
    if let Commands::Uninstall = command {
        return uninstall::run(&cli.server_url()?).await;
    }
    if let Commands::Completion {
        shell,
        print,
        path,
        yes,
    } = command
    {
        return match shell {
            Some(shell) => completion(shell.into(), print, path.as_deref(), yes),
            None if print => bail!("specify a shell when using --print"),
            None => completion_auto(path.as_deref(), yes),
        };
    }
    if let Commands::Update = command {
        update::run().await?;
        return Ok(());
    }
    if let Commands::Images { command } = &command {
        match cli.target()? {
            mode::Selection::Local { directory } => {
                match command {
                    ImageCommands::List { format } => return images::list_local(&directory, *format).await,
                    ImageCommands::Add { name, from } => return images::add(&directory, name, from).await,
                    ImageCommands::Prepare { .. } => {}
                }
            }
            mode::Selection::Cloud { .. } => anyhow::ensure!(matches!(command, ImageCommands::List { .. }),
                "start the standalone server with `magic server start` before registering or preparing images"),
        }
    }
    if let Commands::Provider { command } = &command {
        match command {
            ProviderCommands::Install { names, file } => {
                return match file.as_deref() {
                    Some(file) => provider_registry::install_file(file).await,
                    None => provider_registry::install(names).await,
                }
            }
            ProviderCommands::Uninstall { name } => {
                return provider_registry::uninstall(name).await
            }
            ProviderCommands::List { format } => return provider_registry::list(*format),
            ProviderCommands::Configure { .. } | ProviderCommands::Verify { .. } => {}
        }
    }
    cli.command = Some(command);
    let target = cli.target()?;
    let command = cli.command.take().unwrap();
    let (server_url, local_directory) = match target {
        mode::Selection::Cloud { server } => (server, None),
        mode::Selection::Local { directory } => {
            (magicmtn_local::connection(&directory)?.url, Some(directory))
        }
    };
    let local = local_directory.is_some();
    if matches!(
        &command,
        Commands::Provider {
            command: ProviderCommands::Configure { .. }
        }
    ) {
        anyhow::ensure!(
            local,
            "start the standalone server with `magic server start` before configuring a provider"
        );
    }
    let mut api = Api::new(&server_url)?;
    api.local = local;
    if let Some(directory) = local_directory {
        let info = magicmtn_local::connection(&directory)?;
        let url = reqwest::Url::parse(&info.url)?;
        anyhow::ensure!(
            url.scheme() == "http"
                && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")),
            "local connection must use loopback HTTP"
        );
        anyhow::ensure!(
            Api::new(&info.url)?.base == api.base,
            "local server connection changed; retry the command"
        );
        api.token = Some(info.token);
    } else if !matches!(command, Commands::Login { .. }) {
        api.token = authentication::Credentials::new()?.load(&api.base)?;
    }
    match command {
        Commands::Images {
            command: ImageCommands::List { format },
        } => return images::list_cloud(&api, format).await,
        Commands::Images {
            command: ImageCommands::Prepare { name, provider },
        } => return images::prepare(&api, &name, &provider).await,
        Commands::Provider {
            command: ProviderCommands::Verify { name },
        } => {
            anyhow::ensure!(
                local,
                "start the standalone server with `magic server start` before verifying a provider"
            );
            anyhow::ensure!(
                provider_registry::valid_name(&name),
                "invalid provider name"
            );
            api.request(Method::POST, &format!("v1/providers/{name}/verify"), None)
                .await?;
            println!("Provider {name} verified.");
            return Ok(());
        }
        Commands::Provider {
            command:
                ProviderCommands::Configure {
                    name,
                    secret_string,
                    secret_file,
                    options,
                },
        } => {
            return provider_registry::configure(
                &api,
                &name,
                secret_string,
                secret_file.as_deref(),
                &options,
            )
            .await;
        }
        Commands::Login { client } => return authentication::login(&api, &client).await,
        Commands::Logout => return authentication::logout(&api).await,
        Commands::Whoami => {
            if local {
                println!("Mode: Local\nServer: {}", api.base);
            } else {
                println!("{}", authentication::whoami(&api).await?);
            }
            return Ok(());
        }
        Commands::Pi { command } => return pi::run(&api, command).await,
        Commands::OpenCode { command } => return opencode::run(&api, command).await,
        Commands::Mcp { command } => return mcp::run(&api, command).await,
        Commands::Agents { command } => return agents::run(&api, command).await,
        _ => (),
    }
    let Commands::Computer { command } = command else {
        unreachable!()
    };
    use reqwest::Method;
    match command {
        ComputerCommands::New {
            os,
            ram,
            vcpu,
            disk,
            image,
            model,
            pi_connection,
            provider,
            connection,
            notes,
        } => {
            anyhow::ensure!(
                !local || (model.is_none() && pi_connection.is_none()),
                "local computers use the agent's own inference; omit --model and --pi-connection"
            );
            anyhow::ensure!(
                local || image.is_some() || (provider.is_none() && notes.is_none()),
                "--provider and --notes require --image on the Cloud server"
            );
            let key = uuid::Uuid::new_v4();
            let (route, mut body) = if local {
                let mut body =
                    json!({"provider":provider.unwrap_or_default(),"idempotency_key":key});
                if let Some(image) = image {
                    body["template"] = json!(format!("image:{image}"));
                }
                body["connection_id"] = json!(connection);
                body["notes"] = json!(notes);
                ("v1/sandboxes", body)
            } else {
                match image {
                    Some(image) => (
                        "v1/sandboxes",
                        json!({
                            "template": format!("image:{image}"),
                            "provider": provider.unwrap_or_default(),
                            "connection_id": connection,
                            "idempotency_key": key,
                            "notes": notes,
                        }),
                    ),
                    None => (
                        "v1/sandboxes/managed",
                        pi::managed_creation_body(&api, model, pi_connection, key).await?,
                    ),
                }
            };
            body["filters"] = json!({"os":os,"ram":ram,"vcpu":vcpu,"disk":disk});
            let result = api.request(Method::POST, route, Some(body)).await?;
            let id = text(&result, "id");
            uuid::Uuid::parse_str(id)
                .context("computer creation response did not contain a valid computer ID")?;
            if std::io::stdout().is_terminal() {
                eprintln!("Computer {id} created");
            }
            println!("{id}");
            // People at a terminal get a ready computer and the next steps;
            // scripts keep the immediate ID-only result.
            if std::io::stdout().is_terminal() && std::io::stderr().is_terminal() {
                let id = id.to_owned();
                if wait_until_running(&api, &id).await? {
                    let short = terminal_ui::short_id(&id);
                    eprintln!("Computer {short} is running.");
                    eprintln!("  Shell:   magic computer ssh {short}");
                    eprintln!("  Run:     magic computer exec {short} -- <command>");
                    eprintln!("  Copy in: magic computer scp {short} <file>");
                }
            }
        }
        ComputerCommands::Exec {
            id,
            timeout_ms,
            command,
        } => {
            validate_id(&id)?;
            let result = api.request(Method::POST, &format!("v1/sandboxes/{id}/exec"), Some(json!({
                "command": command[0], "args": command[1..], "timeout_ms": timeout_ms, "max_output_bytes": 16384,
            }))).await?;
            println!("{}", serde_json::to_string_pretty(&result)?);
            anyhow::ensure!(
                result["exit_code"] == 0 && result["timed_out"] != true,
                "command failed or timed out on the computer"
            );
        }
        ComputerCommands::Ssh { id } => {
            let id = computer_target::resolve(&api, id).await?;
            if local {
                sandbox_shell::run(&api, &id).await?;
            } else {
                pi::sandbox_shell(&api, &id).await?;
            }
        }
        ComputerCommands::Scp { id, file } => sandbox_scp::run(&api, &id, &file).await?,
        ComputerCommands::List { all, format } => {
            let result = api.request(Method::GET, "v1/sandboxes", None).await?;
            let records = result.as_array().context("invalid computer list")?;
            let items: Vec<_> = records
                .iter()
                .filter(|s| all || s["status"] == "running")
                .cloned()
                .collect();
            match format {
                ShowFormat::Json => println!("{}", serde_json::to_string_pretty(&items)?),
                // Scripts read the original table; people get short IDs.
                ShowFormat::Human if std::io::stdout().is_terminal() => {
                    print!("{}", terminal_list(&items, records, now_ms()));
                    if items.is_empty() {
                        eprintln!("No running computers. Create one with `magic computer new`.");
                    }
                }
                ShowFormat::Human => print_list(&items),
            }
        }
        ComputerCommands::Show { id, format } => {
            let id = computer_target::resolve(&api, id).await?;
            let result = api
                .request(Method::GET, &format!("v1/sandboxes/{id}"), None)
                .await?;
            match format {
                ShowFormat::Json => println!("{}", serde_json::to_string_pretty(&result)?),
                ShowFormat::Human if std::io::stdout().is_terminal() => {
                    for line in computer_details(&result, now_ms()) {
                        println!("{line}");
                    }
                }
                // Scripts read the original fields.
                ShowFormat::Human => {
                    for key in [
                        "id",
                        "provider_id",
                        "status",
                        "image",
                        "notes",
                        "created_at",
                    ] {
                        let value = if key == "image" {
                            sandbox_image(&result)
                        } else {
                            text(&result, key)
                        };
                        println!("{key:<12} {value}");
                    }
                    for key in [
                        "runtime_state",
                        "runtime_checked_at",
                        "runtime_error",
                        "shutdown_reason",
                    ] {
                        if !result[key].is_null() {
                            println!("{key:<18} {}", text(&result, key));
                        }
                    }
                }
            }
        }
        ComputerCommands::Terminate { id, yes } => {
            let id = computer_target::choose(&api, id).await?;
            if !yes {
                anyhow::ensure!(
                    std::io::stdin().is_terminal(),
                    "terminating a computer requires confirmation; use --yes in scripts"
                );
                let record = api
                    .request(Method::GET, &format!("v1/sandboxes/{id}"), None)
                    .await?;
                let question = format!("Terminate computer {}?", computer_description(&record));
                if !terminal_ui::yes_no_in_terminal(&question, false)? {
                    return Err(terminal_ui::Cancelled.into());
                }
            }
            let result = api
                .request(
                    Method::POST,
                    &format!("v1/sandboxes/{id}/terminate"),
                    Some(json!({})),
                )
                .await?;
            if std::io::stdout().is_terminal() {
                println!("{}", sandbox_termination_message(&result));
            } else {
                println!("{}", text(&result, "id"));
            }
        }
    }
    Ok(())
}

/// The local server's private token is only ever sent over loopback HTTP.
fn is_loopback_http(url: &reqwest::Url) -> bool {
    url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

#[cfg(test)]
#[test]
fn local_token_stays_on_loopback() {
    for url in [
        "http://127.0.0.1:1924/",
        "http://localhost:1924/",
        "http://[::1]:1924/",
    ] {
        assert!(
            is_loopback_http(&reqwest::Url::parse(url).unwrap()),
            "{url}"
        );
    }
    for url in [
        "https://127.0.0.1:1924/",
        "http://example.com/",
        "http://10.0.0.1:1924/",
    ] {
        assert!(
            !is_loopback_http(&reqwest::Url::parse(url).unwrap()),
            "{url}"
        );
    }
}

async fn server_status() -> Result<()> {
    let directory = match mode::running_directory()? {
        Some(directory) => directory,
        None => magicmtn_local::directory()?,
    };
    if !magicmtn_local::is_running(&directory)? {
        println!("Local server: stopped");
        println!("Directory:    {}", directory.display());
        println!("Start it with `magic server start`.");
        return Ok(());
    }
    let info = magicmtn_local::connection(&directory)?;
    println!("Local server: running");
    println!("API:          {}", info.url);
    println!("Directory:    {}", directory.display());
    let mut api = Api::new(&info.url)?;
    anyhow::ensure!(
        is_loopback_http(&api.base),
        "local connection must use loopback HTTP"
    );
    api.local = true;
    api.token = Some(info.token);
    let computers = api
        .request(reqwest::Method::GET, "v1/sandboxes", None)
        .await?;
    let computers = computers.as_array().context("invalid computer list")?;
    println!("Computers:    {}", computer_counts(computers));
    Ok(())
}

/// Summarize computers by status, for example `2 running, 1 starting`.
fn computer_counts(computers: &[Value]) -> String {
    let mut counts = std::collections::BTreeMap::new();
    for computer in computers.iter().filter(|c| c["status"] != "ended") {
        *counts
            .entry(text(computer, "status").to_owned())
            .or_insert(0) += 1;
    }
    if counts.is_empty() {
        return "none".into();
    }
    counts
        .iter()
        .map(|(status, count)| format!("{count} {status}"))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
#[test]
fn computer_counts_skip_ended_computers() {
    assert_eq!(computer_counts(&[]), "none");
    let computers = [
        json!({"status": "running"}),
        json!({"status": "ended"}),
        json!({"status": "running"}),
        json!({"status": "starting"}),
    ];
    assert_eq!(computer_counts(&computers), "2 running, 1 starting");
}

/// Providers report readiness in their own words and case; these match the
/// statuses the server accepts for execution (`core/src/sandboxes.rs`).
fn is_ready(status: &str) -> bool {
    matches!(status.to_ascii_lowercase().as_str(), "running" | "ready")
}

fn is_starting(status: &str) -> bool {
    matches!(
        status.to_ascii_lowercase().as_str(),
        "" | "creating" | "pending" | "starting"
    )
}

#[cfg(test)]
#[test]
fn provider_statuses_are_matched_without_case() {
    for status in ["running", "RUNNING", "ready"] {
        assert!(is_ready(status) && !is_starting(status), "{status}");
    }
    for status in ["", "creating", "PENDING", "STARTING", "starting"] {
        assert!(is_starting(status) && !is_ready(status), "{status}");
    }
    for status in ["ended", "terminating", "failed"] {
        assert!(!is_ready(status) && !is_starting(status), "{status}");
    }
}

/// Wait for a new computer to start. Returns false when it stopped, failed,
/// or took too long, after saying so.
async fn wait_until_running(api: &Api, id: &str) -> Result<bool> {
    use std::time::Duration;
    wait_until_running_every(api, id, Duration::from_secs(1), Duration::from_secs(300)).await
}

async fn wait_until_running_every(
    api: &Api,
    id: &str,
    poll: std::time::Duration,
    limit: std::time::Duration,
) -> Result<bool> {
    let started = std::time::Instant::now();
    let mut announced = false;
    loop {
        let record = api
            .request(reqwest::Method::GET, &format!("v1/sandboxes/{id}"), None)
            .await?;
        match text(&record, "status") {
            status if is_ready(status) => return Ok(true),
            status if is_starting(status) => {}
            status => {
                eprintln!(
                    "Computer {} is {status}; see `magic computer show {}`.",
                    terminal_ui::short_id(id),
                    terminal_ui::short_id(id)
                );
                return Ok(false);
            }
        }
        if started.elapsed() > limit {
            eprintln!(
                "Computer {} is still starting; check it with `magic computer show {}`.",
                terminal_ui::short_id(id),
                terminal_ui::short_id(id)
            );
            return Ok(false);
        }
        if !announced {
            eprintln!(
                "Waiting for computer {} to start…",
                terminal_ui::short_id(id)
            );
            announced = true;
        }
        tokio::time::sleep(poll).await;
    }
}

#[cfg(test)]
#[tokio::test]
async fn waiting_follows_the_computer_until_it_runs_fails_or_times_out() {
    use axum::{routing::get, Json, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    // Each computer reports its statuses in order, then repeats the last one.
    let polls = std::sync::Arc::new(AtomicUsize::new(0));
    let counter = polls.clone();
    let app = Router::new().route(
        "/v1/sandboxes/:id",
        get(
            move |axum::extract::Path(id): axum::extract::Path<String>| {
                let counter = counter.clone();
                async move {
                    let statuses: &[&str] = match &id[..1] {
                        "1" => &["creating", "PENDING", "RUNNING"],
                        "2" => &["starting", "failed"],
                        _ => &["starting"],
                    };
                    let call = counter.fetch_add(1, Ordering::SeqCst);
                    let index = call.min(statuses.len() - 1);
                    Json(json!({"id": id, "status": statuses[index]}))
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = Api::new(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (poll, limit) = (Duration::from_millis(5), Duration::from_millis(200));
    for (id, expected) in [
        ("11111111-1111-4111-8111-111111111111", true),
        ("22222222-2222-4222-8222-222222222222", false),
        ("33333333-3333-4333-8333-333333333333", false),
    ] {
        polls.store(0, Ordering::SeqCst);
        let ready = wait_until_running_every(&api, id, poll, limit)
            .await
            .unwrap();
        assert_eq!(ready, expected, "{id}");
    }
    server.abort();
}

fn sandbox_termination_message(result: &Value) -> String {
    let action = if result["status"] == "ended" {
        "Terminated"
    } else {
        "Termination queued for"
    };
    let id = text(result, "id");
    match text(result, "provider_id") {
        "" => format!("{action} computer {id}"),
        provider_id => format!("{action} computer {id} ({provider_id})"),
    }
}

/// Describe a computer for confirmation prompts, for example
/// `1a2b3c4d (my-dev, image canonical, running)`.
fn computer_description(record: &Value) -> String {
    let id = text(record, "id");
    let mut details = Vec::new();
    if !text(record, "notes").is_empty() {
        details.push(table_cell(text(record, "notes"), 40));
    }
    if !image_label(record).is_empty() {
        details.push(format!("image {}", table_cell(image_label(record), 40)));
    }
    if !text(record, "status").is_empty() {
        details.push(text(record, "status").to_owned());
    }
    let short = terminal_ui::short_id(id);
    if details.is_empty() {
        short.to_owned()
    } else {
        format!("{short} ({})", details.join(", "))
    }
}

#[cfg(test)]
#[test]
fn provider_configuration_accepts_optional_but_not_conflicting_json_sources() {
    let base = ["magic", "provider", "configure", "modal"];
    for arguments in [
        vec!["--secret-string", "{}"],
        vec!["--secret-file", "secret.json"],
    ] {
        assert!(Cli::try_parse_from(base.into_iter().chain(arguments)).is_ok());
    }
    assert!(Cli::try_parse_from(base).is_ok());
    assert!(Cli::try_parse_from(base.into_iter().chain([
        "--secret-string",
        "{}",
        "--secret-file",
        "secret.json",
    ]))
    .is_err());
}

#[cfg(test)]
#[test]
fn provider_install_accepts_one_source_and_rejects_the_retired_command() {
    let cli = Cli::try_parse_from(["magic", "provider", "install", "apple-container"]).unwrap();
    assert!(matches!(
        cli.command,
        Some(Commands::Provider {
            command: ProviderCommands::Install { names, file: None }
        }) if names == ["apple-container"]
    ));
    let cli =
        Cli::try_parse_from(["magic", "provider", "install", "modal", "apple-container"]).unwrap();
    assert!(matches!(cli.command, Some(Commands::Provider {
        command: ProviderCommands::Install { names, file: None }
    }) if names == ["modal", "apple-container"]));
    let cli =
        Cli::try_parse_from(["magic", "provider", "install", "--file", "provider.tar.gz"]).unwrap();
    assert!(matches!(
        cli.command,
        Some(Commands::Provider {
            command: ProviderCommands::Install { names, file: Some(file) }
        }) if names.is_empty() && file == Path::new("provider.tar.gz")
    ));
    for args in [
        vec!["magic", "provider", "install"],
        vec!["magic", "provider", "install", "--file"],
        vec![
            "magic",
            "provider",
            "install",
            "modal",
            "apple-container",
            "--file",
            "provider.tar.gz",
        ],
        vec![
            "magic",
            "provider",
            "install",
            "--file",
            "provider.tar.gz",
            "modal",
            "apple-container",
        ],
        vec![
            "magic",
            "provider",
            "install",
            "apple-container",
            "--file",
            "provider.tar.gz",
        ],
        vec![
            "magic",
            "computer",
            "local-install",
            "--file",
            "provider.tar.gz",
        ],
        vec![
            "magic",
            "computer",
            "local-run",
            "--catalog",
            "catalog.json",
        ],
        vec![
            "magic",
            "computer",
            "local",
            "--connection",
            "11111111-1111-4111-8111-111111111111",
        ],
        vec!["magic", "provider", "add", "--file", "provider.tar.gz"],
        vec![
            "magic",
            "provider",
            "remove",
            "example",
            "--version",
            "1.0.0",
        ],
        vec!["magic", "internal-provider-runner"],
        vec!["magic", "computer", "create", "--image", "alpine"],
    ] {
        assert!(Cli::try_parse_from(args).is_err());
    }
}

#[cfg(test)]
#[test]
fn sandbox_termination_message_omits_empty_provider_id() {
    let id = "11111111-1111-4111-8111-111111111111";
    for (status, expected) in [
        ("ended", format!("Terminated computer {id}")),
        (
            "terminating",
            format!("Termination queued for computer {id}"),
        ),
    ] {
        let mut result = json!({"id": id, "status": status});
        assert_eq!(sandbox_termination_message(&result), expected);

        result["provider_id"] = json!("");
        assert_eq!(sandbox_termination_message(&result), expected);

        result["provider_id"] = json!("provider-sandbox-1");
        assert_eq!(
            sandbox_termination_message(&result),
            format!("{expected} (provider-sandbox-1)")
        );
    }
}

#[cfg(test)]
#[test]
fn computer_description_names_the_computer() {
    let id = "1a2b3c4d-1111-4111-8111-111111111111";
    assert_eq!(computer_description(&json!({"id": id})), "1a2b3c4d");
    assert_eq!(
        computer_description(&json!({
            "id": id, "notes": "my-dev", "status": "running",
            "template": "image:ghcr.io/usemagicmtn/canonical@sha256:abc"
        })),
        "1a2b3c4d (my-dev, image canonical, running)"
    );
}

#[cfg(test)]
#[test]
fn pi_attach_rejects_removed_relay_options() {
    let id = "11111111-1111-4111-8111-111111111111";
    assert!(Cli::try_parse_from(["magic", "pi", "attach", id]).is_ok());
    assert!(Cli::try_parse_from(["magic", "pi", "attach", id, "--relay-from", "/repo"]).is_err());
    assert!(Cli::try_parse_from(["magic", "pi", "relay", id, "/repo"]).is_err());
}

#[cfg(test)]
#[test]
fn local_server_accepts_explicit_network_names() {
    let cli = Cli::try_parse_from(["magic", "server", "start"]).unwrap();
    let Some(Commands::Server {
        command: ServerCommands::Start { network, .. },
    }) = cli.command
    else {
        panic!("expected server start");
    };
    assert_eq!(network, None);

    for name in ["default", "none", "my-network.1", "local_net"] {
        let cli = Cli::try_parse_from(["magic", "server", "start", "--network", name]).unwrap();
        let Some(Commands::Server {
            command: ServerCommands::Start { bind, network, .. },
        }) = cli.command
        else {
            panic!("expected server start");
        };
        assert_eq!(bind, "127.0.0.1:1924".parse().unwrap());
        assert_eq!(network.as_deref(), Some(name));
    }
    for name in ["", "bad network", "a/b", ";echo", &"x".repeat(129)] {
        assert!(Cli::try_parse_from(["magic", "server", "start", "--network", name]).is_err());
    }
}

#[cfg(test)]
#[tokio::test]
async fn local_requests_never_request_cloud_login() {
    let app = axum::Router::new().route(
        "/private",
        axum::routing::get(|| async { axum::http::StatusCode::UNAUTHORIZED }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut api = Api::new(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    api.local = true;
    api.token = Some("local-credential".into());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let error = api
        .request(reqwest::Method::GET, "private", None)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("private credential"), "{error}");
    assert!(!error.contains("magic login"), "{error}");
    server.abort();
}

#[cfg(test)]
#[test]
fn server_start_accepts_an_explicit_toml_configuration() {
    let cli =
        Cli::try_parse_from(["magic", "server", "start", "--config", "settings.toml"]).unwrap();
    let Some(Commands::Server {
        command: ServerCommands::Start { config, .. },
    }) = cli.command
    else {
        panic!("expected server start");
    };
    assert_eq!(config, Some(PathBuf::from("settings.toml")));
    assert!(Cli::try_parse_from(["magic", "server", "start", "--config"]).is_err());
}
