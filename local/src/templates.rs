use anyhow::Result;
use axum::{
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    response::{Html, IntoResponse, Response},
    routing::{get, put},
    Json, Router,
};
use magicmtn_engine::{
    provider_connections::{dispatch_store, Binding},
    sandbox_storage::{sqlite::Database, Store},
    sandboxes::execution_sandbox,
    workspace_template::{arguments, Repositories, Specification, CLONE},
};
use magicmtn_provider_framework::host::Registry;
use magicmtn_sdk::plugin::{Operation, Value as ProviderValue};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

pub fn router(db: Database) -> Router {
    Router::new()
        .route("/templates", get(page))
        .route(
            "/api/templates/default",
            put(save).layer(DefaultBodyLimit::max(32 * 1024)),
        )
        .with_state(db)
}

async fn page(State(db): State<Database>) -> Result<Html<String>, StatusCode> {
    let (description, sqlx::types::Json(github), sqlx::types::Json(network)): (
        String,
        sqlx::types::Json<Vec<String>>,
        sqlx::types::Json<_>,
    ) = sqlx::query_as(
        "SELECT description, github_repos, network FROM workspace_template WHERE singleton=1",
    )
    .fetch_one(&db.pool)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let template = Specification {
        name: "default".into(),
        description,
        network,
        repos: Repositories { github },
    };
    magicmtn_web_ui::html(magicmtn_web_ui::TemplatesPage {
        source: template
            .source()
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    toml: String,
}

async fn save(
    State(db): State<Database>,
    axum::Extension(catalog): axum::Extension<
        magicmtn_engine::sandboxes::network::PackageRegistries,
    >,
    Json(body): Json<Save>,
) -> Response {
    let spec = match Specification::parse(&body.toml) {
        Ok(spec) => spec,
        Err(error) => return (StatusCode::UNPROCESSABLE_ENTITY, error).into_response(),
    };
    if let Err(error) = catalog.destinations(&spec.network) {
        return (StatusCode::UNPROCESSABLE_ENTITY, error).into_response();
    }
    let Ok(source) = spec.source() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    match sqlx::query(
        "UPDATE workspace_template SET description=?, github_repos=?, network=? WHERE singleton=1",
    )
    .bind(spec.description)
    .bind(sqlx::types::Json(spec.repos.github))
    .bind(sqlx::types::Json(spec.network))
    .execute(&db.pool)
    .await
    {
        Ok(_) => Json(json!({"toml":source})).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub async fn run(db: Database, registry: Registry) {
    loop {
        match apply_one(&db, &registry).await {
            Ok(true) => continue,
            Ok(false) => (),
            Err(error) => eprintln!("Could not apply workspace template: {error}"),
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn apply_one(db: &Database, registry: &Registry) -> Result<bool> {
    // Claim before dispatch. Never replay a clone after an uncertain result.
    let pending: Option<(String, sqlx::types::Json<Vec<String>>)> = sqlx::query_as(
        "UPDATE template_applications SET claimed=1 WHERE sandbox_id=(
            SELECT a.sandbox_id FROM template_applications a JOIN sandboxes s ON s.id=a.sandbox_id
            WHERE a.claimed=0 AND s.status='running' AND (s.expires_at IS NULL OR unixepoch(s.expires_at)>unixepoch())
            ORDER BY a.rowid LIMIT 1
        ) RETURNING sandbox_id, github_repos"
    ).fetch_optional(&db.pool).await?;
    let Some((id, sqlx::types::Json(repos))) = pending else {
        return Ok(false);
    };
    let Some(record) = db.get(id.parse()?).await? else {
        return Ok(true);
    };
    let sandbox =
        execution_sandbox(&record).map_err(|_| anyhow::anyhow!("invalid computer record"))?;
    let binding: Binding =
        serde_json::from_value(record["metadata"]["_magicmtn_connection"].clone())?;
    let scope = format!("sandbox-template:{id}");
    let config: Value = json!({"repos": repos, "origin":"https://github.com", "source":CLONE});
    let op = Operation::SandboxExecBounded {
        sandbox,
        command: "python3".into(),
        args: arguments(&config)?,
        timeout_ms: 10000,
        max_output_bytes: 4096,
    };
    let result = dispatch_store(
        &Store::Sqlite(db.clone()),
        registry,
        &binding,
        &scope,
        op,
        Duration::from_secs(30),
        false,
    )
    .await;
    registry.release(&scope).await;
    anyhow::ensure!(
        matches!(result?, ProviderValue::Exec(output) if output.exit_code==Some(0) && !output.timed_out),
        "workspace template launcher failed for {id}"
    );
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;
    use uuid::Uuid;

    #[tokio::test]
    async fn template_is_claimed_once_even_when_the_launcher_fails() -> Result<()> {
        let root = tempfile::tempdir()?;
        let db = Database::open(&root.path().join("db")).await?;
        let registry = Registry::from_releases(vec![])?;
        let app = router(db.clone()).layer(axum::Extension(
            magicmtn_engine::sandboxes::network::PackageRegistries::default(),
        ));
        for source in [
            "name='default'\n[repos]\ngithub=['invalid']",
            "name='default'\n[network]\ninternet='restricted'\npackages=['unconfigured']",
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::put("/api/templates/default")
                        .header("content-type", "application/json")
                        .body(Body::from(json!({"toml":source}).to_string()))?,
                )
                .await?;
            assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        }
        assert!(arguments(&json!({"repos":["x".repeat(60000)]})).is_err());
        sqlx::query("UPDATE workspace_template SET github_repos='[\"example/project\"]'")
            .execute(&db.pool)
            .await?;
        let id = Uuid::new_v4();
        let binding = json!({"connection_id":Uuid::new_v4(),"organization_id":db.id,"generation":1,"connection_ref":"connection:missing",
            "pin":{"name":"fixture","version":"1.0.0","sha256":"a".repeat(64)},"configuration":{},"credential_mode":"managed",
            "manifest":{"manifest_version":1,"provider_version":"1.0.0","capabilities":{"sandbox_operations":["exec_bounded"],"inference_tasks":[],"editable_surfaces":[],"observe":false,"evaluate":false,"deploy":false}}});
        let record = json!({"id":id,"status":"running","provider_id":"guest","metadata":{"_magicmtn_connection":binding}});
        sqlx::query("INSERT INTO sandboxes(id,record) VALUES(?,?)")
            .bind(id.to_string())
            .bind(record)
            .execute(&db.pool)
            .await?;
        sqlx::query("UPDATE workspace_template SET github_repos='[]'")
            .execute(&db.pool)
            .await?;
        let error = apply_one(&db, &registry).await.unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<sqlx::Error>(),
                Some(sqlx::Error::RowNotFound)
            ),
            "{error}"
        );
        assert!(!apply_one(&db, &registry).await?);
        let snapshot: Value =
            sqlx::query_scalar("SELECT github_repos FROM template_applications WHERE claimed=1")
                .fetch_one(&db.pool)
                .await?;
        assert_eq!(snapshot, json!(["example/project"]));
        Ok(())
    }
}
