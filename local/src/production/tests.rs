use super::*;
use axum::body::{to_bytes, Body};
use tower::ServiceExt;

const ORIGIN: &str = "https://workspace.example";
struct Client {
    app: Router,
    cookie: String,
}

impl Client {
    async fn send(
        &self,
        path: &str,
        data: Option<Value>,
        token: Option<&str>,
    ) -> (StatusCode, Value, String) {
        let mut request = Request::builder()
            .uri(path)
            .header("host", "workspace.example");
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        } else {
            request = request
                .header("cookie", &self.cookie)
                .header("origin", ORIGIN);
        }
        let request = if let Some(data) = data {
            request
                .method("POST")
                .header("content-type", "application/json")
                .body(Body::from(data.to_string()))
        } else {
            request.body(Body::empty())
        }
        .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let cookie = response
            .headers()
            .get("set-cookie")
            .map(|v| {
                let value = v.to_str().unwrap();
                assert!(
                    value.contains("HttpOnly")
                        && value.contains("Secure")
                        && value.contains("SameSite=Lax")
                );
                value.split(';').next().unwrap().to_owned()
            })
            .unwrap_or_default();
        let bytes = to_bytes(response.into_body(), 100000).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            cookie,
        )
    }
    async fn post(&self, path: &str, data: Value) -> Value {
        let (status, body, _) = self.send(path, Some(data), None).await;
        assert_eq!(status, 200, "{path}");
        body
    }
}

fn fragment(link: &Value) -> &str {
    link["url"].as_str().unwrap().split_once('#').unwrap().1
}

