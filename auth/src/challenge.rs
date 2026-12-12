//! Bound challenges are single-use. Hosts decide which account locks to take.
use serde_json::Value;
use sqlx::{Error, PgConnection};
use uuid::Uuid;

pub async fn issue(
    conn: &mut PgConnection,
    user: Option<Uuid>,
    kind: &str,
    binding: &str,
    state: Value,
) -> Result<Uuid, Error> {
    sqlx::query_scalar(
        "INSERT INTO auth_challenges(user_id,expires_at,kind,binding_sha256,state)
         VALUES($1,now()+interval '5 minutes',$2,$3,$4) RETURNING id",
    )
    .bind(user)
    .bind(kind)
    .bind(binding)
    .bind(state)
    .fetch_one(conn)
    .await
}

pub async fn consume(
    conn: &mut PgConnection,
    id: Uuid,
    kind: &str,
    binding: &str,
) -> Result<Option<(Uuid, Value)>, Error> {
    sqlx::query_as(
        "DELETE FROM auth_challenges WHERE id=$1 AND kind=$2 AND binding_sha256=$3
         AND user_id IS NOT NULL AND expires_at>now() RETURNING user_id,state",
    )
    .bind(id)
    .bind(kind)
    .bind(binding)
    .fetch_optional(conn)
    .await
}
