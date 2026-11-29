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
