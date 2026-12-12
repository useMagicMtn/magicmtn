//! Hosts enforce account policy and issue the session in the transaction
//! that claims the challenge. Only the initiating client knows the secret.
use super::{challenge, digest, secret};
use serde_json::{json, Value};
use sqlx::{Error, PgConnection, PgPool};
use uuid::Uuid;

pub async fn start(pool: &PgPool, origin: &str) -> Result<Value, Error> {
    let token = secret();
    let id = challenge::issue(
        &mut *pool.acquire().await?,
        None,
        "desktop",
        &digest(&token),
        json!({}),
    )
    .await?;
    Ok(json!({"id":id,"secret":token,"url":format!("{origin}/auth/desktop?request={id}")}))
}

pub async fn claim(conn: &mut PgConnection, id: Uuid, user: Uuid) -> Result<Option<String>, Error> {
    sqlx::query_scalar(
        "UPDATE auth_challenges SET user_id=$2,state=jsonb_build_object('approved',true)
         WHERE id=$1 AND kind='desktop' AND expires_at>now() AND user_id IS NULL
         RETURNING binding_sha256",
    )
    .bind(id)
    .bind(user)
    .fetch_optional(conn)
    .await
}

#[derive(Debug, PartialEq)]
pub enum Approval {
    Invalid,
    Pending,
    Approved(Uuid),
}

/// Poll without taking account locks. Call finish after the host checks access.
pub async fn poll(pool: &PgPool, id: Uuid, token: &str) -> Result<Approval, Error> {
    let hash = digest(token);
    let owner: Option<Option<Uuid>> = sqlx::query_scalar(
        "SELECT user_id FROM auth_challenges WHERE id=$1 AND kind='desktop'
         AND expires_at>now() AND binding_sha256=$2",
    )
    .bind(id)
    .bind(&hash)
    .fetch_optional(pool)
    .await?;
    Ok(match owner {
        None => Approval::Invalid,
        Some(None) => Approval::Pending,
        Some(Some(user)) => Approval::Approved(user),
    })
}

/// Only one poller can consume a successful approval.
pub async fn finish(conn: &mut PgConnection, id: Uuid, token: &str) -> Result<bool, Error> {
    Ok(challenge::consume(conn, id, "desktop", &digest(token))
        .await?
        .is_some())
}
