//! Model entries persist across CLI invocations; no background process is used.
//! Defaults, image selections and authorization continue to come from the server.
use crate::Api;
use anyhow::{ensure, Context, Result};
use reqwest::{header::HeaderMap, Method};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const MAX_BYTES: usize = 2 * 1024 * 1024;
const REVISION_HEADER: &str = "magic-catalog-revision";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    source_revision: Option<String>,
    models_revision: String,
    scope: Value,
    models: Vec<Value>,
}

struct Cache {
    path: PathBuf,
    observed: PathBuf,
}

fn digest(value: &Value) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

fn valid_revision(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|c| c.is_ascii_hexdigit())
}

pub(crate) fn session_scope(api: &Api) -> Result<String> {
    digest(&json!([api.base.as_str(), api.token]))
}

impl Cache {
    fn at(root: &Path, api: &Api) -> Result<Self> {
        // Account tokens are hashed, never written into model snapshots. A new
        // account/session or service origin cannot reuse another account's file.
        let key = session_scope(api)?;
        let root = root.join("model-catalogs");
        Ok(Self {
            path: root.join(format!("{key}.json")),
            observed: root.join(format!("{key}.revision")),
        })
    }

    fn observed(&self) -> Option<String> {
        let value = fs::read_to_string(&self.observed).ok()?;
        valid_revision(&value).then_some(value)
    }

    fn read(&self) -> Option<Saved> {
        (|| -> Result<Saved> {
            let mut bytes = Vec::new();
            fs::File::open(&self.path)?
                .take(MAX_BYTES as u64 + 1)
                .read_to_end(&mut bytes)?;
            ensure!(bytes.len() <= MAX_BYTES, "catalog exceeds size limit");
            let saved: Saved = serde_json::from_slice(&bytes)?;
            ensure!(
                saved.models_revision
                    == digest(&json!({"scope":saved.scope,"models":saved.models}))?,
                "catalog checksum differs"
            );
            Ok(saved)
        })()
        .ok()
    }

    fn hydrate(&self, value: &mut Value, cached: Option<&Saved>) -> Result<()> {
        if value["models_unchanged"] == true {
            let cached = cached.context("server omitted uncached models")?;
            ensure!(
                value["models_revision"] == cached.models_revision
                    && value["scope"] == cached.scope,
                "catalog scope or revision differs"
            );
            value["models"] = json!(cached.models);
        }
        let Some(revision) = value["models_revision"].as_str() else {
            // Servers without conditional catalogs retain their existing behavior.
            return Ok(());
        };
        ensure!(valid_revision(revision), "invalid catalog revision");
        let models = value["models"]
            .as_array()
            .context("model catalog missing")?;
        ensure!(
            revision == digest(&json!({"scope":value["scope"],"models":models}))?,
            "catalog checksum differs"
        );
        let saved = Saved {
            source_revision: self.observed(),
            models_revision: revision.into(),
            scope: value["scope"].clone(),
            models: models.clone(),
        };
        if !cached.is_some_and(|old| {
            old.models_revision == saved.models_revision
                && old.source_revision == saved.source_revision
        }) {
            let bytes = serde_json::to_vec(&saved)?;
            // Disk caching is optional; a full disk must not turn successful
            // inference discovery into a failed command.
            let _ = atomic_write(&self.path, &bytes);
        }
        value.as_object_mut().unwrap().remove("models_unchanged");
        Ok(())
    }
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    ensure!(bytes.len() <= MAX_BYTES, "catalog exceeds size limit");
    let root = path.parent().context("cache directory required")?;
    let mut directory = fs::DirBuilder::new();
    directory.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        directory.mode(0o700);
    }
    directory.create(root)?;
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

pub(crate) fn observe(api: &Api, headers: &HeaderMap) {
    let Some(revision) = headers
        .get(REVISION_HEADER)
        .and_then(|v| v.to_str().ok())
        .filter(|v| valid_revision(v))
    else {
        return;
    };
    if api.token.is_none() {
        return;
    }
    let _result = (|| -> Result<()> {
        let cache = Cache::at(&crate::configuration::directory()?, api)?;
        if cache.observed().as_deref() != Some(revision) {
            atomic_write(&cache.observed, revision.as_bytes())?;
        }
        Ok(())
    })();
}

pub(crate) async fn catalog(api: &Api, force: bool) -> Result<Value> {
    let cache = Cache::at(&crate::configuration::directory()?, api)?;
    catalog_cached(api, &cache, force).await
}

