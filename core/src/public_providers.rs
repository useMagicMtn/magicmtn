//! Visibility for customer-facing APIs. The host chooses which provider identities
//! to expose. Installation, organization enrollment and credentials remain separate.
use anyhow::ensure;
use serde_json::{json, Value};
use std::{collections::BTreeSet, sync::Arc};

#[derive(Clone, Debug)]
pub struct Visibility {
    names: Arc<BTreeSet<String>>,
    managed_label: &'static str,
}

tokio::task_local! {
    static VISIBLE: Visibility;
}

impl Visibility {
    pub fn new(names: Vec<String>) -> anyhow::Result<Self> {
        let mut allowed = BTreeSet::new();
        for name in names {
            ensure!(
                magicmtn_provider_framework::host::valid_name(&name),
                "invalid provider name"
            );
            ensure!(allowed.insert(name), "duplicate provider name");
        }
        Ok(Self {
            names: Arc::new(allowed),
            managed_label: "Managed compute",
        })
    }

    pub fn with_managed_label(mut self, label: &'static str) -> Self {
        self.managed_label = label;
        self
    }

    pub async fn scope<F: std::future::Future>(&self, future: F) -> F::Output {
        VISIBLE.scope(self.clone(), future).await
    }

    /// Scope the policy to this router, including hosts serving multiple deployments.
    /// Requests without a policy cannot expose private provider identities.
    pub fn apply(self, router: axum::Router) -> axum::Router {
        router.layer(axum::middleware::from_fn_with_state(self, visibility))
    }
}

async fn visibility(
    axum::extract::State(policy): axum::extract::State<Visibility>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    policy.scope(next.run(request)).await
}

pub(crate) fn managed_label() -> &'static str {
    VISIBLE
        .try_with(|policy| policy.managed_label)
        .unwrap_or("Managed compute")
}

pub fn contains(name: &str) -> bool {
    VISIBLE
        .try_with(|policy| policy.names.contains(name))
        .unwrap_or(false)
}

pub fn names() -> Vec<String> {
    VISIBLE
        .try_with(|policy| policy.names.iter().cloned().collect())
        .unwrap_or_default()
}

pub fn require(name: &str) -> Result<(), (axum::http::StatusCode, String)> {
    if contains(name) {
        Ok(())
    } else {
        Err((
            axum::http::StatusCode::NOT_FOUND,
            "provider not found".into(),
        ))
    }
}
pub fn library() -> Value {
    let mut value = crate::library::catalog();
    for key in ["inference_providers", "sandbox_providers"] {
        if let Some(providers) = value[key].as_object_mut() {
            providers.retain(|name, _| contains(name));
        }
    }
    value["sandbox_providers"] = json!(names());
    value
}
pub fn model_fields(id: uuid::Uuid, fields: &mut magicmtn_contracts::models::ModelFields) {
    if fields
        .model_configuration
        .provider
        .as_deref()
        .is_some_and(contains)
    {
        return;
    }
    fields.source = "magicmtn".into();
    fields.source_model_id = id.to_string();
    fields.description = "Model served by MagicMtn.".into();
    fields.connection_ref = None;
    fields.model_configuration = magicmtn_contracts::models::ModelConfiguration {
        model: id.to_string(),
        provider: Some("magicmtn".into()),
        version: None,
        parameters: json!({}),
    };
}
pub fn models(
    mut list: magicmtn_contracts::models::ModelList,
) -> magicmtn_contracts::models::ModelList {
    for model in &mut list.models {
        model_fields(model.id, &mut model.fields);
    }
    list
}
pub fn model_result(
    mut result: magicmtn_contracts::models::ModelResult,
) -> magicmtn_contracts::models::ModelResult {
    model_fields(result.model.id, &mut result.model.fields);
    result
}
/// Project structured runtime snapshots only; never run on user text or runner RPCs.
pub fn snapshot(value: &mut Value) {
    let Some(fields) = value.as_object_mut() else {
        return;
    };
    if let Some(provider) = fields
        .get("model_configuration")
        .and_then(|v| v.get("provider"))
        .and_then(Value::as_str)
    {
        if !contains(provider) {
            for key in ["source", "source_model_id", "connection_ref", "description"] {
                fields.remove(key);
            }
        }
    }
    let private = fields
        .get("provider")
        .or_else(|| fields.get("backend"))
        .and_then(Value::as_str)
        .is_some_and(|name| !contains(name));
    if private {
        for key in ["provider", "backend"] {
            if fields.contains_key(key) {
                fields.insert(key.into(), json!("magicmtn"));
            }
        }
        for key in [
            "binding_ref",
            "connection_ref",
            "configuration",
            "parameters",
            "provider_id",
            "version",
            "provider_version",
            "model",
            "source_model_id",
        ] {
            fields.remove(key);
        }
        if fields.contains_key("backend") && fields.contains_key("display_name") {
            fields.insert("display_name".into(), json!(managed_label()));
        }
    }
    for key in ["model_configuration", "model_snapshot", "compute_snapshot"] {
        if let Some(nested) = fields.get_mut(key) {
            snapshot(nested);
        }
    }
    fields.remove("provider_bindings");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn policy_rejects_invalid_and_duplicate_names() {
        for name in ["", "../other", "MixedCase"] {
            assert!(Visibility::new(vec![name.into()]).is_err());
        }
        assert!(Visibility::new(vec!["acme".into(), "acme".into()]).is_err());
    }

    #[tokio::test]
    async fn deployments_have_independent_visibility() {
        async fn check(visible: &str, private: &str) {
            let policy = Visibility::new(vec![visible.into()]).unwrap();
            VISIBLE.scope(policy, async {
                tokio::task::yield_now().await;
                assert!(require(visible).is_ok());
                assert!(require(private).is_err());
                assert_eq!(library()["sandbox_providers"], json!([visible]));
                let mut record = json!({"backend":visible,"model_snapshot":{"provider":private,"connection_ref":"secret"}});
                snapshot(&mut record);
                assert_eq!(record["backend"], visible);
                assert!(record["model_snapshot"].get("connection_ref").is_none());
            }).await;
        }
        tokio::join!(check("acme", "other"), check("other", "acme"));
        assert!(names().is_empty());
        assert!(require("acme").is_err());
    }

    #[test]
    fn public_model_preserves_selection_without_disclosing_adapter() {
        let mut fields = crate::provider_model_catalog::fields(
            "fireworks",
            &magicmtn_sdk::plugin::InferenceModel {
                id: "synthetic-model".into(),
                name: "Synthetic model".into(),
                context_window: 32768,
                max_tokens: 4096,
            },
        )
        .unwrap();
        let name = fields.display_name.clone();
        let id = uuid::Uuid::new_v4();
        model_fields(id, &mut fields);
        assert_eq!(fields.display_name, name);
        assert_eq!(
            fields.model_configuration.provider.as_deref(),
            Some("magicmtn")
        );
        assert!(!serde_json::to_string(&fields)
            .unwrap()
            .contains("fireworks"));
        fields.validate().unwrap();
    }
}
