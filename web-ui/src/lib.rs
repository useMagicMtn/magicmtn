//! Templates and embedded assets used by MagicMtn dashboard hosts.
pub mod mcp;
use askama::Template;
use axum::{http::header, routing::get, Router};
use serde::Deserialize;

#[derive(Template, Deserialize)]
#[template(path = "shared/images.html")]
pub struct ImageCatalog {
    pub images: Vec<Image>,
}

#[derive(Deserialize)]
pub struct Image {
    pub name: String,
    #[serde(rename = "source")]
    pub description: String,
    pub preparations: Vec<Preparation>,
}

#[derive(Deserialize)]
pub struct Preparation {
    pub provider: String,
    pub ready: bool,
}

#[derive(Template)]
#[template(path = "shared/computers.html")]
pub struct Computers {
    pub computers: Vec<Computer>,
}

#[derive(Deserialize)]
pub struct Computer {
    pub id: String,
    pub status: String,
    #[serde(default)]
    pub template: String,
    pub created_at: Option<String>,
    pub notes: Option<String>,
    pub ttl_seconds: Option<i64>,
    pub shutdown_reason: Option<String>,
    pub failure_reason: Option<String>,
    pub runtime_state: Option<String>,
    pub runtime_checked_at: Option<String>,
    pub initiator_type: Option<String>,
    /// What the computer's Pi session is doing: `working` or `idle`.
    #[serde(skip)]
    pub activity: Option<&'static str>,
    /// Whether the computer has a Pi session terminal to stream.
    #[serde(skip)]
    pub pi_session: bool,
    /// Host-supplied details that are not part of the stored record.
    #[serde(skip)]
    pub details: ComputerDetails,
}

/// Details a host derives from its own state for a computer.
#[derive(Default)]
pub struct ComputerDetails {
    /// Seconds until the computer's time limit ends it; negative once passed.
    pub expires_in_seconds: Option<i64>,
    pub ended_at: Option<String>,
    pub provider: Option<String>,
    /// Attempts made by a termination that has not completed yet.
    pub cleanup_attempts: Option<i64>,
    pub repositories: Vec<String>,
}

impl Computer {
    /// Time left before the time limit ends a running computer.
    pub fn expires_in(&self) -> Option<String> {
        let seconds = self.details.expires_in_seconds?;
        (self.status == "running" && seconds > 0).then(|| duration(seconds))
    }

    pub fn time_limit(&self) -> Option<String> {
        self.ttl_seconds.filter(|s| *s > 0).map(duration)
    }

    /// Why the computer ended, in words.
    pub fn end_reason(&self) -> Option<String> {
        let reason = self.shutdown_reason.as_deref()?;
        Some(
            match reason {
                "user_requested" | "sandbox_terminated" => "Terminated",
                "sandbox_ttl_expired" => "Time limit reached",
                "runtime_missing" => "No longer found on its provider",
                other => return Some(sentence(other)),
            }
            .into(),
        )
    }

    pub fn failure(&self) -> Option<String> {
        self.failure_reason.as_deref().map(sentence)
    }

    pub fn created_by(&self) -> Option<String> {
        self.initiator_type
            .as_deref()
            .map(|initiator| match initiator {
                "cli" => "CLI".into(),
                other => sentence(other),
            })
    }
}

