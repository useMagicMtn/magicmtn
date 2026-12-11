//! Choose which computer a command acts on when the ID is omitted: the only
//! running computer, or a numbered list in a terminal. Scripts without a
//! terminal get an error instead of a prompt.
use crate::{terminal_ui, text, validate_id, Api};
use anyhow::{bail, Context, Result};
use reqwest::Method;
use serde_json::Value;
use std::io::IsTerminal;

/// For commands that use a computer: the given ID, the only running
/// computer, or one chosen from a list.
pub(crate) async fn resolve(api: &Api, id: Option<String>) -> Result<String> {
    resolve_in(api, id, true, interactive()).await
}

/// For terminate: the given ID or one chosen from a list, never one picked
/// on the person's behalf.
pub(crate) async fn choose(api: &Api, id: Option<String>) -> Result<String> {
    resolve_in(api, id, false, interactive()).await
}

fn interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

async fn resolve_in(
    api: &Api,
    id: Option<String>,
    use_only_running: bool,
    interactive: bool,
) -> Result<String> {
    if let Some(id) = id {
        validate_id(&id)?;
        return Ok(id);
    }
    let list = api.request(Method::GET, "v1/sandboxes", None).await?;
    let records = list.as_array().context("invalid computer list")?;
    let running: Vec<Value> = records
        .iter()
        .filter(|record| crate::is_ready(text(record, "status")))
        .cloned()
        .collect();
    if use_only_running && running.len() == 1 {
        let id = text(&running[0], "id").to_owned();
        eprintln!(
            "Using computer {}, the only running computer",
            terminal_ui::short_id(&id)
        );
        return Ok(id);
    }
    if !interactive {
        bail!("specify a computer ID; run `magic computer list` to see computers");
    }
    if running.is_empty() {
        bail!("no running computers; create one with `magic computer new`");
    }
    // The same columns as `magic computer list`, so the choice looks familiar.
    let rows = crate::computer_rows(&running, records, crate::now_ms());
    let choices: Vec<(String, String)> = running
        .iter()
        .map(|record| text(record, "id").to_owned())
        .zip(terminal_ui::render_table(None, &rows))
        .collect();
    terminal_ui::pick_in_terminal("Choose a computer", &choices)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const RUNNING: &str = "11111111-1111-4111-8111-111111111111";

    /// A fake server with the given computers.
    async fn server(records: Value) -> (Api, tokio::task::JoinHandle<()>) {
        use axum::{routing::get, Json, Router};
        let app = Router::new().route(
            "/v1/sandboxes",
            get(move || async move { Json(records.clone()) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = Api::new(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (api, server)
    }

    fn one_running() -> Value {
        json!([
            {"id": RUNNING, "status": "RUNNING"},
            {"id": "22222222-2222-4222-8222-222222222222", "status": "failed"},
            {"id": "33333333-3333-4333-8333-333333333333", "status": "ended"},
        ])
    }

    #[tokio::test]
    async fn explicit_ids_come_first_then_the_only_running_computer() {
        let (api, server) = server(one_running()).await;
        let explicit = resolve_in(&api, Some("abcd".into()), true, false);
        assert_eq!(explicit.await.unwrap(), "abcd");
        let invalid = resolve_in(&api, Some("not-hex!".into()), true, false);
        assert!(invalid.await.is_err());
        let only = resolve_in(&api, None, true, false);
        assert_eq!(only.await.unwrap(), RUNNING);
        server.abort();
    }

    #[tokio::test]
    async fn terminate_never_chooses_implicitly() {
        let (api, server) = server(one_running()).await;
        let error = resolve_in(&api, None, false, false).await.unwrap_err();
        assert!(
            error.to_string().starts_with("specify a computer ID"),
            "{error}"
        );
        server.abort();
    }

    #[tokio::test]
    async fn without_running_computers_people_are_told_to_create_one() {
        let (api, server) = server(json!([])).await;
        let error = resolve_in(&api, None, true, true).await.unwrap_err();
        assert!(error.to_string().contains("magic computer new"), "{error}");
        server.abort();
    }
}
