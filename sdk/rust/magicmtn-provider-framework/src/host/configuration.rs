//! Installation configuration loaded once before starting provider hosts.
use super::valid_name;
use anyhow::{ensure, Context, Result};
use magicmtn_sdk::computer::Destination;
use magicmtn_sdk::plugin::rpc::MessageLimits;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "internet", deny_unknown_fields)]
pub enum Network {
    Unrestricted {},
    Restricted {
        #[serde(default)]
        packages: BTreeSet<String>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    domains: Vec<String>,
}

/// The operator controls destination names. Launch requests only select grants.
#[derive(Clone, Debug, Deserialize)]
#[serde(try_from = "BTreeMap<String, Definition>")]
pub struct PackageRegistries(Arc<BTreeMap<String, BTreeSet<Destination>>>);

impl Default for PackageRegistries {
    fn default() -> Self {
        Self::try_from(BTreeMap::new()).expect("valid built-in package registries")
    }
}

impl TryFrom<BTreeMap<String, Definition>> for PackageRegistries {
    type Error = anyhow::Error;

    fn try_from(overrides: BTreeMap<String, Definition>) -> Result<Self> {
        let mut definitions: BTreeMap<String, Definition> =
            toml::from_str(include_str!("registries.toml"))?;
        definitions.extend(overrides);
        let mut catalog = BTreeMap::new();
        for (name, definition) in definitions {
            ensure!(
                valid_name(&name) && name != "standard",
                "invalid or reserved registry name: {name}"
            );
            ensure!(
                !definition.domains.is_empty(),
                "registry {name} needs at least one domain"
            );
            let hosts = definition
                .domains
                .iter()
                .map(|host| {
                    Destination::new(host, 443).map_err(|e| anyhow::anyhow!("registry {name}: {e}"))
                })
                .collect::<Result<BTreeSet<_>>>()?;
            catalog.insert(name, hosts);
        }
        // Adding a registry must never expand an existing standard grant.
        let standard = ["apt", "npm", "pypi", "cargo", "go"]
            .into_iter()
            .flat_map(|name| catalog[name].iter().cloned())
            .collect();
        catalog.insert("standard".into(), standard);
        Ok(Self(Arc::new(catalog)))
    }
}

impl PackageRegistries {
    pub fn destinations(&self, network: &Network) -> Result<BTreeSet<Destination>, &'static str> {
        let mut destinations = BTreeSet::new();
        if let Network::Restricted { packages } = network {
            for name in packages {
                let hosts = self.0.get(name).ok_or("unknown package registry")?;
                destinations.extend(hosts.iter().cloned());
            }
        }
        Ok(destinations)
    }
}

