#![cfg(feature = "postgres-tests")]
use axum::http::{header, HeaderMap};
use magicmtn_auth::{
    challenge,
    desktop::{self, Approval},
    digest, secret,
    sessions::{self, Credential},
};
use serde_json::json;
use uuid::Uuid;
#[sqlx::test(migrations = "./auth_migrations")]
async fn approval_is_bound_and_consumed_once(pool: sqlx::PgPool) -> Result<(), sqlx::Error> {
    let mut db = pool.acquire().await?;
    let user:Uuid=sqlx::query_scalar("INSERT INTO principals(subject,email,role) VALUES('test','test@example.org','member') RETURNING id").fetch_one(&mut *db).await?;
    let data = desktop::start(&pool, "https://example.org").await?;
    let id = serde_json::from_value(data["id"].clone()).unwrap();
    let token = data["secret"].as_str().unwrap();
    assert_eq!(
        desktop::poll(&pool, id, &secret()).await?,
        Approval::Invalid
    );
    assert_eq!(desktop::poll(&pool, id, token).await?, Approval::Pending);
    let binding = desktop::claim(&mut db, id, user).await?.unwrap();
    assert_eq!(binding, digest(token));
    assert!(desktop::claim(&mut db, id, user).await?.is_none());
    sessions::issue(&mut db, user, &binding, false).await?;
    let mut tx = pool.begin().await?;
    assert_eq!(
        desktop::poll(&pool, id, token).await?,
        Approval::Approved(user)
    );
    assert!(desktop::finish(&mut tx, id, token).await?);
    tx.rollback().await?;
    assert_eq!(
        desktop::poll(&pool, id, token).await?,
        Approval::Approved(user)
    );
    assert!(desktop::finish(&mut db, id, token).await?);
    assert!(!desktop::finish(&mut db, id, token).await?);
    assert_eq!(desktop::poll(&pool, id, token).await?, Approval::Invalid);
    let mut headers = HeaderMap::new();
    assert!(Credential::read(&headers).is_none());
    headers.insert(header::COOKIE, sessions::browser(&mut db, user).await?);
    let browser = Credential::read(&headers).unwrap();
    assert!(browser.browser);
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {token}").parse().unwrap(),
    );
    let cli = Credential::read(&headers).unwrap();
    assert!(!cli.browser);
    assert_eq!(cli.hash, binding);
    cli.revoke(&pool).await?;
    browser.revoke(&pool).await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 0);
    let challenge = challenge::issue(&mut db, Some(user), "register", &binding, json!({})).await?;
    assert!(challenge::consume(&mut db, challenge, "other", &binding)
        .await?
        .is_none());
    assert!(challenge::consume(&mut db, challenge, "register", &binding)
        .await?
        .is_some());
    Ok(())
}
