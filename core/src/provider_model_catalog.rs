//! Connection-scoped provider catalogs. Package/configuration changes invalidate
//! snapshots; inference requests never perform model discovery.
use crate::{
    provider_connections::{dispatch_store, Binding},
    sandbox_storage::Store,
};
use anyhow::{ensure, Context, Result};
use magicmtn_contracts::models::ModelFields;
use magicmtn_provider_framework::host::Registry;
use magicmtn_sdk::plugin::{
    DiscoveredModel, InferenceDeploymentOperation, InferenceModel, Operation,
    Value as ProviderValue,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    io::{Read, Write},
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};

const MAX_BYTES: usize = 1024 * 1024;
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cached {
    fingerprint: String,
    models: Vec<DiscoveredModel>,
}
type Entry = Arc<tokio::sync::Mutex<Option<Cached>>>;
static ENTRIES: LazyLock<Mutex<HashMap<PathBuf, Entry>>> = LazyLock::new(Default::default);

pub fn validate(models: &[InferenceModel]) -> Result<()> {
    ensure!(models.len() <= 4096, "too many provider models");
    let mut ids = HashSet::new();
    for model in models {
        ensure!(
            !model.id.is_empty()
                && model.id.len() <= 512
                && !model.id.chars().any(char::is_control)
                && ids.insert(&model.id),
            "invalid or duplicate provider model"
        );
        ensure!(
            !model.name.is_empty()
                && model.name.len() <= 512
                && !model.name.chars().any(char::is_control),
            "invalid model name"
        );
        ensure!(
            model.max_tokens > 0 && model.max_tokens <= model.context_window,
            "invalid model limits"
        );
    }
    Ok(())
}

