use super::*;
use magicmtn_auth::{hash_password, verify_password};

async fn ticket(
    conn: &mut sqlx::PgConnection,
    origin: &str,
    email: &str,
    role: Role,
    kind: &str,
) -> Web<String> {
    let token = secret();
    sqlx::query("DELETE FROM auth_challenges WHERE kind=$1 AND state->>'email'=$2")
        .bind(kind)
        .bind(email)
        .execute(&mut *conn)
        .await
        .map_err(storage)?;
    sqlx::query("INSERT INTO auth_challenges(kind,expires_at,binding_sha256,state) VALUES($1,now()+interval '15 minutes',$2,$3)")
    .bind(kind).bind(digest(&token)).bind(json!({"email":email,"role":role})).execute(conn).await.map_err(storage)?;
    Ok(format!("{origin}/auth/enroll#{token}"))
}

async fn lock(tx: &mut sqlx::PgConnection) -> Web<()> {
    sqlx::query("SELECT singleton FROM workspace FOR UPDATE")
        .fetch_one(tx)
        .await
        .map_err(storage)?;
    Ok(())
}

pub(super) async fn bootstrap(State(h): State<Host>) -> Web<Json<Value>> {
    let mut tx = h.pool.begin().await.map_err(storage)?;
    lock(&mut tx).await?;
    let empty: bool = sqlx::query_scalar("SELECT NOT EXISTS(SELECT 1 FROM principals)")
        .fetch_one(&mut *tx)
        .await
        .map_err(storage)?;
    let url = if empty && h.provider.is_none() {
        ticket(&mut tx, &h.origin, "", Role::Admin, "setup").await?
    } else {
        format!("{}/auth/login", h.origin)
    };
    tx.commit().await.map_err(storage)?;
    Ok(Json(json!({"url":url})))
}

pub(super) async fn revoke(State(h): State<Host>) -> Web<Json<Value>> {
    let mut tx = h.pool.begin().await.map_err(storage)?;
    sqlx::query("DELETE FROM auth_challenges")
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
    sqlx::query("DELETE FROM sessions WHERE browser")
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
    tx.commit().await.map_err(storage)?;
    Ok(Json(json!({"signed_out":true})))
}

pub(super) fn email(value: &str) -> Web<String> {
    let value = value.trim().to_lowercase();
    if value.len() > 254
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
        || !value
            .split_once('@')
            .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('@'))
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(value)
}

#[derive(Deserialize)]
pub(super) struct Credentials {
    email: String,
    password: String,
    token: Option<String>,
}