impl Default for Network {
    fn default() -> Self {
        Self::Unrestricted {}
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Configuration {
    pub(super) defaults: Defaults,
    pub(super) registries: PackageRegistries,
    provider: BTreeMap<String, Provider>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Defaults {
    pub(super) network: Option<Network>,
    transport: Transport,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Provider {
    transport: Transport,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Transport {
    max_message_bytes: Option<u64>,
}

impl Configuration {
    /// An absent implicit magicmtn.toml uses defaults. An explicit path is required.
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let selected = path.unwrap_or_else(|| Path::new("magicmtn.toml"));
        match std::fs::read_to_string(selected) {
            Ok(source) => Self::parse(&source)
                .with_context(|| format!("invalid configuration {}", selected.display())),
            Err(error) if path.is_none() && error.kind() == std::io::ErrorKind::NotFound => {
                Ok(Self::default())
            }
            Err(error) => {
                Err(error).with_context(|| format!("read configuration {}", selected.display()))
            }
        }
    }

    pub fn parse(source: &str) -> Result<Self> {
        let config: Self = toml::from_str(source).map_err(|error| {
            anyhow::anyhow!("invalid server configuration: {}", error.message())
        })?;
        config.message_limits()?;
        if let Some(network) = &config.defaults.network {
            config
                .registries
                .destinations(network)
                .map_err(anyhow::Error::msg)?;
        }
        Ok(config)
    }

    pub fn message_limits(&self) -> Result<MessageLimits> {
        let mut providers = BTreeMap::new();
        for (name, settings) in &self.provider {
            ensure!(valid_name(name), "invalid provider name in configuration");
            if let Some(bytes) = settings.transport.max_message_bytes {
                providers.insert(name.clone(), bytes);
            }
        }
        MessageLimits::new(self.defaults.transport.max_message_bytes, providers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_registries_replace_domains_without_expanding_standard() {
        let config = Configuration::parse(
            r#"
[defaults.network]
internet = "restricted"
packages = ["internal", "npm"]
[registries.internal]
domains = ["Pkgs.example.org", "pkgs.example.org"]
[registries.npm]
domains = ["mirror.example.org"]
"#,
        )
        .unwrap();
        let hosts = config
            .registries
            .destinations(config.defaults.network.as_ref().unwrap())
            .unwrap();
        assert_eq!(
            hosts,
            BTreeSet::from([
                Destination::new("pkgs.example.org", 443).unwrap(),
                Destination::new("mirror.example.org", 443).unwrap()
            ])
        );
        let standard = config
            .registries
            .destinations(&Network::Restricted {
                packages: BTreeSet::from(["standard".into()]),
            })
            .unwrap();
        assert!(standard.iter().any(|d| d.host() == "mirror.example.org"));
        assert!(!standard
            .iter()
            .any(|d| d.host() == "pkgs.example.org" || d.host() == "dl-cdn.alpinelinux.org"));
        for source in [
            "registries.standard.domains=['example.org']",
            "registries.'bad name'.domains=['example.org']",
            "registries.test.domains=[]",
            "registries.test.domains=['*.example.org']",
            "registries.test.domains=['https://example.org']",
            "registries.test.domains=['127.0.0.1']",
        ] {
            assert!(Configuration::parse(source).is_err(), "{source}");
        }
    }

    #[test]
    fn network_defaults_validate_at_startup() {
        assert!(Configuration::parse("").unwrap().defaults.network.is_none());
        let config =
            Configuration::parse("[defaults.network]\ninternet='restricted'\npackages=['npm']")
                .unwrap();
        assert_eq!(
            config.defaults.network,
            Some(Network::Restricted {
                packages: BTreeSet::from(["npm".to_owned()])
            })
        );
        for settings in [
            "internet='unrestricted'\npackages=['npm']",
            "internet='restricted'\npackages=['other']",
            "internet='unknown'",
        ] {
            assert!(Configuration::parse(&format!("[defaults.network]\n{settings}")).is_err());
        }
    }

    #[test]
    fn toml_resolves_defaults_and_overrides() {
        let config = Configuration::parse(
            r#"
[defaults.transport]
max_message_bytes = 67_108_864
[provider.google.transport]
max_message_bytes = 134_217_728
[provider.aws.transport]
max_message_bytes = 1024
"#,
        )
        .unwrap();
        let limits = config.message_limits().unwrap();
        assert_eq!(limits.for_provider("modal").bytes(), 67_108_864);
        assert_eq!(limits.for_provider("google").bytes(), 134_217_728);
        assert_eq!(limits.for_provider("aws").bytes(), 1024);
        assert_eq!(limits.maximum().bytes(), 134_217_728);
        assert_eq!(
            Configuration::parse("")
                .unwrap()
                .message_limits()
                .unwrap()
                .maximum()
                .bytes(),
            67_108_864
        );
    }
    #[test]
    fn invalid_settings_and_unknown_fields_fail_closed() {
        for source in [
            "schema_version = 1",
            "[default.transport]",
            "[defaults.transport]\nmax_message_bytes = 0",
            "[defaults.transport]\nmax_message_bytes = -1",
            "[defaults.transport]\nmax_message_bytes = 1.5",
            "[defaults.transport]\nmax_message_bytes = \"1024\"",
            "[provider.google.transport]\nmax_message_byte = 1024",
            "[provider.aws.bedrock]\nenabled = true",
            "[provider.\"../aws\".transport]\nmax_message_bytes = 1",
            "[provider.aws.transport]\nmax_message_bytes = 0",
            "[defaults.transport]\nmax_message_bytes = true",
            "[defaults.transport]\nmax_message_bytes = 9223372036854775808",
            "[broken",
        ] {
            assert!(Configuration::parse(source).is_err(), "{source}");
        }
    }
    #[test]
    fn explicit_files_are_required_and_loaded_once() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("magicmtn.toml");
        assert!(Configuration::load(Some(&path)).is_err());
        std::fs::write(&path, "[provider.aws.transport]\nmax_message_bytes = 2048").unwrap();
        let snapshot = Configuration::load(Some(&path)).unwrap();
        std::fs::write(&path, "invalid TOML").unwrap();
        assert_eq!(
            snapshot
                .message_limits()
                .unwrap()
                .for_provider("aws")
                .bytes(),
            2048
        );
        assert!(Configuration::load(Some(&path)).is_err());
    }
}
