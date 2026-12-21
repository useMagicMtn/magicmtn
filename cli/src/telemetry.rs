use anyhow::Error;
use sentry::{ClientInitGuard, ClientOptions, Level};

// A Sentry DSN is a public ingestion address. The CLI cannot rely on a server
// environment variable because it runs on users' machines.
const CLIENTS_DSN: &str = "https://0cd93d5f67a490a71dfdb14744f85bc4@o4512304122429440.ingest.us.sentry.io/4512309266022400";

pub(crate) fn init() -> ClientInitGuard {
    sentry::init((
        CLIENTS_DSN,
        ClientOptions::new()
            .release(concat!("magic-cli@", env!("CARGO_PKG_VERSION")))
            .environment("production")
            .send_default_pii(false),
    ))
}

pub(crate) fn report(client: &str, operation: &str, error: &Error) {
    if !crate::configuration::error_reporting().unwrap_or(false) {
        return;
    }
    let message = error.to_string().to_ascii_lowercase();
    // Remote exits are queued by the authenticated server relay.
    if message.starts_with("terminal disconnected: status ")
        || message.starts_with("remote terminal exited with status ")
        || operation == "report"
        || message.contains("cancelled")
        || message.contains("not signed in")
        || message.contains("select an available")
    {
        return;
    }
    // Error chains can contain server responses, paths, or provider input.
    // Report a stable failure category and operation without copying those values.
    let status = message
        .strip_prefix("server returned ")
        .and_then(|rest| rest.get(..3))
        .filter(|value| value.bytes().all(|byte| byte.is_ascii_digit()));
    let category = if status.is_some() {
        "server_response"
    } else if message.starts_with("terminal connection")
        || message.starts_with("terminal disconnected")
    {
        "terminal_connection"
    } else if error.downcast_ref::<reqwest::Error>().is_some() {
        "http_transport"
    } else if error.downcast_ref::<std::io::Error>().is_some() {
        "io"
    } else {
        "operation"
    };
    sentry::with_scope(
        |scope| {
            scope.set_tag("client", client);
            scope.set_tag("operation", operation);
            scope.set_tag("failure_category", category);
            if let Some(status) = status {
                scope.set_tag("http_status", status);
            }
        },
        || {
            sentry::capture_message(&format!("{client} {operation} failed"), Level::Error);
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Capture(Mutex<Vec<serde_json::Value>>);
    impl sentry::Transport for Capture {
        fn send_envelope(&self, envelope: sentry::Envelope) {
            if let Some(event) = envelope.event() {
                self.0.lock().unwrap().push(serde_json::json!(event));
            }
        }
    }

    #[test]
    fn reports_only_categories_and_suppresses_expected_exits() -> anyhow::Result<()> {
        // Keep the opt-in file and the in-memory Sentry client private to this process.
        if std::env::var_os("MAGICMTN_TEST_CAPTURE_REPORTS").is_none() {
            let directory = tempfile::tempdir()?;
            std::fs::write(directory.path().join("config"), "error-reporting = true")?;
            let output = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "telemetry::tests::reports_only_categories_and_suppresses_expected_exits",
                ])
                .env("MAGICMTN_CONFIG_DIRECTORY", directory.path())
                .env("MAGICMTN_TEST_CAPTURE_REPORTS", "1")
                .output()?;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stdout)
            );
            return Ok(());
        }
        let captured = Arc::new(Capture(Mutex::new(Vec::new())));
        let _guard = sentry::init(
            ClientOptions::new()
                .dsn("https://fixture@example.test/1")
                .transport(captured.clone()),
        );
        let send = |error| report("magic-cli", "attach", &error);
        for message in [
            "Terminal disconnected: status 403",
            "Remote terminal exited with status 1",
            "Cancelled",
            "Not signed in",
            "Select an available model",
        ] {
            send(anyhow::anyhow!(message));
        }
        report(
            "magic-cli",
            "report",
            &anyhow::anyhow!("skip recursive report"),
        );
        send(anyhow::anyhow!("Server returned 503: private data"));
        send(anyhow::anyhow!("Terminal connection lost: private data"));
        send(std::io::Error::other("private data").into());
        send(
            reqwest::Client::new()
                .get("invalid url")
                .build()
                .unwrap_err()
                .into(),
        );
        send(anyhow::anyhow!("private data"));
        let events = captured.0.lock().unwrap();
        assert_eq!(events.len(), 5);
        assert_eq!(events[0]["tags"]["http_status"], "503");
        for (event, category) in events.iter().zip([
            "server_response",
            "terminal_connection",
            "io",
            "http_transport",
            "operation",
        ]) {
            assert_eq!(event["tags"]["failure_category"], category);
            assert_eq!(event["message"], "magic-cli attach failed");
            assert!(!event.to_string().contains("private data"));
        }
        Ok(())
    }
}