pub(super) async fn enroll(State(h): State<Host>, Json(input): Json<Credentials>) -> Web<Response> {
    let address = email(&input.email)?;
    let mut tx = h.pool.begin().await.map_err(storage)?;
    lock(&mut tx).await?;
    let row=sqlx::query("DELETE FROM auth_challenges WHERE binding_sha256=$1 AND kind IN ('setup','invite','reset') AND expires_at>now() RETURNING kind,state")
        .bind(digest(&input.token.ok_or(INVALID)?)).fetch_optional(&mut *tx).await.map_err(storage)?.ok_or(INVALID)?;
    let kind: &str = row.get("kind");
    let state: Value = row.get("state");
    if kind == "setup" {
        let empty: bool = sqlx::query_scalar("SELECT NOT EXISTS(SELECT 1 FROM principals)")
            .fetch_one(&mut *tx)
            .await
            .map_err(storage)?;
        if !empty {
            return Err(DENIED);
        }
    } else if state["email"] != address {
        return Err(DENIED);
    }
    let permit = h
        .hashing
        .clone()
        .try_acquire_owned()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let hash = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        hash_password(&input.password)
    })
    .await
    .map_err(|_| INVALID)?
    .map_err(|_| StatusCode::BAD_REQUEST)?;
    let id: Uuid = if kind == "reset" {
        let id = sqlx::query_scalar(
            "UPDATE principals SET password_hash=$1
             WHERE subject=$2 AND enabled AND NOT service RETURNING id",
        )
        .bind(hash)
        .bind(address)
        .fetch_optional(&mut *tx)
        .await
        .map_err(storage)?
        .ok_or(INVALID)?;
        sqlx::query("DELETE FROM user_passkeys WHERE user_id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        sqlx::query("DELETE FROM auth_challenges WHERE user_id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        sqlx::query("DELETE FROM sessions WHERE principal=$1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        id
    } else {
        sqlx::query_scalar("INSERT INTO principals(subject,email,role,password_hash) VALUES($1,$1,$2,$3) ON CONFLICT DO NOTHING RETURNING id")
        .bind(address).bind(state["role"].as_str().ok_or(INVALID)?).bind(hash).fetch_optional(&mut *tx).await.map_err(storage)?.ok_or(StatusCode::CONFLICT)?
    };
    signed_in(tx, id).await
}

pub(super) async fn password(
    State(h): State<Host>,
    Json(input): Json<Credentials>,
) -> Web<Response> {
    let address = email(&input.email)?;
    let (tx, id) = confirm(&h, address, input.password).await?;
    signed_in(tx, id).await
}

pub(super) async fn rate(h: &Host, address: &str) -> Web<()> {
    // Keep the number of buckets bounded even for arbitrary submitted emails.
    let bucket = digest(address);
    let count:i32=sqlx::query_scalar("INSERT INTO login_attempts VALUES($1,1,now()+interval '1 minute')
        ON CONFLICT(bucket) DO UPDATE SET attempts=CASE WHEN login_attempts.expires_at<=now() THEN 1 ELSE login_attempts.attempts+1 END,
        expires_at=CASE WHEN login_attempts.expires_at<=now() THEN excluded.expires_at ELSE login_attempts.expires_at END RETURNING attempts")
        .bind(&bucket[..4]).fetch_one(&h.pool).await.map_err(storage)?;
    if count > 10 {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    Ok(())
}

pub(super) async fn confirm(
    h: &Host,
    address: String,
    password: String,
) -> Web<(sqlx::Transaction<'static, sqlx::Postgres>, Uuid)> {
    rate(h, &address).await?;
    let permit = h
        .hashing
        .clone()
        .try_acquire_owned()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let row = sqlx::query(
        "SELECT id,password_hash FROM principals WHERE subject=$1 AND enabled AND NOT service",
    )
    .bind(address)
    .fetch_optional(&h.pool)
    .await
    .map_err(storage)?;
    let candidate = row.as_ref().map(|r| r.get::<String, _>("password_hash"));
    let expected = candidate.clone();
    let valid = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if let Some(hash) = candidate {
            verify_password(&password, &hash)
        } else {
            let _ = hash_password(&secret());
            false
        }
    })
    .await
    .map_err(|_| INVALID)?;
    if !valid {
        return Err(INVALID);
    }
    let id: Uuid = row.ok_or(INVALID)?.get("id");
    let mut tx = h.pool.begin().await.map_err(storage)?;
    sqlx::query("SELECT id FROM principals WHERE id=$1 AND enabled AND password_hash=$2 FOR SHARE")
        .bind(id)
        .bind(expected)
        .fetch_optional(&mut *tx)
        .await
        .map_err(storage)?
        .ok_or(INVALID)?;
    Ok((tx, id))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub(super) enum Action {
    List,
    Invite {
        email: String,
        #[serde(default)]
        role: Role,
    },
    Reset {
        email: String,
    },
    Service {
        email: String,
        #[serde(default)]
        role: Role,
    },
    Disable {
        id: Uuid,
    },
    Enable {
        id: Uuid,
    },
    Revoke {
        id: Uuid,
    },
    Role {
        id: Uuid,
        role: Role,
    },
}

async fn revoke_user(conn: &mut sqlx::PgConnection, id: Uuid) -> Web<()> {
    sqlx::query("DELETE FROM sessions WHERE principal=$1")
        .bind(id)
        .execute(&mut *conn)
        .await
        .map_err(storage)?;
    sqlx::query("DELETE FROM auth_challenges WHERE user_id=$1 OR state->>'email'=(SELECT email FROM principals WHERE id=$1)")
        .bind(id).execute(conn).await.map_err(storage)?;
    Ok(())
}

pub(super) async fn manage(
    State(h): State<Host>,
    Extension(user): Extension<User>,
    Json(input): Json<Action>,
) -> Web<Json<Value>> {
    let mut tx = h.pool.begin().await.map_err(storage)?;
    lock(&mut tx).await?;
    // Recheck authorization under the same lock as other administrative changes.
    sqlx::query("SELECT id FROM principals WHERE id=$1 AND enabled AND role='admin' FOR SHARE")
        .bind(user.id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    if h.provider.is_some()
        && matches!(
            input,
            Action::Invite { .. } | Action::Reset { .. } | Action::Role { .. }
        )
    {
        return Err(DENIED);
    }
    let result = match input {
        Action::List => sqlx::query_scalar::<_, Value>(
            "SELECT coalesce(jsonb_agg(to_jsonb(p) ORDER BY email),'[]')
             FROM (SELECT email,id,role,service,enabled FROM principals) p",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(storage)?,
        Action::Invite {
            email: address,
            role,
        } => {
            let address = email(&address)?;
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM principals WHERE subject=$1 AND NOT service)",
            )
            .bind(&address)
            .fetch_one(&mut *tx)
            .await
            .map_err(storage)?;
            if exists {
                return Err(StatusCode::CONFLICT);
            }
            json!({"url":ticket(&mut tx,&h.origin,&address,role,"invite").await?})
        }
        Action::Reset { email: address } => reset(&mut tx, &h.origin, &address).await?,
        Action::Service {
            email: address,
            role,
        } => {
            if role == Role::Admin {
                return Err(DENIED);
            }
            let token = secret();
            let id:Uuid=sqlx::query_scalar(
                "INSERT INTO principals(subject,email,role,service) VALUES($1,$2,$3,true) RETURNING id"
            ).bind(format!("service:{}",Uuid::new_v4())).bind(email(&address)?).bind(role)
             .fetch_one(&mut *tx).await.map_err(storage)?;
            sqlx::query("INSERT INTO sessions VALUES($1,$2,now()+interval '30 days',false)")
                .bind(digest(&token))
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(storage)?;
            json!({"token":token,"id":id})
        }
        Action::Revoke { id } => {
            revoke_user(&mut tx, id).await?;
            json!({"ok":true})
        }
        Action::Role { id, role } => {
            if id == user.id {
                return Err(DENIED);
            }
            sqlx::query("UPDATE principals SET role=$1 WHERE id=$2 AND NOT service")
                .bind(role)
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(storage)?;
            revoke_user(&mut tx, id).await?;
            json!({"ok":true})
        }
        Action::Enable { id } | Action::Disable { id } => {
            if id == user.id {
                return Err(DENIED);
            }
            sqlx::query("UPDATE principals SET enabled=$1 WHERE id=$2")
                .bind(matches!(input, Action::Enable { .. }))
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(storage)?;
            revoke_user(&mut tx, id).await?;
            json!({"ok":true})
        }
    };
    tx.commit().await.map_err(storage)?;
    Ok(Json(result))
}

async fn reset(conn: &mut sqlx::PgConnection, origin: &str, address: &str) -> Web<Value> {
    let address = email(address)?;
    sqlx::query("SELECT id FROM principals WHERE subject=$1 AND enabled AND NOT service")
        .bind(&address)
        .fetch_optional(&mut *conn)
        .await
        .map_err(storage)?
        .ok_or(StatusCode::CONFLICT)?;
    let url = ticket(conn, origin, &address, Role::Viewer, "reset").await?;
    Ok(json!({"url":url}))
}

#[derive(Deserialize)]
pub(super) struct Recovery {
    email: String,
}

pub(super) async fn recover(
    State(h): State<Host>,
    Json(input): Json<Recovery>,
) -> Web<Json<Value>> {
    if h.provider.is_some() {
        return Err(DENIED);
    }
    let mut tx = h.pool.begin().await.map_err(storage)?;
    lock(&mut tx).await?;
    let result = reset(&mut tx, &h.origin, &input.email).await?;
    tx.commit().await.map_err(storage)?;
    Ok(Json(result))
}

pub(super) async fn signed_in(
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
) -> Web<Response> {
    let cookie = sessions::browser(&mut tx, id).await.map_err(storage)?;
    tx.commit().await.map_err(storage)?;
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({}))).into_response())
}
