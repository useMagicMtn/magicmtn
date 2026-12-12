//! Session operations for single-workspace hosts. Only digests reach storage.
use super::{digest, secret, session_cookie, SESSION_SECONDS};
use http::{HeaderMap, HeaderValue};
use sqlx::{Error, PgConnection, PgPool};
use uuid::Uuid;

pub const COOKIE: &str = "__Host-magicmtn_session";

#[derive(Clone)]
pub struct Credential {
    pub hash: String,
    pub browser: bool,
}

impl Credential {
    pub fn read(headers: &HeaderMap) -> Option<Self> {
        if let Some(token) = super::bearer(headers) {
            return Some(Self {
                hash: digest(token),
                browser: false,
            });
        }
        super::cookie(headers, COOKIE).map(|token| Self {
            hash: digest(&token),
            browser: true,
        })
    }
    pub async fn revoke(&self, pool: &PgPool) -> Result<(), Error> {
        sqlx::query("DELETE FROM sessions WHERE digest=$1")
            .bind(&self.hash)
            .execute(pool)
            .await?;
        Ok(())
    }
}

pub async fn issue(
    conn: &mut PgConnection,
    user: Uuid,
    hash: &str,
    browser: bool,
) -> Result<(), Error> {
    sqlx::query(
        "INSERT INTO sessions(digest,principal,expires_at,browser)
                 VALUES ($1,$2,now()+make_interval(secs=>$3),$4)",
    )
    .bind(hash)
    .bind(user)
    .bind(f64::from(SESSION_SECONDS))
    .bind(browser)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn browser(conn: &mut PgConnection, user: Uuid) -> Result<HeaderValue, Error> {
    let token = secret();
    issue(conn, user, &digest(&token), true).await?;
    Ok(session_cookie(COOKIE, &token, SESSION_SECONDS, true))
}