async fn catalog_cached(api: &Api, cache: &Cache, force: bool) -> Result<Value> {
    let saved = (!force && api.token.is_some())
        .then(|| cache.read())
        .flatten();
    let revision = saved
        .as_ref()
        .filter(|saved| saved.source_revision == cache.observed())
        .map(|saved| saved.models_revision.as_str());
    let headers: Vec<_> = revision
        .into_iter()
        .map(|revision| ("magic-catalog-models", revision))
        .collect();
    let mut value = if force && api.is_local() {
        api.request(Method::POST, "v1/pi/catalog/refresh", None)
            .await?
    } else {
        api.request_with_headers(Method::GET, "v1/pi/catalog", None, &headers)
            .await?
    };
    cache.hydrate(&mut value, saved.as_ref())?;
    value["account_scope"] = json!(session_scope(api)?);
    if let Some(revision) = cache.observed() {
        value["catalog_revision"] = json!(revision);
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn conditional_requests_reuse_only_model_data_and_still_check_authentication() {
        use axum::{routing::get, Json, Router};
        use std::sync::{
            atomic::{AtomicBool, AtomicUsize, Ordering},
            Arc,
        };
        let root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut api = Api::new(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        api.token = Some("fixture-session".into());
        let cache = Cache::at(root.path(), &api).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let authorized = Arc::new(AtomicBool::new(true));
        let mut full = json!({"scope":{"installation_id":"fixture"},"models":[{"id":"alpha"}],"defaults":{"model_id":"alpha"}});
        full["models_revision"] =
            json!(digest(&json!({"scope":full["scope"],"models":full["models"]})).unwrap());
        let app = Router::new().route(
            "/v1/pi/catalog",
            get({
                let calls = calls.clone();
                let authorized = authorized.clone();
                move |headers: HeaderMap| {
                    let calls = calls.clone();
                    let authorized = authorized.clone();
                    let mut body = full.clone();
                    async move {
                        let number = calls.fetch_add(1, Ordering::SeqCst);
                        if !authorized.load(Ordering::SeqCst) {
                            return (axum::http::StatusCode::UNAUTHORIZED, Json(json!({})));
                        }
                        if let Some(revision) = headers.get("magic-catalog-models") {
                            assert_eq!(
                                revision.to_str().unwrap(),
                                body["models_revision"].as_str().unwrap()
                            );
                            body.as_object_mut().unwrap().remove("models");
                            body["models_unchanged"] = json!(true);
                        }
                        body["default_image"] = json!({"id":format!("image-{number}")});
                        (axum::http::StatusCode::OK, Json(body))
                    }
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let first = catalog_cached(&api, &cache, false).await.unwrap();
        let second = catalog_cached(&api, &cache, false).await.unwrap();
        assert_eq!(first["models"], second["models"]);
        assert_eq!(second["default_image"]["id"], "image-1");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        fs::write(&cache.path, b"invalid cache").unwrap();
        assert!(catalog_cached(&api, &cache, false).await.is_ok());
        authorized.store(false, Ordering::SeqCst);
        assert!(catalog_cached(&api, &cache, false).await.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        server.abort();
    }

    #[test]
    fn cache_hydrates_models_but_preserves_live_metadata_and_scope() {
        let root = tempfile::tempdir().unwrap();
        let mut api = Api::new("https://fixture.test").unwrap();
        api.token = Some("fixture-session".into());
        let cache = Cache::at(root.path(), &api).unwrap();
        let mut value = json!({"scope":{"installation_id":"fixture"},"models":[{"id":"alpha"}],"defaults":{"model_id":"alpha"}});
        value["models_revision"] =
            json!(digest(&json!({"scope":value["scope"],"models":value["models"]})).unwrap());
        cache.hydrate(&mut value, None).unwrap();
        let saved = cache.read().unwrap();
        let mut fresh = json!({"scope":saved.scope,"models_revision":saved.models_revision,"models_unchanged":true,"defaults":{"model_id":"beta"},"default_image":{"id":"new-image"}});
        cache.hydrate(&mut fresh, Some(&saved)).unwrap();
        assert_eq!(fresh["models"], value["models"]);
        assert_eq!(fresh["defaults"]["model_id"], "beta");
        assert_eq!(fresh["default_image"]["id"], "new-image");
        fresh["scope"] = json!({"installation_id":"different"});
        fresh["models_unchanged"] = json!(true);
        assert!(cache.hydrate(&mut fresh, Some(&saved)).is_err());
        api.token = Some("another-session".into());
        assert!(Cache::at(root.path(), &api).unwrap().read().is_none());
        fs::write(&cache.path, b"broken JSON").unwrap();
        assert!(cache.read().is_none());
    }
}