/// Formats seconds as its two largest units, such as `21h 14m`.
fn duration(seconds: i64) -> String {
    let minutes = seconds / 60;
    let (days, hours, minutes) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    match (days, hours, minutes) {
        (0, 0, 0) => "less than a minute".into(),
        (0, 0, m) => format!("{m}m"),
        (0, h, 0) => format!("{h}h"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, 0, _) => format!("{d}d"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

/// Turns a snake_case code into a sentence-case phrase.
fn sentence(code: &str) -> String {
    let words = code.replace('_', " ");
    let mut chars = words.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

#[derive(Template)]
#[template(path = "shared/computer.html")]
pub struct ComputerPage {
    pub computer: Computer,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_use_the_two_largest_units() {
        assert_eq!(duration(30), "less than a minute");
        assert_eq!(duration(14 * 60), "14m");
        assert_eq!(duration(3600), "1h");
        assert_eq!(duration(21 * 3600 + 14 * 60 + 5), "21h 14m");
        assert_eq!(duration(86400), "1d");
        assert_eq!(duration(2 * 86400 + 3 * 3600 + 60), "2d 3h");
    }

    #[test]
    fn codes_read_as_sentences() {
        assert_eq!(
            sentence("provider_status_unsupported"),
            "Provider status unsupported"
        );
        assert_eq!(sentence(""), "");
    }

    fn computer(record: serde_json::Value) -> Computer {
        serde_json::from_value(record).unwrap()
    }

    #[test]
    fn computer_describes_its_lifecycle() {
        let mut running = computer(serde_json::json!({
            "id": "a", "status": "running", "ttl_seconds": 7200,
            "initiator_type": "cli", "failure_reason": "provider_unavailable",
        }));
        running.details.expires_in_seconds = Some(3600);
        assert_eq!(running.expires_in().as_deref(), Some("1h"));
        assert_eq!(running.time_limit().as_deref(), Some("2h"));
        assert_eq!(running.created_by().as_deref(), Some("CLI"));
        assert_eq!(running.failure().as_deref(), Some("Provider unavailable"));
        assert_eq!(running.end_reason(), None);
        running.details.expires_in_seconds = Some(-5);
        assert_eq!(running.expires_in(), None);

        for (reason, text) in [
            ("user_requested", "Terminated"),
            ("sandbox_terminated", "Terminated"),
            ("sandbox_ttl_expired", "Time limit reached"),
            ("runtime_missing", "No longer found on its provider"),
            ("provider_lost", "Provider lost"),
        ] {
            let ended = computer(serde_json::json!({
                "id": "b", "status": "ended", "shutdown_reason": reason,
                "ttl_seconds": 0, "initiator_type": "chat_session",
            }));
            assert_eq!(ended.end_reason().as_deref(), Some(text));
            assert_eq!(ended.time_limit(), None);
            assert_eq!(ended.expires_in(), None);
            assert_eq!(ended.created_by().as_deref(), Some("Chat session"));
        }
    }

    #[test]
    fn computer_page_renders_details() {
        let mut ended = computer(serde_json::json!({
            "id": "c", "status": "ended", "template": "base", "notes": "hi",
            "ttl_seconds": 60, "shutdown_reason": "user_requested",
            "failure_reason": "boom", "runtime_state": "gone",
            "runtime_checked_at": "2026-01-01T00:00:00Z", "initiator_type": "cli",
        }));
        ended.details = ComputerDetails {
            expires_in_seconds: Some(10),
            ended_at: Some("2026-01-01T00:00:00Z".into()),
            provider: Some("native 1.0.0".into()),
            cleanup_attempts: Some(1),
            repositories: vec!["octo/repo".into()],
        };
        let page = ComputerPage { computer: ended }.render().unwrap();
        assert!(page.contains("native 1.0.0"));
        assert!(page.contains("octo/repo"));
        let mut running = computer(serde_json::json!({"id": "d", "status": "running"}));
        running.activity = Some("working");
        running.pi_session = true;
        let list = Computers {
            computers: vec![running],
        }
        .render()
        .unwrap();
        assert!(list.contains("d"));
    }
}

#[derive(Template)]
#[template(path = "shared/providers.html")]
pub struct Providers {
    pub installed: Vec<ProviderRelease>,
}

pub struct ProviderRelease {
    pub name: String,
    pub version: String,
    pub platform: String,
    pub active: bool,
}

pub fn html(page: impl Template) -> Result<axum::response::Html<String>, axum::http::StatusCode> {
    page.render()
        .map(axum::response::Html)
        .map_err(|_| axum::http::StatusCode::INTERNAL_SERVER_ERROR)
}

#[derive(Template)]
#[template(path = "shared/templates.html")]
pub struct TemplatesPage {
    pub source: String,
}

#[derive(Template)]
#[template(path = "shared/mcp.html")]
pub struct McpPage {
    pub services: &'static [mcp::McpService],
}

pub fn assets() -> Router {
    let mut router = Router::new();
    macro_rules! asset {
        ($path:literal, $mime:literal) => {
            router = router.route(
                concat!("/static/", $path),
                get(|| async {
                    (
                        [(header::CONTENT_TYPE, $mime)],
                        include_bytes!(concat!("../static/", $path)).as_slice(),
                    )
                }),
            );
        };
    }
    asset!("templates.css", "text/css");
    asset!("mcp-catalog.js", "text/javascript; charset=utf-8");
    asset!("templates.js", "application/javascript");
    asset!("app.css", "text/css; charset=utf-8");
    asset!("dashboard.js", "text/javascript; charset=utf-8");
    asset!("computer-views.js", "text/javascript; charset=utf-8");
    asset!("favicon.svg", "image/svg+xml");
    asset!("fonts/DMMono-Medium.woff2", "font/woff2");
    asset!("fonts/DMMono-Regular.woff2", "font/woff2");
    asset!("fonts/InstrumentSerif-Italic.woff2", "font/woff2");
    asset!("fonts/InstrumentSerif-Regular.woff2", "font/woff2");
    asset!("fonts/PublicSans-Italic.woff2", "font/woff2");
    asset!("fonts/PublicSans.woff2", "font/woff2");
    asset!("fonts/ibm-plex-sans-medium.ttf", "font/ttf");
    asset!("fonts/ibm-plex-sans-regular.ttf", "font/ttf");
    asset!("furnace.css", "text/css; charset=utf-8");
    asset!("htmx.min.js", "text/javascript; charset=utf-8");
    asset!("layout.css", "text/css; charset=utf-8");
    asset!("shell.css", "text/css; charset=utf-8");
    asset!("wordmark-dark.svg", "image/svg+xml");
    asset!("wordmark.svg", "image/svg+xml");
    router
}
