#![cfg(feature = "postgres-tests")]

use axum::async_trait;
use magicmtn_engine::{
    credential_vault::{
        CredentialScope, CredentialVault, DataKey, DataKeyProvider, EncryptionContext,
        PostgresKmsVault, Result, SecretBytes, VaultError, MAX_SECRET_BYTES,
    },
    provider_credentials::{CredentialSource, VaultSource},
};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

// Keep the managed key service in memory. The vault still seals and opens each entry.
struct TestKeys;

#[async_trait]
impl DataKeyProvider for TestKeys {
    async fn generate(&self, context: &EncryptionContext) -> Result<DataKey> {
        Ok(DataKey {
            key_id: "fixture".into(),
            encrypted: context.values()["version"].as_bytes().to_vec(),
            plaintext: SecretBytes::new(vec![7; 32]),
        })
    }

    async fn decrypt(
        &self,
        context: &EncryptionContext,
        key_id: &str,
        encrypted: &[u8],
    ) -> Result<SecretBytes> {
        assert_eq!(key_id, "fixture");
        assert_eq!(encrypted, context.values()["version"].as_bytes());
        Ok(SecretBytes::new(vec![7; 32]))
    }
}

#[sqlx::test(migrations = false)]
async fn rotation_checks_scope_and_version_and_destruction_retires_the_id(
    pool: PgPool,
) -> anyhow::Result<()> {
    let vault = PostgresKmsVault::new(pool.clone(), Arc::new(TestKeys));
    assert_eq!(vault.check_health().await, Err(VaultError::Unavailable));
    sqlx::query("CREATE TABLE credential_vault_entries (
        id uuid PRIMARY KEY, organization_id uuid NOT NULL, owner_user_id uuid, connection_id uuid NOT NULL,
        purpose text NOT NULL, backend text DEFAULT 'postgres-kms-v1', version bigint NOT NULL,
        created_at timestamptz DEFAULT now(), updated_at timestamptz DEFAULT now(), destroyed_at timestamptz,
        key_id text, encrypted_data_key bytea, nonce bytea, ciphertext bytea
    )").execute(&pool).await?;
    vault.check_health().await?;
    let id = Uuid::new_v4();
    let scope = CredentialScope {
        organization_id: Uuid::new_v4(),
        owner_user_id: Some(Uuid::new_v4()),
        connection_id: Uuid::new_v4(),
        purpose: "provider.access".into(),
    };
    let first = SecretBytes::new(br#"{"value":"first"}"#.to_vec());
    for size in [0, MAX_SECRET_BYTES + 1] {
        assert_eq!(
            vault
                .create(&scope, id, &SecretBytes::new(vec![0; size]))
                .await,
            Err(VaultError::InvalidInput)
        );
    }
    assert_eq!(
        vault.metadata(&scope, Uuid::nil()).await,
        Err(VaultError::InvalidInput)
    );
    let created = vault.create(&scope, id, &first).await?;
    assert_eq!(created, vault.metadata(&scope, id).await?);
    assert_eq!(
        vault.read(&scope, id).await?.secret.expose_secret(),
        first.expose_secret()
    );
    for other in [
        CredentialScope {
            owner_user_id: None,
            ..scope.clone()
        },
        CredentialScope {
            organization_id: Uuid::new_v4(),
            ..scope.clone()
        },
        CredentialScope {
            connection_id: Uuid::new_v4(),
            ..scope.clone()
        },
        CredentialScope {
            purpose: "other".into(),
            ..scope.clone()
        },
    ] {
        assert_eq!(
            vault.read(&other, id).await.unwrap_err(),
            VaultError::NotFound
        );
    }

    let replacement = SecretBytes::new(br#"{"value":"second"}"#.to_vec());
    let rotated = vault.replace(&scope, id, 1, &replacement).await?;
    assert_eq!(rotated.version, 2);
    assert_eq!(rotated.created_at, created.created_at);
    assert_eq!(
        vault.replace(&scope, id, 1, &first).await,
        Err(VaultError::Conflict)
    );
    assert_eq!(
        vault.destroy(&scope, id, 1).await,
        Err(VaultError::Conflict)
    );
    let bundle = VaultSource {
        vault: &vault,
        scope: scope.clone(),
        id,
    }
    .load()
    .await?;
    assert_eq!(bundle.version, "2");
    assert_eq!(bundle.values.0["value"], "second");

    sqlx::query("UPDATE credential_vault_entries SET ciphertext = decode('00','hex') WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await?;
    assert_eq!(
        vault.read(&scope, id).await.unwrap_err(),
        VaultError::Integrity
    );
    vault.destroy(&scope, id, 2).await?;
    assert_eq!(vault.metadata(&scope, id).await, Err(VaultError::NotFound));
    assert_eq!(
        vault.create(&scope, id, &first).await,
        Err(VaultError::Conflict)
    );
    assert!(sqlx::query_scalar::<_, bool>("SELECT ciphertext IS NULL AND encrypted_data_key IS NULL AND nonce IS NULL FROM credential_vault_entries WHERE id=$1").bind(id).fetch_one(&pool).await?);
    Ok(())
}
