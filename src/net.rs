//! Small network value types shared by the command line and the HTTP layer.

use std::{fmt, net::IpAddr, str::FromStr};

/// An IP address or CIDR block, such as `10.0.9.0/24` or `::1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IpNet {
    network: IpAddr,
    prefix: u8,
}

impl IpNet {
    pub fn prefix(&self) -> u8 {
        self.prefix
    }

    pub fn network(&self) -> IpAddr {
        self.network
    }

    /// Whether `address` lies inside this block. IPv4-mapped IPv6 addresses
    /// match IPv4 blocks, because dual-stack sockets report IPv4 peers that way.
    pub fn contains(&self, address: IpAddr) -> bool {
        let address = match address {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(address, IpAddr::V4),
            v4 => v4,
        };
        match (self.network, address) {
            (IpAddr::V4(network), IpAddr::V4(address)) => {
                masked(u128::from(u32::from(network)), self.prefix, 32)
                    == masked(u128::from(u32::from(address)), self.prefix, 32)
            }
            (IpAddr::V6(network), IpAddr::V6(address)) => {
                masked(u128::from(network), self.prefix, 128)
                    == masked(u128::from(address), self.prefix, 128)
            }
            _ => false,
        }
    }
}

fn masked(value: u128, prefix: u8, width: u8) -> u128 {
    if prefix == 0 {
        return 0;
    }
    let shift = u32::from(width - prefix);
    (value >> shift) << shift
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum IpNetError {
    #[error("`{0}` isn't an IP address")]
    Address(String),
    #[error("`{0}` isn't a valid prefix length for this address")]
    Prefix(String),
    #[error("`{0}` has host bits set; use the network address, such as `{1}`")]
    HostBits(String, String),
}

impl FromStr for IpNet {
    type Err = IpNetError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (address, prefix) = match text.split_once('/') {
            Some((address, prefix)) => (address, Some(prefix)),
            None => (text, None),
        };
        let network: IpAddr = address
            .parse()
            .map_err(|_| IpNetError::Address(address.to_owned()))?;
        let width = if network.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            None => width,
            Some(prefix) => prefix
                .parse::<u8>()
                .ok()
                .filter(|prefix| *prefix <= width)
                .ok_or_else(|| IpNetError::Prefix(prefix.to_owned()))?,
        };
        let block = Self { network, prefix };
        let normalized = Self {
            network: match network {
                IpAddr::V4(v4) => {
                    IpAddr::V4((masked(u128::from(u32::from(v4)), prefix, 32) as u32).into())
                }
                IpAddr::V6(v6) => IpAddr::V6(masked(u128::from(v6), prefix, 128).into()),
            },
            prefix,
        };
        // A typo such as `10.0.9.7/24` would silently trust a whole subnet the
        // user may not have meant; ask for the network address instead.
        if normalized != block {
            return Err(IpNetError::HostBits(
                text.to_owned(),
                normalized.to_string(),
            ));
        }
        Ok(block)
    }
}

impl fmt::Display for IpNet {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let width = if self.network.is_ipv4() { 32 } else { 128 };
        if self.prefix == width {
            write!(formatter, "{}", self.network)
        } else {
            write!(formatter, "{}/{}", self.network, self.prefix)
        }
    }
}

/// A name browsers use to reach the server: `https://speak.example.net`,
/// `speak.example.net`, or with a port. With a scheme, it also says how
/// browsers reach it (for example HTTPS at a proxy in front of plain HTTP).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicName {
    pub https: Option<bool>,
    /// Lowercase, without a trailing dot.
    pub host: String,
    pub port: Option<u16>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("`{0}` isn't a host name, such as `speak.example.net` or `https://speak.example.net`")]
pub struct PublicNameError(String);

impl FromStr for PublicName {
    type Err = PublicNameError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let error = || PublicNameError(text.chars().take(120).collect());
        let (https, rest) = if let Some(rest) = text.strip_prefix("https://") {
            (Some(true), rest)
        } else if let Some(rest) = text.strip_prefix("http://") {
            (Some(false), rest)
        } else {
            (None, text)
        };
        let rest = rest.strip_suffix('/').unwrap_or(rest);
        let authority = split_authority(rest).ok_or_else(error)?;
        let valid_dns = |host: &str| {
            !host.is_empty()
                && host.len() <= 253
                && host.split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                })
        };
        if authority.host.parse::<IpAddr>().is_err() && !valid_dns(&authority.host) {
            return Err(error());
        }
        Ok(Self {
            https,
            host: authority.host,
            port: authority.port,
        })
    }
}

impl fmt::Display for PublicName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.https {
            Some(true) => formatter.write_str("https://")?,
            Some(false) => formatter.write_str("http://")?,
            None => {}
        }
        if self.host.contains(':') {
            write!(formatter, "[{}]", self.host)?;
        } else {
            formatter.write_str(&self.host)?;
        }
        if let Some(port) = self.port {
            write!(formatter, ":{port}")?;
        }
        Ok(())
    }
}