pub async fn models(
    store: &Store,
    registry: &Registry,
    binding: &Binding,
    force: bool,
) -> Result<Vec<DiscoveredModel>> {
    // Admission still runs when the snapshot is cached; credentials are never
    // serialized into the catalog or its fingerprint.
    crate::provider_connections::admit_credential(registry, binding)?;
    let fingerprint = format!("{:x}", Sha256::digest(serde_json::to_vec(binding)?));
    let directory = registry.model_catalog_directory();
    let path = directory
        .as_ref()
        .map(|directory| directory.join(format!("{}.json", binding.connection_id)))
        .unwrap_or_else(|| PathBuf::from(format!("memory/{}", binding.connection_id)));
    let entry = ENTRIES
        .lock()
        .expect("catalog entries")
        .entry(path.clone())
        .or_default()
        .clone();
    let mut cached = entry.lock().await;
    if !force {
        if cached.is_none() && directory.is_some() {
            *cached = (|| -> Result<Cached> {
                let mut bytes = Vec::new();
                std::fs::File::open(&path)?
                    .take(MAX_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)?;
                ensure!(bytes.len() <= MAX_BYTES, "catalog exceeds size limit");
                let saved: Cached = serde_json::from_slice(&bytes)?;
                validate(
                    &saved
                        .models
                        .iter()
                        .map(|entry| entry.model.clone())
                        .collect::<Vec<_>>(),
                )?;
                Ok(saved)
            })()
            .ok();
        }
        if let Some(saved) = cached
            .as_ref()
            .filter(|saved| saved.fingerprint == fingerprint)
        {
            return Ok(saved.models.clone());
        }
    }
    let mut models = if binding.manifest.capabilities.inference_model_discovery {
        let scope = format!("model-catalog:{}", binding.connection_id);
        let result = dispatch_store(
            store,
            registry,
            binding,
            &scope,
            Operation::InferenceModelsList,
            Duration::from_secs(30),
            false,
        )
        .await;
        registry
            .release(&format!(
                "{scope}:{}:{}",
                binding.connection_id, binding.generation
            ))
            .await;
        let ProviderValue::InferenceModels(models) = result? else {
            anyhow::bail!("invalid provider model discovery response")
        };
        models
    } else {
        binding
            .manifest
            .capabilities
            .inference_models
            .iter()
            .cloned()
            .map(|model| DiscoveredModel {
                model,
                deployment_required: binding
                    .manifest
                    .capabilities
                    .inference_deployment_operations
                    .contains(&InferenceDeploymentOperation::Create),
            })
            .collect()
    };
    validate(
        &models
            .iter()
            .map(|entry| entry.model.clone())
            .collect::<Vec<_>>(),
    )?;
    models.sort_by(|a, b| a.model.id.cmp(&b.model.id));
    let replacement = Cached {
        fingerprint,
        models,
    };
    let bytes = serde_json::to_vec(&replacement)?;
    ensure!(bytes.len() <= MAX_BYTES, "catalog exceeds size limit");
    if let Some(directory) = directory {
        std::fs::create_dir_all(&directory)?;
        let temporary = directory.join(format!(".{}.tmp", uuid::Uuid::new_v4()));
        let result = (|| -> Result<()> {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            std::fs::rename(&temporary, &path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        result.context("persisting provider model catalog")?;
    }
    let models = replacement.models.clone();
    *cached = Some(replacement);
    Ok(models)
}

pub fn fields(provider: &str, model: &InferenceModel) -> Result<ModelFields> {
    validate(std::slice::from_ref(model))?;
    let fields: ModelFields = serde_json::from_value(json!({
        "source":provider,"source_model_id":model.id,"display_name":model.name,
        "description":"","task_type":"chat",
        "model_configuration":{"provider":provider,"model":model.id,"version":null,"parameters":{}},
        "connection_ref":format!("connection:self-{provider}"),
        "capabilities":{"completeness":"partial","tasks":["chat"],"tool_calls":true},
        "supported_catalog_id":null,"status":"enabled"
    }))?;
    fields.validate()?;
    Ok(fields)
}

/// Reconcile a configured backend into the durable inventory. Existing record
/// identities and administrative disables survive discovery updates.
pub async fn refresh_postgres(
    pool: &sqlx::PgPool,
    registry: &Registry,
    binding: &Binding,
    force: bool,
) -> Result<()> {
    if !binding.manifest.capabilities.inference_model_discovery
        && binding.manifest.capabilities.inference_models.is_empty()
    {
        return Ok(());
    }
    let entries = models(&pool.clone().into(), registry, binding, force).await?;
    let mut tx = pool.begin().await?;
    let generation: Option<i64> = sqlx::query_scalar("SELECT generation FROM provider_connections WHERE id=$1 AND organization_id=$2 AND status='enabled' FOR UPDATE")
        .bind(binding.connection_id).bind(binding.organization_id).fetch_optional(&mut *tx).await?;
    ensure!(
        generation == Some(binding.generation),
        "connection changed during model discovery"
    );
    let mut ids = Vec::new();
    let mut offerings = Vec::new();
    for entry in entries {
        let mut offering = json!(fields(&binding.pin.name, &entry.model)?);
        offering["catalog_metadata"] = json!(entry);
        ids.push(entry.model.id);
        offerings.push(offering);
    }
    // Preserve user-owned registrations and administrative settings. Metadata
    // updates for automatically discovered rows are one bulk operation.
    sqlx::query(
        "INSERT INTO tenant_models(id,organization_id,source,source_model_id,display_name,description,
             task_type,model_configuration,connection_ref,capabilities,status,catalog_connection_id,catalog_metadata)
         SELECT gen_random_uuid(),$1,source,source_model_id,display_name,description,
             task_type,model_configuration,$3,capabilities,'enabled',$2,catalog_metadata
         FROM jsonb_to_recordset($4) AS offering(source text,source_model_id text,display_name text,
             description text,task_type text,model_configuration jsonb,capabilities jsonb,catalog_metadata jsonb)
         ON CONFLICT (organization_id,(model_configuration->>'provider'),(model_configuration->>'model'),connection_ref)
         DO UPDATE SET catalog_metadata=excluded.catalog_metadata,generation=tenant_models.generation+1,updated_at=now()
         WHERE tenant_models.catalog_connection_id=excluded.catalog_connection_id
           AND tenant_models.catalog_metadata IS DISTINCT FROM excluded.catalog_metadata"
    ).bind(binding.organization_id).bind(binding.connection_id).bind(&binding.connection_ref).bind(json!(offerings))
        .execute(&mut *tx).await?;
    sqlx::query("UPDATE tenant_models SET catalog_available=(source_model_id=ANY($1)),generation=generation+1,updated_at=now() WHERE catalog_connection_id=$2 AND organization_id=$3 AND catalog_available IS DISTINCT FROM (source_model_id=ANY($1))")
        .bind(&ids).bind(binding.connection_id).bind(binding.organization_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

/// Omit unchanged model entries while keeping account/default-image metadata
/// live. The scope is included so identities cannot cross installations/tenants.
pub fn conditional_projection(value: &mut serde_json::Value, expected: Option<&str>) -> Result<()> {
    let revision = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(
            &json!({"scope":value["scope"],"models":value["models"]})
        )?)
    );
    value["models_revision"] = json!(revision);
    if expected == Some(revision.as_str()) {
        value
            .as_object_mut()
            .context("catalog object required")?
            .remove("models");
        value["models_unchanged"] = json!(true);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_contract_rejects_duplicates_and_invalid_limits() {
        let mut model = InferenceModel {
            id: "fixture/alpha".into(),
            name: "Alpha".into(),
            context_window: 8192,
            max_tokens: 2048,
        };
        assert!(fields("fixture", &model).is_ok());
        assert!(validate(&[model.clone(), model.clone()]).is_err());
        model.max_tokens = 16384;
        assert!(validate(&[model]).is_err());
    }
}
