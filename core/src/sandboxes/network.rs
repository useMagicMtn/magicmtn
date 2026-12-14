//! Resolve user intent once at creation. Only the host supplies runtime endpoints.
pub use magicmtn_provider_framework::host::configuration::{Network, PackageRegistries};
use magicmtn_sdk::computer::{Destination, EgressPolicy};
use serde_json::Value;

// Compare the request before applying defaults, which can change between retries.
pub fn matches_saved(request: &Option<Network>, metadata: &Value) -> bool {
    metadata["_magicmtn_requested_network"] == serde_json::json!(request)
}

pub fn effective(
    catalog: &PackageRegistries,
    request: Option<Network>,
    template: Network,
    default: Network,
) -> Result<Network, &'static str> {
    if let Network::Restricted { .. } = template {
        if let Some(requested) = request {
            if matches!(requested, Network::Unrestricted {})
                || !catalog
                    .destinations(&requested)?
                    .is_subset(&catalog.destinations(&template)?)
            {
                return Err("requested network access exceeds the workspace template");
            }
            return Ok(requested);
        }
        return Ok(template);
    }
    Ok(request.unwrap_or(default))
}

pub fn resolve(
    catalog: &PackageRegistries,
    network: &Network,
    runtime: &[String],
) -> Result<EgressPolicy, &'static str> {
    if matches!(network, Network::Unrestricted {}) {
        return Ok(EgressPolicy::Unrestricted);
    }
    let mut destinations = catalog.destinations(network)?;
    for origin in runtime {
        let error = "restricted computers require HTTPS runtime origins";
        let uri: axum::http::Uri = origin.parse().map_err(|_| error)?;
        if origin.contains('#')
            || uri.scheme_str() != Some("https")
            || uri.path() != "/"
            || uri.query().is_some()
            || uri.authority().is_none_or(|a| {
                a.as_str().contains('@') || (a.as_str().contains(':') && a.port_u16().is_none())
            })
        {
            return Err(error);
        }
        destinations.insert(Destination::new(
            uri.host().ok_or(error)?,
            uri.port_u16().unwrap_or(443),
        )?);
    }
    Ok(EgressPolicy::Restricted(destinations.into_iter().collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn presets_are_explicit_and_cannot_supply_runtime_hosts() {
        let catalog = PackageRegistries::default();
        let unknown = serde_json::from_value(
            json!({"internet":"restricted","packages":["evil.example.org"]}),
        )
        .unwrap();
        assert!(resolve(&catalog, &unknown, &[]).is_err());
        for input in [
            json!({"internet":"restricted","runtime":[]}),
            json!({"internet":"unrestricted","packages":["npm"]}),
        ] {
            assert!(serde_json::from_value::<Network>(input).is_err());
        }
        let network: Network =
            serde_json::from_value(json!({"internet":"restricted","packages":["npm","npm"]}))
                .unwrap();
        assert_eq!(
            resolve(&catalog, &network, &[]).unwrap(),
            EgressPolicy::Restricted(vec![Destination::new("registry.npmjs.org", 443).unwrap()])
        );
        let empty: Network = serde_json::from_value(json!({"internet":"restricted"})).unwrap();
        assert!(effective(
            &catalog,
            Some(network.clone()),
            empty.clone(),
            Network::default()
        )
        .is_err());
        assert_eq!(
            resolve(&catalog, &empty, &["https://agent.example.org".into()]).unwrap(),
            EgressPolicy::Restricted(vec![Destination::new("agent.example.org", 443).unwrap()])
        );
        assert!(resolve(&catalog, &empty, &["http://agent.example.org".into()]).is_err());
        let open = Network::Unrestricted {};
        assert!(effective(&catalog, Some(open.clone()), empty.clone(), open.clone()).is_err());
        assert_eq!(
            effective(&catalog, None, open.clone(), empty.clone()).unwrap(),
            empty
        );
        assert_eq!(
            effective(&catalog, Some(open.clone()), open.clone(), empty.clone()).unwrap(),
            open
        );
        assert_eq!(
            effective(&catalog, None, network.clone(), empty.clone()).unwrap(),
            network
        );
        assert_eq!(
            effective(&catalog, Some(empty.clone()), network.clone(), open.clone()).unwrap(),
            empty
        );
        assert!(matches_saved(&None, &json!({})));
        assert!(!matches_saved(&Some(open), &json!({})));
    }
}
