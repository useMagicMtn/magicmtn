//! Installation configuration loaded once before starting provider hosts.
use super::valid_name;
use anyhow::{ensure, Context, Result};
use magicmtn_sdk::plugin::rpc::MessageLimits;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "internet", deny_unknown_fields)]
pub enum Network {
    Unrestricted {},
    Restricted {
        #[serde(default)]
        packages: BTreeSet<PackageRegistry>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageRegistry {
    Standard,
    Apt,
    Npm,
    Pypi,
    Cargo,
    Go,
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
    fn network_defaults_validate_at_startup() {
        assert!(Configuration::parse("").unwrap().defaults.network.is_none());
        let config =
            Configuration::parse("[defaults.network]\ninternet='restricted'\npackages=['npm']")
                .unwrap();
        assert_eq!(
            config.defaults.network,
            Some(Network::Restricted {
                packages: BTreeSet::from([PackageRegistry::Npm])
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