#[sqlx::test(migrations = "./auth_migrations")]
async fn workspace_auth(pool: PgPool) {
    sqlx::query("INSERT INTO workspace(installation,origin,authority) VALUES(gen_random_uuid(),$1,'password')").bind(ORIGIN).execute(&pool).await.unwrap();
    let host = Host {
        origin: ORIGIN.into(),
        pool,
        provider: None,
        hashing: Arc::new(tokio::sync::Semaphore::new(2)),
    };
    let api = Router::new().route(
        "/v1/sandboxes",
        get(|| async { "read" }).post(|| async { "create" }),
    );
    let mut client = Client {
        app: host.router(Router::new().route("/", get(|| async { "dashboard" })), api),
        cookie: String::new(),
    };
    let operator = Client {
        app: host.controls(),
        cookie: String::new(),
    };
    assert_eq!(
        client
            .send("/dashboard/login", Some(json!({})), None)
            .await
            .0,
        404
    );
    assert_eq!(client.send("/", None, None).await.0, StatusCode::SEE_OTHER);
    for (authority, origin) in [
        ("wrong.example", ORIGIN),
        ("workspace.example", "https://wrong.example"),
    ] {
        let request = Request::builder()
            .uri("/auth/login")
            .header("host", authority)
            .header("origin", origin)
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            client.app.clone().oneshot(request).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let other_setup = operator.post("/dashboard/login", json!({})).await;
    let setup = operator.post("/dashboard/login", json!({})).await;
    let password = &secret();
    let credentials =
        json!({"email":"owner@example.test","password":password,"token":fragment(&setup)});
    let mut short = credentials.clone();
    short["password"] = json!("short");
    assert_eq!(client.send("/auth/enroll", Some(short), None).await.0, 400);
    let permits = host.hashing.clone().acquire_many_owned(2).await.unwrap();
    assert_eq!(
        client
            .send("/auth/enroll", Some(credentials.clone()), None)
            .await
            .0,
        429
    );
    let limited = json!({"email":"limited@example.test","password":password});
    assert_eq!(
        client
            .send("/auth/login", Some(limited.clone()), None)
            .await
            .0,
        429
    );
    drop(permits);
    sqlx::query("UPDATE login_attempts SET attempts=10")
        .execute(&host.pool)
        .await
        .unwrap();
    assert_eq!(client.send("/auth/login", Some(limited), None).await.0, 429);
    let (status, _, session) = client
        .send("/auth/enroll", Some(credentials.clone()), None)
        .await;
    assert_eq!(status, 200);
    client.cookie = session;
    let second =
        json!({"email":"another@example.test","password":password,"token":fragment(&other_setup)});
    assert_eq!(client.send("/auth/enroll", Some(second), None).await.0, 401);
    #[cfg(feature = "passkeys")]
    passkey_roundtrip(&mut client, password).await;
    assert_eq!(
        client.send("/auth/enroll", Some(credentials), None).await.0,
        401
    );
    assert_eq!(
        operator.post("/dashboard/login", json!({})).await["url"],
        format!("{ORIGIN}/auth/login")
    );
    assert_eq!(
        client.post("/auth/admin", json!({"action":"list"})).await[0]["role"],
        "admin"
    );
    for malformed in [
        json!({"action":"role","role":"member"}),
        json!({"action":"invite","email":"a@example.test","role":"owner"}),
        json!({"action":"service"}),
        json!({"action":"unknown"}),
    ] {
        assert_eq!(
            client.send("/auth/admin", Some(malformed), None).await.0,
            422
        );
    }
    let owner = client.post("/auth/admin", json!({"action":"list"})).await[0]["id"].clone();
    for (action, status) in [
        (json!({"action":"role","id":owner,"role":"member"}), 403),
        (
            json!({"action":"invite","email":"owner@example.test","role":"viewer"}),
            409,
        ),
        (
            json!({"action":"invite","email":"not valid","role":"viewer"}),
            400,
        ),
    ] {
        assert_eq!(
            client.send("/auth/admin", Some(action), None).await.0,
            status
        );
    }
    let invite = client
        .post(
            "/auth/admin",
            json!({"action":"invite","email":"read@example.test","role":"viewer"}),
        )
        .await;
    let enroll = json!({"email":"read@example.test","password":password,"token":fragment(&invite)});
    let mut mismatched = enroll.clone();
    mismatched["email"] = json!("other@example.test");
    assert_eq!(
        client.send("/auth/enroll", Some(mismatched), None).await.0,
        403
    );
    let (status, _, reader) = client.send("/auth/enroll", Some(enroll), None).await;
    assert_eq!(status, 200);
    let viewer = Client {
        app: client.app.clone(),
        cookie: reader,
    };
    assert_eq!(
        viewer
            .send("/auth/admin", Some(json!({"action":"list"})), None)
            .await
            .0,
        403
    );
    assert_eq!(viewer.send("/v1/sandboxes", None, None).await.0, 401);
    let challenge = viewer.post("/auth/desktop/start", json!({})).await;
    let id = challenge["id"].clone();
    let secret = challenge["secret"].as_str().unwrap();
    let poll = json!({"id":id,"secret":secret,"account_only":true});
    assert_eq!(
        viewer.post("/auth/desktop/poll", poll.clone()).await["approved"],
        false
    );
    viewer.post("/auth/desktop/approve", json!({"id":id})).await;
    assert_eq!(
        viewer
            .send("/auth/desktop/approve", Some(json!({"id":id})), None)
            .await
            .0,
        401
    );
    assert_eq!(
        viewer.post("/auth/desktop/poll", poll.clone()).await["approved"],
        true
    );
    assert_eq!(
        viewer.send("/auth/desktop/poll", Some(poll), None).await.0,
        401
    );
    assert_eq!(
        viewer.send("/v1/sandboxes", None, Some(secret)).await.0,
        200
    );
    assert_eq!(
        viewer
            .send("/v1/sandboxes", Some(json!({})), Some(secret))
            .await
            .0,
        403
    );
    assert_eq!(
        viewer
            .send(
                "/auth/desktop/approve",
                Some(json!({"id":id})),
                Some(secret)
            )
            .await
            .0,
        403
    );
    let reset = client
        .post(
            "/auth/admin",
            json!({"action":"reset","email":"read@example.test"}),
        )
        .await;
    viewer.post("/auth/enroll",json!({"email":"read@example.test","token":fragment(&reset),"password":magicmtn_auth::secret()})).await;
    assert_eq!(viewer.send("/auth/me", None, Some(secret)).await.0, 401);
    assert_eq!(viewer.send("/auth/me", None, None).await.0, 401);
    let people = client.post("/auth/admin", json!({"action":"list"})).await;
    let reader_id = &people[1]["id"];
    client
        .post(
            "/auth/admin",
            json!({"action":"role","id":reader_id,"role":"member"}),
        )
        .await;
    let updated = client.post("/auth/admin", json!({"action":"list"})).await;
    assert_eq!(updated[1]["role"], "member");
    assert_eq!(
        client
            .send(
                "/auth/admin",
                Some(json!({"action":"disable","id":people[0]["id"]})),
                None
            )
            .await
            .0,
        403
    );
    assert_eq!(
        client
            .send(
                "/auth/admin",
                Some(json!({"action":"service","email":"bot@example.test","role":"admin"})),
                None
            )
            .await
            .0,
        403
    );
    assert_eq!(
        client
            .send(
                "/auth/login",
                Some(json!({"email":"missing@example.test","password":password})),
                None
            )
            .await
            .0,
        401
    );
    let svc = client
        .post(
            "/auth/admin",
            json!({"action":"service","email":"bot@example.test","role":"member"}),
        )
        .await;
    let token = svc["token"].as_str();
    assert_eq!(
        client
            .send("/auth/admin", Some(json!({"action":"list"})), token)
            .await
            .0,
        403
    );
    assert_eq!(client.send("/v1/sandboxes", None, None).await.0, 401);
    assert_eq!(
        client.send("/v1/sandboxes", Some(json!({})), token).await.0,
        200
    );
    client
        .post("/auth/admin", json!({"action":"revoke","id":svc["id"]}))
        .await;
    assert_eq!(client.send("/v1/sandboxes", None, token).await.0, 401);
    client
        .post("/auth/admin", json!({"action":"disable","id":svc["id"]}))
        .await;
    assert_eq!(client.send("/v1/sandboxes", None, token).await.0, 401);
    client.post("/auth/logout", json!({})).await;
    assert_eq!(client.send("/auth/me", None, None).await.0, 401);
    client
        .post(
            "/auth/login",
            json!({"email":"owner@example.test","password":password}),
        )
        .await;
    host.pool.close().await;
    assert_eq!(
        operator
            .send("/dashboard/login", Some(json!({})), None)
            .await
            .0,
        503
    );
}

#[cfg(feature = "passkeys")]
async fn passkey_roundtrip(client: &mut Client, password: &str) {
    use webauthn_authenticator_rs::{prelude::*, softpasskey::SoftPasskey};
    let mut device = WebauthnAuthenticator::new(SoftPasskey::new(true));
    let url = Url::parse(ORIGIN).unwrap();
    let (status, start, binding) = client
        .send(
            "/auth/passkeys/register/start",
            Some(json!({"password":password})),
            None,
        )
        .await;
    assert_eq!(status, 200);
    let credential = device
        .do_registration(
            url.clone(),
            serde_json::from_value(start["options"].clone()).unwrap(),
        )
        .unwrap();
    let register = Client {
        app: client.app.clone(),
        cookie: format!("{}; {binding}", client.cookie),
    };
    register
        .post(
            "/auth/passkeys/register/finish",
            json!({"credential":credential,"id":start["id"]}),
        )
        .await;
    let (status, start, binding) = client
        .send(
            "/auth/passkeys/login/start",
            Some(json!({"email":"owner@example.test"})),
            None,
        )
        .await;
    assert_eq!(status, 200);
    let credential = device
        .do_authentication(
            url,
            serde_json::from_value(start["options"].clone()).unwrap(),
        )
        .unwrap();
    let body = json!({"credential":credential,"id":start["id"]});
    let path = "/auth/passkeys/login/finish";
    assert_eq!(client.send(path, Some(body.clone()), None).await.0, 401);
    let login = Client {
        app: client.app.clone(),
        cookie: binding,
    };
    let (status, _, session) = login.send(path, Some(body.clone()), None).await;
    assert_eq!(status, 200);
    assert!(session.starts_with(SESSION));
    assert_eq!(login.send(path, Some(body), None).await.0, 401);
    client
        .post("/auth/passkeys/remove", json!({"password":password}))
        .await;
    let revoked = Client {
        app: client.app.clone(),
        cookie: session,
    };
    assert_eq!(revoked.send("/auth/me", None, None).await.0, 401);
    let (status, _, session) = client
        .send(
            "/auth/login",
            Some(json!({"email":"owner@example.test","password":password})),
            None,
        )
        .await;
    assert_eq!(status, 200);
    client.cookie = session;
}

#[sqlx::test(migrations = false)]
async fn postgres_sandbox_installation_reopens_with_the_same_service_token(pool: PgPool) {
    // SQLx allocates an isolated database per test. Keep the test connection's
    // socket, TLS, and port settings when opening the independent auth pool.
    let mut url = reqwest::Url::parse(&std::env::var("DATABASE_URL").unwrap()).unwrap();
    url.set_path(pool.connect_options().get_database().unwrap());
    let directory = tempfile::tempdir().unwrap();
    let url_file = directory.path().join("database-url");
    std::fs::write(&url_file, url.as_str()).unwrap();
    let mut installation = None;
    let token = secret();
    for _ in 0..2 {
        let host_files = tempfile::tempdir().unwrap();
        crate::initialize(&pool).await.unwrap();
        sqlx::query("CREATE SCHEMA IF NOT EXISTS magicmtn_auth")
            .execute(&pool)
            .await
            .unwrap();
        let id = magicmtn_engine::workspace::current(&pool).await.unwrap();
        let settings = Settings {
            origin: ORIGIN.into(),
            database_url_file: url_file.clone(),
            oidc: None,
            postgres_sandboxes: None,
        };
        let host = Host::from_settings(settings, id, true).await.unwrap();
        if let Some(original) = installation {
            assert_eq!(id, original);
        } else {
            installation = Some(id);
            sqlx::query("WITH member AS (INSERT INTO principals(subject,email,role,service) VALUES ('service:test','service@example.test','member',true) RETURNING id) INSERT INTO sessions(digest,principal,expires_at,browser) SELECT $1,id,now()+interval '1 day',false FROM member")
                .bind(digest(&token)).execute(&host.pool).await.unwrap();
        }
        let registry = super::super::Registry::new(host_files.path().to_owned()).unwrap();
        let api = magicmtn_engine::sandboxes::router(
            crate::ServiceState {
                store: pool.clone().into(),
                registry,
            },
            Arc::new(WorkspacePolicy(
                crate::LocalPolicy { ttl_seconds: 60 },
                None,
            )),
        );
        let client = Client {
            app: host.router(Router::new(), api),
            cookie: String::new(),
        };
        assert_eq!(
            client.send("/v1/sandboxes", None, Some(&token)).await.0,
            StatusCode::OK
        );
    }
}

#[tokio::test]
async fn reject_invalid_authentication_settings_before_opening_the_database() {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), "origin = ").unwrap();
    assert!(Settings::load(file.path()).is_err());
    for origin in [
        "http://workspace.example",
        "https://workspace.example/",
        "https://workspace.example/path",
    ] {
        let settings = Settings {
            origin: origin.into(),
            postgres_sandboxes: None,
            database_url_file: file.path().into(),
            oidc: None,
        };
        let error = Host::from_settings(settings, Uuid::new_v4(), false)
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("exact public HTTPS origin"));
    }
}
