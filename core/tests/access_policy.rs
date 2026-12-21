use axum::http::HeaderMap;
use magicmtn_engine::{
    auth::{AuthPolicy, Principal},
    contracts::CapabilityScope,
    provider_credentials::{managed_reference, parse_bundle, MAX_BUNDLE_BYTES},
    registry_scope::{OrganizationScope, ORGANIZATION},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[test]
fn recheck_bearer_and_resource_grants_after_policy_reload() -> anyhow::Result<()> {
    let file = tempfile::NamedTempFile::new()?;
    let token = Uuid::new_v4().to_string();
    let (harness, compute, model) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let mut profile = CapabilityScope {
        principal_ref: "worker".into(),
        profile_id: "shell".into(),
        completeness: "complete".into(),
        allowed_tools: vec!["read".into()],
        resource_scope_refs: vec!["workspace".into()],
    };
    let mut principal = Principal {
        principal_ref: "worker".into(),
        token_sha256: hex::encode(Sha256::digest(&token)),
        actions: vec![
            "chat_run".into(),
            "model_use".into(),
            "compute_use".into(),
            format!("compute_use:{compute}"),
            "compute_binding:local".into(),
            "images_read".into(),
        ],
        harness_ids: vec![harness],
        model_ids: vec![model],
        profiles: vec![profile.clone()],
        capture_principals: vec![],
    };
    let write = |principals: &[Principal]| {
        std::fs::write(
            file.path(),
            json!({"contract_version":1,"principals":principals}).to_string(),
        )
    };
    write(&[principal.clone(), principal.clone()])?;
    let policy = AuthPolicy::new(file.path())?;
    let mut headers = HeaderMap::new();
    for value in ["Basic abc", "Bearer short", &format!("Bearer {token}")] {
        headers.insert("authorization", value.parse()?);
        assert!(policy.authenticate(&headers).is_err());
    }
    write(std::slice::from_ref(&principal))?;
    let user = policy.authenticate(&headers)?;
    user.require_inventory("images_read")?;
    assert!(policy.has_compute_runner(harness, compute, "local")?);
    assert!(!policy.has_compute_runner(harness, compute, "other")?);
    assert!(policy.permits_model_ref("worker", model)?);
    assert!(policy.permits_profile_ref("worker", &profile)?);
    profile.allowed_tools.push("write".into());
    assert!(!policy.permits_profile_ref("worker", &profile)?);

    principal.token_sha256.clear();
    principal.actions.clear();
    write(&[principal])?;
    assert!(policy.authenticate(&headers).is_err());
    assert!(!policy.permits_model_ref("worker", model)?);
    assert!(!policy.has_compute_runner(harness, compute, "local")?);
    write(&[Principal::local()])?;
    assert!(AuthPolicy::new(file.path()).is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        write(&[])?;
        std::fs::set_permissions(file.path(), std::fs::Permissions::from_mode(0o644))?;
        assert!(AuthPolicy::new(file.path()).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn workspace_actor_is_scoped_to_the_current_request() -> anyhow::Result<()> {
    let policy = AuthPolicy::local();
    let scope = OrganizationScope {
        organization_id: Uuid::new_v4(),
        user_id: Uuid::new_v4(),
    };
    let actor = ORGANIZATION
        .scope(scope, async { policy.authenticate(&HeaderMap::new()) })
        .await?;
    assert_eq!(
        actor.principal_ref,
        format!(
            "organization:{}:account:{}:local:magicmtn",
            scope.organization_id, scope.user_id
        )
    );
    assert_eq!(
        policy.authenticate(&HeaderMap::new())?.principal_ref,
        "local:magicmtn"
    );
    let id = Uuid::new_v4();
    assert!(policy.permits_ref(&actor.principal_ref, "chat_run", id)?);
    assert!(!policy.permits_ref("foreign", "chat_run", id)?);
    assert!(policy.has_compute_runner(id, id, "local")?);
    assert!(policy.permits_compute_ref("local:magicmtn", id)?);
    assert!(policy.permits_model_ref("local:magicmtn", id)?);
    Principal::local().require_binding("local")?;
    Ok(())
}

#[test]
fn credentials_require_one_unambiguous_bundle_and_account() {
    for invalid in ["", "[]", "{}{}", r#"{"x":"one","x":"two"}"#, r#"{"x":1}"#] {
        assert!(parse_bundle(invalid.as_bytes()).is_err());
    }
    assert!(parse_bundle(&vec![b' '; MAX_BUNDLE_BYTES + 1]).is_err());
    assert_eq!(parse_bundle(br#"{"x":"one"}"#).unwrap().0["x"], "one");
    for profile in ["local:test", "managed:test#another"] {
        assert!(managed_reference(profile, "account").is_err());
    }
    assert_ne!(
        managed_reference("managed:test", "a").unwrap(),
        managed_reference("managed:test", "b").unwrap()
    );
}
