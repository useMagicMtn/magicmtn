//! A local, outbound-only provider runner. No provider package is downloaded or
//! installed on demand; the local catalog pins everything this agent can run.
use anyhow::{ensure, Context, Result};
use clap::Parser;
use magicmtn_provider_framework::host::{Pin, ProcessEnvironment, Registry};
use magicmtn_sdk::plugin::{ErrorCode, Operation, Outcome, ProviderError};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::PathBuf, time::Duration};

#[derive(Parser)]
pub(crate) struct Args {
    #[arg(long, env = "MAGICMTN_SERVER_URL")]
    pub(crate) server_url: String,
    #[arg(long, env = "MAGICMTN_PROVIDER_CATALOG")]
    pub(crate) catalog: PathBuf,
}
async fn post(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    path: &str,
    body: Value,
) -> Result<Value> {
    Ok(client
        .post(format!("{base}{path}"))
        .bearer_auth(token)
        .json(&body)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}
pub(crate) async fn run(args: Args) -> Result<!> {
    let url = reqwest::Url::parse(&args.server_url)?;
    ensure!(
        url.scheme() == "https"
            || (url.scheme() == "http"
                && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))),
        "runner requires HTTPS or loopback HTTP"
    );
    ensure!(
        url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "invalid server URL"
    );
    let token = std::env::var("MAGICMTN_PROVIDER_RUNNER_TOKEN")
        .context("supply the runner credential through MAGICMTN_PROVIDER_RUNNER_TOKEN")?;
    let catalog = args.catalog.canonicalize()?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(
            catalog
                .parent()
                .context("catalog directory missing")?
                .join(".lock"),
        )?;
    lock.try_lock_shared()
        .context("provider store is being modified; try starting the runner again")?;
    let registry = Registry::from_catalog(&catalog)?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let base = args.server_url.trim_end_matches('/').to_owned();
    let heartbeat_client = client.clone();
    let heartbeat_base = base.clone();
    let heartbeat_token = token.clone();
    tokio::spawn(async move {
        loop {
            let _ = post(
                &heartbeat_client,
                &heartbeat_base,
                &heartbeat_token,
                "/v1/provider-runner/heartbeat",
                json!({}),
            )
            .await;
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    });
    loop {
        let response = match post(
            &client,
            &base,
            &token,
            "/v1/provider-runner/claim",
            json!({"egress":true}),
        )
        .await
        {
            Ok(value) => value,
            Err(_) => {
                eprintln!("provider runner: server unavailable");
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            }
        };
        let job = &response["job"];
        if job.is_null() {
            tokio::time::sleep(Duration::from_millis(250)).await;
            continue;
        }
        let result = async {
            let pin: Pin = serde_json::from_value(job["binding"]["pin"].clone())?;
            ensure!(
                registry.installed_pin(&pin)?.manifest.credential.is_none(),
                "credential-aware providers require an authorized execution host"
            );
            let operation: Operation = serde_json::from_value(job["operation"].clone())?;
            let mut values: BTreeMap<String, String> =
                serde_json::from_value(job["binding"]["configuration"].clone())?;
            values.insert(
                "PATH".into(),
                "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin".into(),
            );
            // Local provider runtimes live on this host. The server sends no keys.
            for key in [
                "HOME",
                "MAGICMTN_MXC_STATE_DIR",
                "MAGICMTN_FIRECRACKER_CONFIG",
            ] {
                if let Ok(value) = std::env::var(key) {
                    values.insert(key.into(), value);
                }
            }
            let scope = job["binding"]["connection_id"]
                .as_str()
                .context("connection missing")?;
            let result = registry
                .call_configured(
                    &pin,
                    scope,
                    operation,
                    Duration::from_secs(300),
                    Some(&ProcessEnvironment { values }),
                )
                .await;
            registry.release(scope).await;
            result
        }
        .await;
        let outcome = match result {
            Ok(value) => Outcome::Ok(value),
            Err(_) => Outcome::Error(ProviderError {
                code: ErrorCode::UpstreamUnavailable,
                retryable: false,
                message: "local provider operation failed; reconcile before retry".into(),
            }),
        };
        // Never rerun a claimed operation if posting its result fails.
        let id = job["id"].as_str().context("job id missing")?;
        let path = format!("/v1/provider-runner/jobs/{id}/result");
        let body = json!({"lease_token":job["lease_token"],"outcome":outcome});
        loop {
            match post(&client, &base, &token, &path, body.clone()).await {
                Ok(_) => break,
                Err(error) => {
                    let status = error
                        .downcast_ref::<reqwest::Error>()
                        .and_then(reqwest::Error::status);
                    if status.is_some_and(|status| {
                        status.is_client_error()
                            && status != reqwest::StatusCode::REQUEST_TIMEOUT
                            && status != reqwest::StatusCode::TOO_MANY_REQUESTS
                    }) {
                        eprintln!("provider runner: result rejected by server");
                        break;
                    }
                    eprintln!("provider runner: retrying result delivery");
                    tokio::time::sleep(Duration::from_secs(3)).await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        extract::State,
        http::{HeaderMap, StatusCode},
        routing::post,
        Json, Router,
    };
    use sha2::{Digest, Sha256};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    };

    #[tokio::test]
    async fn runner_executes_pinned_jobs_and_sanitizes_failures() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        #[derive(Clone)]
        struct Fixture {
            claims: Arc<AtomicUsize>,
            results: Arc<Mutex<Vec<Value>>>,
            pin: Value,
        }
        let directory = tempfile::tempdir()?;
        let executable = directory.path().join("provider");
        let manifest = json!({"manifest_version":1,"provider_version":"1.0.0","capabilities":{"inference_tasks":[],"sandbox_operations":[],"editable_surfaces":[],"observe":false,"evaluate":false,"deploy":false}});
        let script=format!("#!/usr/bin/env python3\nimport json,sys\nfor line in sys.stdin:\n r=json.loads(line)\n value={{'kind':'description','value':json.loads({manifest})}} if r['operation']['name']=='describe' else {{'kind':'done'}}\n print(json.dumps({{'id':r['id'],'protocol_version':r['protocol_version'],'provider':r['provider'],'outcome':{{'ok':value}}}}),flush=True)\n if r['operation']['name']=='shutdown': break\n",manifest=serde_json::to_string(&manifest.to_string())?);
        std::fs::write(&executable, &script)?;
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))?;
        let digest = format!("{:x}", Sha256::digest(script.as_bytes()));
        let catalog = directory.path().join("catalog.json");
        std::fs::write(&catalog,json!([{"package":{"name":"fixture","version":"1.0.0","protocol_version":1,"os":std::env::consts::OS,"arch":std::env::consts::ARCH,"sha256":digest},"manifest":manifest,"active":true,"executable":executable}]).to_string())?;
        let state = Fixture {
            claims: Default::default(),
            results: Default::default(),
            pin: json!({"name":"fixture","version":"1.0.0","sha256":digest}),
        };
        let app=Router::new().route("/v1/provider-runner/heartbeat",post(||async{Json(json!({"ok":true}))}))
            .route("/v1/provider-runner/claim",post(|State(s):State<Fixture>,headers:HeaderMap,Json(claim):Json<Value>|async move {
                assert_eq!(claim["egress"],true);
                assert_eq!(headers["authorization"],"Bearer fixture-runner");
                let index=s.claims.fetch_add(1,Ordering::SeqCst);
                if index == 0 { return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({}))); }
                if index == 1 { return (StatusCode::OK, Json(json!({"job":null}))); }
                let mut job=json!({"id":"job","lease_token":"lease","binding":{"pin":s.pin,"configuration":{},"connection_id":"fixture"},"operation":{"name":"describe"}});
                if index==3 {job["binding"]["pin"]["sha256"]=json!("0".repeat(64));}
                if index>=4 {job.as_object_mut().unwrap().remove("id");}
                (StatusCode::OK, Json(json!({"job":job})))
            }))
            .route("/v1/provider-runner/jobs/job/result",post(|State(s):State<Fixture>,Json(value):Json<Value>|async move {
                let mut results = s.results.lock().unwrap();
                results.push(value);
                // A transient delivery failure retries the same result. A stale lease is final.
                let status = match results.len() {
                    1 => StatusCode::TOO_MANY_REQUESTS,
                    2 => StatusCode::OK,
                    _ => StatusCode::CONFLICT,
                };
                (status, Json(json!({"ok":status.is_success()})))
            })).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        struct Restore(Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(v) => std::env::set_var("MAGICMTN_PROVIDER_RUNNER_TOKEN", v),
                    None => std::env::remove_var("MAGICMTN_PROVIDER_RUNNER_TOKEN"),
                }
            }
        }
        let _restore = Restore(std::env::var_os("MAGICMTN_PROVIDER_RUNNER_TOKEN"));
        std::env::set_var("MAGICMTN_PROVIDER_RUNNER_TOKEN", "fixture-runner");
        let error = tokio::time::timeout(
            Duration::from_secs(20),
            run(Args {
                server_url: format!("http://{address}"),
                catalog,
            }),
        )
        .await?
        .unwrap_err();
        assert!(error.to_string().contains("job id missing"));
        let results = state.results.lock().unwrap();
        assert_eq!(results.len(), 3);
        assert_eq!(results[0], results[1]);
        assert_eq!(state.claims.load(Ordering::SeqCst), 5);
        assert_eq!(results[0]["outcome"]["ok"]["kind"], "description");
        assert_eq!(
            results[2]["outcome"]["error"]["message"],
            "local provider operation failed; reconcile before retry"
        );
        server.abort();
        Ok(())
    }
}
