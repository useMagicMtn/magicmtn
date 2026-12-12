use super::*;
use axum::extract::Query;
use magicmtn_auth::{challenge, cookie};
use openidconnect::{
    core::*, AdditionalClaims, AuthorizationCode, Client, ClientId, ClientSecret, CsrfToken,
    EmptyExtraTokenFields, EndpointMaybeSet, EndpointNotSet, EndpointSet, IdTokenFields, IssuerUrl,
    Nonce, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, Scope, StandardErrorResponse,
    StandardTokenResponse, TokenResponse,
};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Clone, Debug, Deserialize, serde::Serialize)]
struct Groups {
    #[serde(default)]
    groups: Vec<String>,
}
impl AdditionalClaims for Groups {}

// CoreClient fixes additional claims to EmptyAdditionalClaims.
type Fields = IdTokenFields<
    Groups,
    EmptyExtraTokenFields,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJwsSigningAlgorithm,
>;
type WorkspaceClient = Client<
    Groups,
    CoreAuthDisplay,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJsonWebKey,
    CoreAuthPrompt,
    StandardErrorResponse<CoreErrorResponseType>,
    StandardTokenResponse<Fields, CoreTokenType>,
    CoreTokenIntrospectionResponse,
    CoreRevocableToken,
    CoreRevocationErrorResponse,
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    pub issuer: String,
    pub client_id: String,
    client_secret_file: PathBuf,
    ca_certificate_file: Option<PathBuf>,
    groups: BTreeMap<String, Role>,
    #[serde(default)]
    scopes: Vec<String>,
}

pub(super) struct Provider {
    client: WorkspaceClient,
    http: reqwest::Client,
    settings: Settings,
}

impl Provider {
    pub async fn discover(settings: Settings, origin: &str) -> Result<Self> {
        ensure!(
            settings.groups.values().any(|v| *v == Role::Admin),
            "map OIDC groups to workspace roles including an admin"
        );
        let issuer = IssuerUrl::new(settings.issuer.clone())?;
        ensure!(issuer.url().scheme() == "https", "OIDC requires HTTPS");
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(10));
        if let Some(path) = &settings.ca_certificate_file {
            builder = builder
                .add_root_certificate(reqwest::Certificate::from_pem(&std::fs::read(path)?)?);
        }
        let http = builder.build()?;
        let metadata = CoreProviderMetadata::discover_async(issuer, &http).await?;
        ensure!(
            metadata.authorization_endpoint().url().scheme() == "https"
                && metadata
                    .token_endpoint()
                    .is_some_and(|e| e.url().scheme() == "https")
                && metadata.jwks_uri().url().scheme() == "https",
            "OIDC endpoints require HTTPS"
        );
        let secret = std::fs::read_to_string(&settings.client_secret_file)?;
        ensure!(!secret.trim().is_empty(), "missing client secret");
        let client = WorkspaceClient::from_provider_metadata(
            metadata,
            ClientId::new(settings.client_id.clone()),
            Some(ClientSecret::new(secret.trim().to_owned())),
        )
        .set_redirect_uri(RedirectUrl::new(format!("{origin}/auth/callback"))?);
        Ok(Self {
            client,
            http,
            settings,
        })
    }
}

const FLOW: &str = "__Host-magicmtn_flow";

#[derive(Deserialize)]
pub(super) struct Destination {
    request: Option<Uuid>,
}
pub(super) async fn start(State(h): State<Host>, Query(dest): Query<Destination>) -> Web<Response> {
    let p = h.provider.as_ref().ok_or(DENIED)?;
    let client = &p.client;
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let mut auth = client
        .authorize_url(
            CoreAuthenticationFlow::AuthorizationCode,
            CsrfToken::new_random,
            Nonce::new_random,
        )
        .add_scope(Scope::new("email".into()))
        .set_pkce_challenge(challenge);
    for scope in &p.settings.scopes {
        auth = auth.add_scope(Scope::new(scope.clone()));
    }
    let (url, state, nonce) = auth.url();
    let browser = secret();
    let binding = digest(&format!("{}:{browser}", state.secret()));
    sqlx::query("DELETE FROM auth_challenges WHERE expires_at<=now()")
        .execute(&h.pool)
        .await
        .map_err(storage)?;
    let mut conn = h.pool.acquire().await.map_err(storage)?;
    challenge::issue(
        &mut conn,
        None,
        "oidc",
        &binding,
        json!({"nonce":nonce.secret(),"pkce":verifier.secret(),"request":dest.request}),
    )
    .await
    .map_err(storage)?;
    Ok((
        [(
            header::SET_COOKIE,
            session_cookie(FLOW, &browser, 300, true),
        )],
        Redirect::to(url.as_str()),
    )
        .into_response())
}

