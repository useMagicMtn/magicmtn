//! Resolve user intent once at creation. Only the host supplies runtime endpoints.
pub use magicmtn_provider_framework::host::configuration::{Network, PackageRegistry as Registry};
use magicmtn_sdk::computer::{Destination, EgressPolicy};
use serde_json::Value;
use std::collections::BTreeSet;

// Compare the request before applying defaults, which can change between retries.
pub fn matches_saved(request: &Option<Network>, metadata: &Value) -> bool {
    metadata["_magicmtn_requested_network"] == serde_json::json!(request)
}

pub fn effective(
    request: Option<Network>,
    template: Network,
    default: Network,
) -> Result<Network, &'static str> {
    if let Network::Restricted { .. } = template {
        if let Some(requested) = request {
            if matches!(requested, Network::Unrestricted {})
                || !registries(&requested).is_subset(&registries(&template))
            {
                return Err("requested network access exceeds the workspace template");
            }
            return Ok(requested);
        }
        return Ok(template);
    }
    Ok(request.unwrap_or(default))
}

pub fn resolve(network: &Network, runtime: &[String]) -> Result<EgressPolicy, &'static str> {
    if matches!(network, Network::Unrestricted {}) {
        return Ok(EgressPolicy::Unrestricted);
    }
    let mut destinations = registries(network);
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

fn registries(network: &Network) -> BTreeSet<Destination> {
    let Network::Restricted { packages } = network else {
        return BTreeSet::new();
    };
    let mut destinations = BTreeSet::new();
    for (preset, hosts) in [
        (
            Registry::Apt,
            &[
                "deb.debian.org",
                "security.debian.org",
                "archive.ubuntu.com",
                "security.ubuntu.com",
                "ports.ubuntu.com",
            ][..],
        ),
        (Registry::Npm, &["registry.npmjs.org"]),
        (Registry::Pypi, &["pypi.org", "files.pythonhosted.org"]),
        (Registry::Cargo, &["index.crates.io", "static.crates.io"]),
        (Registry::Go, &["proxy.golang.org", "sum.golang.org"]),
    ] {
        if packages.contains(&preset) || packages.contains(&Registry::Standard) {
            destinations.extend(
                hosts
                    .iter()
                    .map(|host| Destination::new(host, 443).expect("valid registry hostname")),
            );
        }
    }
    destinations
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn presets_are_explicit_and_cannot_supply_runtime_hosts() {
        for input in [
            json!({"internet":"restricted","runtime":[]}),
            json!({"internet":"restricted","packages":["unknown"]}),
            json!({"internet":"unrestricted","packages":["npm"]}),
        ] {
            assert!(serde_json::from_value::<Network>(input).is_err());
        }
        let network: Network =
            serde_json::from_value(json!({"internet":"restricted","packages":["npm","npm"]}))
                .unwrap();
        assert_eq!(
            resolve(&network, &[]).unwrap(),
            EgressPolicy::Restricted(vec![Destination::new("registry.npmjs.org", 443).unwrap()])
        );
        let empty: Network = serde_json::from_value(json!({"internet":"restricted"})).unwrap();
        assert!(effective(Some(network.clone()), empty.clone(), Network::default()).is_err());
        assert_eq!(
            resolve(&empty, &["https://agent.example.org".into()]).unwrap(),
            EgressPolicy::Restricted(vec![Destination::new("agent.example.org", 443).unwrap()])
        );
        assert!(resolve(&empty, &["http://agent.example.org".into()]).is_err());
        let open = Network::Unrestricted {};
        assert!(effective(Some(open.clone()), empty.clone(), open.clone()).is_err());
        assert_eq!(effective(None, open.clone(), empty.clone()).unwrap(), empty);
        assert_eq!(
            effective(Some(open.clone()), open.clone(), empty.clone()).unwrap(),
            open
        );
        assert_eq!(
            effective(None, network.clone(), empty.clone()).unwrap(),
            network
        );
        assert_eq!(
            effective(Some(empty.clone()), network.clone(), open.clone()).unwrap(),
            empty
        );
        assert!(matches_saved(&None, &json!({})));
        assert!(!matches_saved(&Some(open), &json!({})));
    }
}
