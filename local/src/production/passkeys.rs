use super::*;
use axum::http::HeaderMap;
use magicmtn_auth::passkeys::{
    credentials, record_authentication, relying_party, PasskeyAuthentication, PasskeyRegistration,
    PublicKeyCredential, RegisterPublicKeyCredential, Webauthn,
};
use magicmtn_auth::{challenge, cookie};

const FLOW: &str = "__Host-magicmtn_webauthn";

pub(super) fn private() -> Router<Host> {
    Router::new()
        .route("/auth/passkeys/register/start", post(register))
        .route("/auth/passkeys/register/finish", post(save))
        .route("/auth/passkeys/remove", post(remove))
}

pub(super) fn public() -> Router<Host> {
    Router::new()
        .route("/auth/passkeys/login/start", post(login))
        .route("/auth/passkeys/login/finish", post(finish))
}

fn rp(host: &Host) -> Web<Webauthn> {
    relying_party(&reqwest::Url::parse(&host.origin).map_err(|_| DENIED)?).map_err(|_| DENIED)
}

async fn challenge(
    conn: &mut sqlx::PgConnection,
    user: Uuid,
    kind: &str,
    value: Value,
    options: Value,
) -> Web<Response> {
    let token = secret();
    sqlx::query("DELETE FROM auth_challenges WHERE expires_at<=now()")
        .execute(&mut *conn)
        .await
        .map_err(storage)?;
    let id = challenge::issue(conn, Some(user), kind, &digest(&token), value)
        .await
        .map_err(storage)?;
    Ok((
        [(header::SET_COOKIE, session_cookie(FLOW, &token, 300, true))],
        Json(json!({"id":id,"options":options})),
    )
        .into_response())
}

async fn consume(host: &Host, id: Uuid, kind: &str, headers: HeaderMap) -> Web<(Uuid, Value)> {
    let token = cookie(&headers, FLOW).ok_or(INVALID)?;
    let mut conn = host.pool.acquire().await.map_err(storage)?;
    challenge::consume(&mut conn, id, kind, &digest(&token))
        .await
        .map_err(storage)?
        .ok_or(INVALID)
}

#[derive(Deserialize)]
struct Password {
    password: String,
}

async fn register(
    State(h): State<Host>,
    Extension(user): Extension<User>,
    Json(input): Json<Password>,
) -> Web<Response> {
    let keys = credentials(&h.pool, user.id).await.map_err(storage)?;
    let (mut tx, id) = accounts::confirm(&h, user.email.clone(), input.password).await?;
    if user.id != id {
        return Err(DENIED);
    }
    let (options, state) = rp(&h)?
        .start_passkey_registration(
            id,
            &user.email,
            &user.email,
            Some(keys.iter().map(|key| key.cred_id().clone()).collect()),
        )
        .map_err(|_| INVALID)?;
    let response = challenge(&mut tx, id, "register", json!(state), json!(options)).await?;
    tx.commit().await.map_err(storage)?;
    Ok(response)
}

#[derive(Deserialize)]
struct Finish<T> {
    id: Uuid,
    credential: T,
}

async fn save(
    State(h): State<Host>,
    Extension(user): Extension<User>,
    headers: HeaderMap,
    Json(input): Json<Finish<RegisterPublicKeyCredential>>,
) -> Web<Json<Value>> {
    let session = cookie(&headers, SESSION).ok_or(INVALID)?;
    let (id, value) = consume(&h, input.id, "register", headers).await?;
    if id != user.id {
        return Err(DENIED);
    }
    let state: PasskeyRegistration = serde_json::from_value(value).map_err(|_| INVALID)?;
    let key = rp(&h)?
        .finish_passkey_registration(&input.credential, &state)
        .map_err(|_| INVALID)?;
    let mut tx = h.pool.begin().await.map_err(storage)?;
    sqlx::query("SELECT id FROM principals JOIN sessions ON id=principal WHERE enabled AND id=$1 AND browser AND digest=$2 AND expires_at>now() FOR UPDATE")
    .bind(id).bind(digest(&session)).fetch_optional(&mut *tx).await.map_err(storage)?.ok_or(INVALID)?;
    sqlx::query("INSERT INTO user_passkeys(user_id,credential_id,credential) VALUES($1,$2,$3)")
        .bind(id)
        .bind(key.cred_id().as_ref() as &[u8])
        .bind(json!(key))
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
    tx.commit().await.map_err(storage)?;
    Ok(Json(json!({"added":true})))
}

async fn remove(
    State(h): State<Host>,
    Extension(user): Extension<User>,
    Json(input): Json<Password>,
) -> Web<Json<Value>> {
    let (mut tx, id) = accounts::confirm(&h, user.email, input.password).await?;
    if user.id != id {
        return Err(DENIED);
    }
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
    tx.commit().await.map_err(storage)?;
    Ok(Json(json!({"removed":true})))
}

#[derive(Deserialize)]
struct Email {
    email: String,
}

async fn login(State(h): State<Host>, Json(input): Json<Email>) -> Web<Response> {
    let address = accounts::email(&input.email)?;
    accounts::rate(&h, &address).await?;
    let id = sqlx::query_scalar(
        "SELECT id FROM principals WHERE subject=$1 AND enabled AND NOT service",
    )
    .bind(address)
    .fetch_optional(&h.pool)
    .await
    .map_err(storage)?
    .ok_or(INVALID)?;
    let keys = credentials(&h.pool, id).await.map_err(storage)?;
    let (options, state) = rp(&h)?
        .start_passkey_authentication(&keys)
        .map_err(|_| INVALID)?;
    let mut conn = h.pool.acquire().await.map_err(storage)?;
    challenge(&mut conn, id, "authenticate", json!(state), json!(options)).await
}

async fn finish(
    State(h): State<Host>,
    headers: HeaderMap,
    Json(input): Json<Finish<PublicKeyCredential>>,
) -> Web<Response> {
    let (id, value) = consume(&h, input.id, "authenticate", headers).await?;
    let state: PasskeyAuthentication = serde_json::from_value(value).map_err(|_| INVALID)?;
    let result = rp(&h)?
        .finish_passkey_authentication(&input.credential, &state)
        .map_err(|_| INVALID)?;
    let mut tx = h.pool.begin().await.map_err(storage)?;
    sqlx::query("SELECT id FROM principals WHERE id=$1 AND enabled FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(storage)?
        .ok_or(INVALID)?;
    if !record_authentication(&mut tx, id, &result)
        .await
        .map_err(storage)?
    {
        return Err(INVALID);
    }
    accounts::signed_in(tx, id).await
}