#[derive(Deserialize)]
pub(super) struct Callback {
    code: String,
    state: String,
}
pub(super) async fn callback(
    State(h): State<Host>,
    headers: axum::http::HeaderMap,
    Query(q): Query<Callback>,
) -> Web<Response> {
    let p = h.provider.as_ref().ok_or(DENIED)?;
    let browser = cookie(&headers, FLOW).ok_or(INVALID)?;
    let state:Value=sqlx::query_scalar("DELETE FROM auth_challenges WHERE kind='oidc' AND binding_sha256=$1 AND expires_at>now() RETURNING state").bind(digest(&format!("{}:{browser}",q.state))).fetch_optional(&h.pool).await.map_err(storage)?.ok_or(INVALID)?;
    let client = &p.client;
    let tokens = client
        .exchange_code(AuthorizationCode::new(q.code))
        .map_err(|_| INVALID)?
        .set_pkce_verifier(PkceCodeVerifier::new(
            state["pkce"].as_str().ok_or(INVALID)?.into(),
        ))
        .request_async(&p.http)
        .await
        .map_err(|_| INVALID)?;
    let token = tokens.id_token().ok_or(INVALID)?;
    let nonce = Nonce::new(state["nonce"].as_str().ok_or(INVALID)?.into());
    let claims = token
        .claims(&client.id_token_verifier(), &nonce)
        .map_err(|_| INVALID)?;
    if claims.email_verified() != Some(true)
        || claims.audiences().len() != 1
        || claims
            .authorized_party()
            .is_some_and(|id| id.as_str() != p.settings.client_id)
    {
        return Err(DENIED);
    }
    let address = claims.email().ok_or(DENIED)?.as_str();
    let role = role(&p.settings.groups, &claims.additional_claims().groups);
    let subject = format!("oidc:{}", claims.subject().as_str());
    let Some(role) = role else {
        sqlx::query(
            "DELETE FROM sessions WHERE principal=(SELECT id FROM principals WHERE subject=$1)",
        )
        .bind(subject)
        .execute(&h.pool)
        .await
        .map_err(storage)?;
        return Err(DENIED);
    };
    let mut tx = h.pool.begin().await.map_err(storage)?;
    let id=sqlx::query_scalar("INSERT INTO principals(subject,email,role) VALUES($1,$2,$3) ON CONFLICT(subject) DO UPDATE SET email=excluded.email,role=excluded.role WHERE principals.enabled RETURNING id")
        .bind(subject).bind(address).bind(role).fetch_optional(&mut *tx).await.map_err(storage)?.ok_or(DENIED)?;
    let session = sessions::browser(&mut tx, id).await.map_err(storage)?;
    tx.commit().await.map_err(storage)?;
    let dest = state["request"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .map(|id| format!("/auth/desktop?request={id}"))
        .unwrap_or_else(|| "/".into());
    let mut response = Redirect::to(&dest).into_response();
    response.headers_mut().append(header::SET_COOKIE, session);
    response
        .headers_mut()
        .append(header::SET_COOKIE, session_cookie(FLOW, "", 0, true));
    Ok(response)
}

fn role(groups: &BTreeMap<String, Role>, assigned: &[String]) -> Option<Role> {
    assigned
        .iter()
        .filter_map(|name| groups.get(name))
        .copied()
        .min()
}

#[test]
fn mapped_groups_only() {
    let map = BTreeMap::from([("ops".into(), Role::Admin), ("read".into(), Role::Viewer)]);
    assert_eq!(
        role(&map, &["read".into(), "ops".into()]),
        Some(Role::Admin)
    );
    assert_eq!(role(&map, &["admin".into()]), None);
    assert_eq!(role(&map, &[]), None);
}
