//! Machine configurations advertised by a sandbox provider.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum OperatingSystem {
    #[default]
    Linux,
    Windows,
    Macos,
}

/// One deployable CPU and memory combination. Disk endpoints are inclusive,
/// in whole GiB, and every whole size between them must be provisionable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComputerOffering {
    pub id: String,
    pub os: OperatingSystem,
    pub ram_mib: u32,
    pub vcpu: u32,
    pub min_disk_gib: u32,
    pub max_disk_gib: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComputerAllocation {
    pub offering_id: String,
    pub disk_gib: u32,
}

impl ComputerOffering {
    pub fn supports(&self, allocation: &ComputerAllocation) -> bool {
        self.id == allocation.offering_id
            && (self.min_disk_gib..=self.max_disk_gib).contains(&allocation.disk_gib)
    }
}

/// Enforce outside the guest before boot and through resume. Empty restricted
/// lists deny all egress. Refuse allocation if any restriction cannot be met.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EgressPolicy {
    Unrestricted,
    Restricted(Vec<Destination>),
}

/// Exact TLS destination. Wildcards, address literals and URL syntax are invalid.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "Endpoint")]
pub struct Destination {
    host: String,
    port: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Endpoint {
    host: String,
    port: u16,
}

impl TryFrom<Endpoint> for Destination {
    type Error = &'static str;

    fn try_from(value: Endpoint) -> Result<Self, Self::Error> {
        Self::new(&value.host, value.port)
    }
}

impl Destination {
    pub fn new(host: &str, port: u16) -> Result<Self, &'static str> {
        if port == 0
            || host.len() > 253
            || !host.contains('.')
            || !host
                .rsplit('.')
                .next()
                .unwrap_or_default()
                .bytes()
                .all(|b| b.is_ascii_alphabetic())
            || !host.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return Err("expected an exact DNS name and nonzero port");
        }
        Ok(Self {
            host: host.to_ascii_lowercase(),
            port,
        })
    }

    pub fn host(&self) -> &str {
        &self.host
    }
    pub fn port(&self) -> u16 {
        self.port
    }
}

#[cfg(test)]
mod egress_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reject_ambiguous_destinations_on_the_wire() {
        for host in [
            "*.example.org",
            "127.0.0.1",
            "a..b",
            "a.b.",
            "x.y/path",
            "user@a.b",
            "-a.b",
            "0x7f.1",
        ] {
            assert!(serde_json::from_value::<EgressPolicy>(
                json!({"restricted":[{"host":host,"port":443}]})
            )
            .is_err());
        }
        assert!(Destination::new("a.b", 0).is_err());
        assert_eq!(Destination::new("A.B", 443).unwrap().host(), "a.b");
    }
}
