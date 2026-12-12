//! Browser approval for a CLI session. Hosts enforce account policy and
//! issue the session in the same transaction that claims the challenge.
use super::{digest, secret};
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

pub async fn start(pool: &PgPool, origin: &str) -> Result<Value, sqlx::Error> {
    let token = secret();
    let id:Uuid=sqlx::query_scalar("INSERT INTO auth_challenges(expires_at,kind,binding_sha256,state) VALUES(now()+interval '5 minutes','desktop',$1,'{}') RETURNING id").bind(digest(&token)).fetch_one(pool).await?;
    Ok(json!({"id":id,"secret":token,"url":format!("{}/auth/desktop?request={id}",origin)}))
}

pub async fn claim(
    conn: &mut PgConnection,
    id: Uuid,
    user: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("UPDATE auth_challenges SET user_id=$2,state=jsonb_build_object('approved',true) WHERE id=$1 AND kind='desktop' AND expires_at>now() AND user_id IS NULL RETURNING binding_sha256").bind(id).bind(user).fetch_optional(conn).await
}
