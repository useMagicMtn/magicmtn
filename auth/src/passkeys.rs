//! Both hosts lock the active account before updating a verified passkey.
use serde_json::Value;
use sqlx::PgConnection;
pub use webauthn_rs::prelude::*;

pub fn relying_party(url: &Url) -> anyhow::Result<Webauthn> {
    let host = url
        .host_str()
        .ok_or_else(|| anyhow::anyhow!("auth hostname required"))?;
    Ok(WebauthnBuilder::new(host, url)?
        .rp_name("MagicMtn")
        .build()?)
}

pub async fn credentials(pool: &sqlx::PgPool, user: Uuid) -> Result<Vec<Passkey>, sqlx::Error> {
    let keys: Vec<sqlx::types::Json<Passkey>> =
        sqlx::query_scalar("SELECT credential FROM user_passkeys WHERE user_id=$1")
            .bind(user)
            .fetch_all(pool)
            .await?;
    Ok(keys.into_iter().map(|key| key.0).collect())
}

/// Synced passkeys may report zero counters. Reject only nonzero regressions.
pub async fn record_authentication(
    conn: &mut PgConnection,
    user: Uuid,
    result: &AuthenticationResult,
) -> Result<bool, sqlx::Error> {
    let id = result.cred_id().as_ref() as &[u8];
    let key: Option<sqlx::types::Json<Passkey>> = sqlx::query_scalar(
        "SELECT credential FROM user_passkeys WHERE user_id=$1 AND credential_id=$2 FOR UPDATE",
    )
    .bind(user)
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(sqlx::types::Json(mut key)) = key else {
        return Ok(false);
    };
    let serialized: Value =
        serde_json::to_value(&key).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
    let Some(counter) = serialized["cred"]["counter"].as_u64() else {
        return Ok(false);
    };
    if (counter > 0 || result.counter() > 0) && u64::from(result.counter()) <= counter {
        return Ok(false);
    }
    key.update_credential(result);
    sqlx::query("UPDATE user_passkeys SET credential=$3,last_used_at=now() WHERE user_id=$1 AND credential_id=$2")
        .bind(user).bind(id).bind(sqlx::types::Json(key)).execute(conn).await?;
    Ok(true)
}
