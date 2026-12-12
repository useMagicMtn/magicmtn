//! CLI authentication uses explicit browser consent and a separate bearer session.
use super::*;
use magicmtn_auth::desktop::{self, Approval};

#[derive(Deserialize)]
pub(super) struct RequestId {
    #[serde(alias = "request")]
    id: Uuid,
}

#[derive(Deserialize)]
struct Poll {
    id: Uuid,
    secret: String,
}

pub(super) fn public() -> Router<Host> {
    Router::new()
        .route("/auth/desktop/start", post(start))
        .route("/auth/desktop/poll", post(poll))
}

pub(super) fn redirect(host: &Host, req: &Request) -> Web<Response> {
    let mut url = reqwest::Url::parse(&host.origin).map_err(|_| DENIED)?;
    url.set_path("/auth/login");
    if let Ok(request) = axum::extract::Query::<RequestId>::try_from_uri(req.uri()) {
        url.query_pairs_mut()
            .append_pair("request", &request.id.to_string());
    }
    Ok(Redirect::to(url.as_str()).into_response())
}

async fn start(State(h): State<Host>) -> Web<Json<Value>> {
    sqlx::query("DELETE FROM auth_challenges WHERE expires_at<=now()")
        .execute(&h.pool)
        .await
        .map_err(storage)?;
    sqlx::query("DELETE FROM sessions WHERE expires_at<=now()")
        .execute(&h.pool)
        .await
        .map_err(storage)?;
    desktop::start(&h.pool, &h.origin)
        .await
        .map(Json)
        .map_err(storage)
}

pub(super) async fn approve(
    State(h): State<Host>,
    Extension(user): Extension<User>,
    Extension(session): Extension<Credential>,
    Json(input): Json<RequestId>,
) -> Web<Json<Value>> {
    let mut tx = h.pool.begin().await.map_err(storage)?;
    // Serialize approval with account disablement and session revocation.
    sqlx::query(
        "SELECT id FROM principals JOIN sessions ON principal=id
                 WHERE enabled AND id=$1 AND digest=$2 AND browser AND expires_at>now() FOR SHARE",
    )
    .bind(user.id)
    .bind(session.hash)
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage)?
    .ok_or(INVALID)?;
    let binding = desktop::claim(&mut tx, input.id, user.id)
        .await
        .map_err(storage)?
        .ok_or(INVALID)?;
    sessions::issue(&mut tx, user.id, &binding, false)
        .await
        .map_err(storage)?;
    tx.commit().await.map_err(storage)?;
    Ok(Json(json!({"approved":true})))
}

async fn poll(State(h): State<Host>, Json(input): Json<Poll>) -> Web<Json<Value>> {
    match desktop::poll(&h.pool, input.id, &input.secret)
        .await
        .map_err(storage)?
    {
        Approval::Invalid => Err(INVALID),
        Approval::Pending => Ok(Json(json!({"approved":false}))),
        Approval::Approved(_) => {
            let mut db = h.pool.acquire().await.map_err(storage)?;
            if !desktop::finish(&mut db, input.id, &input.secret)
                .await
                .map_err(storage)?
            {
                return Err(INVALID);
            }
            Ok(Json(json!({"approved":true})))
        }
    }
}