/// A `Host` header or URL authority, split into a normalized host (lowercase,
/// no trailing dot, IPv6 without brackets) and an optional port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Authority {
    pub host: String,
    pub port: Option<u16>,
}

pub fn split_authority(text: &str) -> Option<Authority> {
    if text.is_empty() || text.contains(['/', '?', '#', '@', ' ']) {
        return None;
    }
    let (host, port) = if let Some(rest) = text.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        host.parse::<std::net::Ipv6Addr>().ok()?;
        match after {
            "" => (host, None),
            _ => (host, Some(after.strip_prefix(':')?)),
        }
    } else {
        match text.rsplit_once(':') {
            // A bare IPv6 address isn't a valid authority.
            Some((host, _)) if host.contains(':') => return None,
            Some((host, port)) => (host, Some(port)),
            None => (text, None),
        }
    };
    let port = match port {
        Some(port) => Some(port.parse::<u16>().ok()?),
        None => None,
    };
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    Some(Authority { host, port })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn parses_single_addresses_and_blocks() {
        assert_eq!(
            "10.0.9.0/24".parse::<IpNet>().unwrap().to_string(),
            "10.0.9.0/24"
        );
        assert_eq!("192.168.1.5".parse::<IpNet>().unwrap().prefix(), 32);
        assert_eq!("::1".parse::<IpNet>().unwrap().prefix(), 128);
        assert_eq!("fd7a:115c:a1e0::/48".parse::<IpNet>().unwrap().prefix(), 48);
        assert_eq!("0.0.0.0/0".parse::<IpNet>().unwrap().prefix(), 0);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(matches!(
            "proxy".parse::<IpNet>(),
            Err(IpNetError::Address(_))
        ));
        assert!(matches!(
            "10.0.0.0/33".parse::<IpNet>(),
            Err(IpNetError::Prefix(_))
        ));
        assert!(matches!(
            "10.0.0.0/x".parse::<IpNet>(),
            Err(IpNetError::Prefix(_))
        ));
        assert_eq!(
            "10.0.9.7/24".parse::<IpNet>(),
            Err(IpNetError::HostBits(
                "10.0.9.7/24".into(),
                "10.0.9.0/24".into()
            ))
        );
    }

    #[test]
    fn public_names_parse_with_or_without_scheme_and_port() {
        let name: PublicName = "https://Speak.Example.NET/".parse().unwrap();
        assert_eq!(
            name,
            PublicName {
                https: Some(true),
                host: "speak.example.net".into(),
                port: None
            }
        );
        let name: PublicName = "speak.example.net:8443".parse().unwrap();
        assert_eq!((name.https, name.port), (None, Some(8443)));
        let name: PublicName = "http://[fd7a::5]:8787".parse().unwrap();
        assert_eq!(name.host, "fd7a::5");
        assert_eq!(name.to_string(), "http://[fd7a::5]:8787");
        for bad in [
            "",
            "https://",
            "speak.example.net/path",
            "user@host",
            "-bad.example",
            "a..b",
            "host:99999",
            "ftp://x",
        ] {
            assert!(bad.parse::<PublicName>().is_err(), "{bad}");
        }
    }

    #[test]
    fn authorities_normalize_case_dots_ports_and_brackets() {
        let split = |text: &str| split_authority(text).map(|a| (a.host, a.port));
        assert_eq!(split("Example.COM."), Some(("example.com".into(), None)));
        assert_eq!(
            split("127.0.0.1:8787"),
            Some(("127.0.0.1".into(), Some(8787)))
        );
        assert_eq!(split("[::1]:8787"), Some(("::1".into(), Some(8787))));
        assert_eq!(split("[::1]"), Some(("::1".into(), None)));
        assert_eq!(split("::1"), None);
        assert_eq!(split("host:"), None);
        assert_eq!(split("a/b"), None);
    }

    #[test]
    fn contains_matches_by_prefix_and_family() {
        let block: IpNet = "10.0.9.0/24".parse().unwrap();
        assert!(block.contains(ip("10.0.9.200")));
        assert!(!block.contains(ip("10.0.10.1")));
        assert!(!block.contains(ip("::1")));
        assert!(
            block.contains(ip("::ffff:10.0.9.3")),
            "IPv4-mapped peers match IPv4 blocks"
        );

        let single: IpNet = "192.168.1.5".parse().unwrap();
        assert!(single.contains(ip("192.168.1.5")));
        assert!(!single.contains(ip("192.168.1.6")));

        let everything: IpNet = "0.0.0.0/0".parse().unwrap();
        assert!(everything.contains(ip("8.8.8.8")));

        let v6: IpNet = "fd7a:115c:a1e0::/48".parse().unwrap();
        assert!(v6.contains(ip("fd7a:115c:a1e0:ab12::1")));
        assert!(!v6.contains(ip("fd7a:115c:a1e1::1")));
    }
}
