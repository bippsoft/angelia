//! The client address of a request, which is the peer address unless the peer
//! is a reverse proxy named in `trustedProxies`.
//!
//! When the peer is trusted, the address comes from `Forwarded` of RFC 7239 or
//! from `X-Forwarded-For`. Each proxy appends the address it received the
//! request from, so the list is walked from its last element, the nearest
//! hop, and the first address that is not trusted is the client. Elements
//! past that one are never read, so text a client wrote there cannot change
//! the answer. The peer address is used instead in four cases.
//!
//! 1. The peer is not trusted, which includes every peer when the list is
//!    empty. Its headers are ignored.
//! 2. The request carries neither header.
//! 3. The request carries both headers. A proxy that sets one usually passes
//!    the other through from the client, and nothing says which one it set.
//! 4. A hop read before the client is malformed, has no `for` parameter, or
//!    names `unknown` or an obfuscated identifier.
//!
//! When every hop is trusted, the farthest one is the client, so a client
//! inside a trusted range keeps its own address.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use hyper::header::HeaderMap;

const FORWARDED: &str = "forwarded";
const X_FORWARDED_FOR: &str = "x-forwarded-for";

/// The reverse proxies whose forwarded headers are believed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedProxies {
    networks: Vec<Network>,
}

/// One address or CIDR range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Network {
    address: IpAddr,
    prefix: u8,
}

/// An entry of `trustedProxies` that is not an address or a CIDR range.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "`trustedProxies` entry `{entry}` is not an IP address or a CIDR range such as `10.0.0.0/8`"
)]
pub struct InvalidProxy {
    pub entry: String,
}

impl TrustedProxies {
    /// Parses each entry as an address, such as `10.0.0.1`, or a CIDR range
    /// with no bits set past its prefix, such as `10.0.0.0/8`.
    pub fn parse<S: AsRef<str>>(entries: &[S]) -> Result<Self, InvalidProxy> {
        let networks = entries
            .iter()
            .map(|entry| {
                let entry = entry.as_ref().trim();
                Network::parse(entry).ok_or_else(|| InvalidProxy {
                    entry: entry.to_owned(),
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { networks })
    }

    pub fn is_empty(&self) -> bool {
        self.networks.is_empty()
    }

    /// Whether `address` is a trusted proxy. An IPv4-mapped IPv6 address
    /// matches as its IPv4 address.
    pub fn trusts(&self, address: IpAddr) -> bool {
        let address = address.to_canonical();
        self.networks
            .iter()
            .any(|network| network.contains(address))
    }

    /// The client address of a request from `peer` carrying `headers`.
    pub fn client_address(&self, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
        if !self.trusts(peer) {
            return peer;
        }
        let forwarded = headers.contains_key(FORWARDED);
        let forwarded_for = headers.contains_key(X_FORWARDED_FOR);
        let (name, node): (_, fn(&str) -> Option<IpAddr>) = match (forwarded, forwarded_for) {
            (true, false) => (FORWARDED, forwarded_node),
            (false, true) => (X_FORWARDED_FOR, parse_node),
            _ => return peer,
        };
        // Several field lines join in order into one list, per RFC 9110.
        let Ok(lines) = headers
            .get_all(name)
            .iter()
            .map(|value| value.to_str())
            .collect::<Result<Vec<_>, _>>()
        else {
            return peer;
        };
        let hops = lines
            .iter()
            .rev()
            .flat_map(|line| line.rsplit(','))
            .map(str::trim)
            .filter(|element| !element.is_empty());
        let mut farthest = peer;
        for hop in hops {
            let Some(address) = node(hop).map(|address| address.to_canonical()) else {
                return peer;
            };
            if !self.trusts(address) {
                return address;
            }
            farthest = address;
        }
        farthest
    }
}

impl fmt::Display for TrustedProxies {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.networks.is_empty() {
            return f.write_str("none");
        }
        for (index, network) in self.networks.iter().enumerate() {
            if index > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{}/{}", network.address, network.prefix)?;
        }
        Ok(())
    }
}

impl Network {
    fn parse(entry: &str) -> Option<Self> {
        let (address, prefix) = match entry.split_once('/') {
            None => {
                let address: IpAddr = entry.parse().ok()?;
                (address, bits(address))
            }
            Some((address, prefix)) => {
                let address: IpAddr = address.parse().ok()?;
                // `u8::from_str` takes a leading `+`, which a prefix never has.
                if !prefix.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                (address, prefix.parse().ok()?)
            }
        };
        let network = Self { address, prefix };
        (prefix <= bits(address) && network.masked() == address).then_some(network)
    }

    /// The address with every bit past the prefix cleared.
    fn masked(self) -> IpAddr {
        match self.address {
            IpAddr::V4(address) => {
                IpAddr::V4(Ipv4Addr::from(u32::from(address) & mask32(self.prefix)))
            }
            IpAddr::V6(address) => {
                IpAddr::V6(Ipv6Addr::from(u128::from(address) & mask128(self.prefix)))
            }
        }
    }

    fn contains(self, address: IpAddr) -> bool {
        match (self.address, address) {
            (IpAddr::V4(network), IpAddr::V4(address)) => {
                let mask = mask32(self.prefix);
                u32::from(network) & mask == u32::from(address) & mask
            }
            (IpAddr::V6(network), IpAddr::V6(address)) => {
                let mask = mask128(self.prefix);
                u128::from(network) & mask == u128::from(address) & mask
            }
            _ => false,
        }
    }
}

fn bits(address: IpAddr) -> u8 {
    match address {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
    }
}

fn mask32(prefix: u8) -> u32 {
    u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0)
}

fn mask128(prefix: u8) -> u128 {
    u128::MAX.checked_shl(128 - u32::from(prefix)).unwrap_or(0)
}

/// The address in the `for` parameter of one `Forwarded` element.
fn forwarded_node(element: &str) -> Option<IpAddr> {
    let mut found = None;
    for pair in element.split(';').filter(|pair| !pair.trim().is_empty()) {
        let (key, value) = pair.split_once('=')?;
        if !key.trim().eq_ignore_ascii_case("for") {
            continue;
        }
        // A parameter occurs at most once in an element, per RFC 7239.
        if found.is_some() {
            return None;
        }
        let value = value.trim();
        let value = match value.strip_prefix('"') {
            Some(quoted) => quoted
                .strip_suffix('"')
                .filter(|v| !v.contains(['"', '\\']))?,
            None => value,
        };
        found = Some(value);
    }
    parse_node(found?)
}

/// An address with an optional port, as `192.0.2.1`, `192.0.2.1:443`,
/// `[2001:db8::1]` or `[2001:db8::1]:443`, or a bare IPv6 address as
/// `X-Forwarded-For` carries it. The port is ignored.
fn parse_node(node: &str) -> Option<IpAddr> {
    if let Some(rest) = node.strip_prefix('[') {
        let (address, after) = rest.split_once(']')?;
        if !(after.is_empty() || after.starts_with(':')) {
            return None;
        }
        return address.parse::<Ipv6Addr>().ok().map(IpAddr::V6);
    }
    if let Ok(address) = node.parse() {
        return Some(address);
    }
    let (address, _port) = node.split_once(':')?;
    address.parse::<Ipv4Addr>().ok().map(IpAddr::V4)
}

#[cfg(test)]
mod tests {
    use hyper::header::{HeaderName, HeaderValue};

    use super::*;

    const PROXY: &str = "10.0.0.1";
    const CLIENT: &str = "203.0.113.7";

    fn trusted(entries: &[&str]) -> TrustedProxies {
        TrustedProxies::parse(entries).unwrap()
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(
                HeaderName::from_static(name),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        map
    }

    /// The client address of a request from `peer` behind the proxies in
    /// `10.0.0.0/24` and `fd00::/8`.
    fn resolve(peer: &str, pairs: &[(&'static str, &str)]) -> IpAddr {
        trusted(&["10.0.0.0/24", "fd00::/8"]).client_address(ip(peer), &headers(pairs))
    }

    #[test]
    fn entries_parse_as_addresses_and_ranges() {
        let proxies = trusted(&["10.0.0.1", "192.168.0.0/16", "::1", "fd00::/8", "0.0.0.0/0"]);
        assert_eq!(
            proxies.to_string(),
            "10.0.0.1/32, 192.168.0.0/16, ::1/128, fd00::/8, 0.0.0.0/0"
        );
        assert!(proxies.trusts(ip("192.168.4.5")));
        assert!(proxies.trusts(ip("fd12::3")));
        assert!(!trusted(&["10.0.0.0/8"]).trusts(ip("11.0.0.1")));
        assert!(!trusted(&["::/0"]).trusts(ip("10.0.0.1")));
        assert_eq!(TrustedProxies::default().to_string(), "none");
    }

    #[test]
    fn invalid_entries_are_rejected() {
        for entry in [
            "",
            "proxy.internal",
            "10.0.0.0/33",
            "fd00::/129",
            "10.0.0.1/8",
            "10.0.0.0/+8",
            "10.0.0.0/",
            "10.0.0.0/8/8",
        ] {
            assert_eq!(
                TrustedProxies::parse(&[entry]),
                Err(InvalidProxy {
                    entry: entry.to_owned()
                }),
                "{entry}"
            );
        }
    }

    #[test]
    fn an_ipv4_mapped_peer_matches_its_ipv4_entry() {
        let proxies = trusted(&[PROXY]);
        assert!(proxies.trusts(ip("::ffff:10.0.0.1")));
        assert_eq!(
            proxies.client_address(
                ip("::ffff:10.0.0.1"),
                &headers(&[("x-forwarded-for", CLIENT)])
            ),
            ip(CLIENT)
        );
    }

    #[test]
    fn without_trusted_proxies_the_peer_is_the_client() {
        let none = TrustedProxies::default();
        for pairs in [
            &[][..],
            &[("x-forwarded-for", CLIENT)],
            &[("forwarded", "for=203.0.113.7")],
        ] {
            assert_eq!(none.client_address(ip(PROXY), &headers(pairs)), ip(PROXY));
        }
    }

    #[test]
    fn headers_from_an_untrusted_peer_are_ignored() {
        // The peer is not a proxy and claims to forward for other addresses.
        for pairs in [
            &[("x-forwarded-for", "198.51.100.1")][..],
            &[("x-forwarded-for", "10.0.0.2")],
            &[("forwarded", "for=198.51.100.1")],
            &[("forwarded", "for=10.0.0.2;proto=https")],
        ] {
            assert_eq!(resolve(CLIENT, pairs), ip(CLIENT), "{pairs:?}");
        }
    }

    #[test]
    fn a_trusted_peer_without_headers_is_the_client() {
        assert_eq!(resolve(PROXY, &[]), ip(PROXY));
    }

    #[test]
    fn x_forwarded_for_gives_the_nearest_untrusted_hop() {
        assert_eq!(resolve(PROXY, &[("x-forwarded-for", CLIENT)]), ip(CLIENT));
        // Two proxies, where the nearer one appended the farther one.
        assert_eq!(
            resolve(PROXY, &[("x-forwarded-for", "203.0.113.7, 10.0.0.2")]),
            ip(CLIENT)
        );
        assert_eq!(
            resolve(PROXY, &[("x-forwarded-for", "203.0.113.7:51000")]),
            ip(CLIENT)
        );
        assert_eq!(
            resolve(PROXY, &[("x-forwarded-for", "2001:db8::7")]),
            ip("2001:db8::7")
        );
        assert_eq!(
            resolve(PROXY, &[("x-forwarded-for", "[2001:db8::7]:443, fd00::2")]),
            ip("2001:db8::7")
        );
    }

    #[test]
    fn forwarded_gives_the_nearest_untrusted_hop() {
        assert_eq!(
            resolve(PROXY, &[("forwarded", "for=203.0.113.7")]),
            ip(CLIENT)
        );
        assert_eq!(
            resolve(
                PROXY,
                &[(
                    "forwarded",
                    "for=203.0.113.7;proto=https;by=10.0.0.2, For=\"10.0.0.2:8080\""
                )]
            ),
            ip(CLIENT)
        );
        assert_eq!(
            resolve(PROXY, &[("forwarded", "for=\"[2001:db8::7]:4711\"")]),
            ip("2001:db8::7")
        );
        assert_eq!(
            resolve(PROXY, &[("forwarded", "proto=https; for = 203.0.113.7")]),
            ip(CLIENT)
        );
    }

    #[test]
    fn several_field_lines_join_in_order() {
        assert_eq!(
            resolve(
                PROXY,
                &[
                    ("x-forwarded-for", "203.0.113.7"),
                    ("x-forwarded-for", "10.0.0.2"),
                ]
            ),
            ip(CLIENT)
        );
        assert_eq!(
            resolve(
                PROXY,
                &[
                    ("forwarded", "for=198.51.100.1"),
                    ("forwarded", "for=203.0.113.7"),
                ]
            ),
            ip(CLIENT)
        );
    }

    #[test]
    fn addresses_a_client_prepends_are_not_believed() {
        // The client sent its own header, and the proxy appended the client's
        // real address, which is the nearest untrusted hop.
        assert_eq!(
            resolve(PROXY, &[("x-forwarded-for", "198.51.100.1, 203.0.113.7")]),
            ip(CLIENT)
        );
        assert_eq!(
            resolve(PROXY, &[("x-forwarded-for", "10.0.0.9, 203.0.113.7")]),
            ip(CLIENT)
        );
        assert_eq!(
            resolve(PROXY, &[("forwarded", "for=198.51.100.1, for=203.0.113.7")]),
            ip(CLIENT)
        );
        // Text past the client hop is never read, so garbage there is harmless.
        assert_eq!(
            resolve(PROXY, &[("x-forwarded-for", "not an address, 203.0.113.7")]),
            ip(CLIENT)
        );
        assert_eq!(
            resolve(
                PROXY,
                &[("forwarded", "for=\"unterminated, for=203.0.113.7")]
            ),
            ip(CLIENT)
        );
    }

    #[test]
    fn both_headers_give_the_peer() {
        // A proxy that sets one header passes the other on from the client.
        assert_eq!(
            resolve(
                PROXY,
                &[
                    ("x-forwarded-for", CLIENT),
                    ("forwarded", "for=198.51.100.1"),
                ]
            ),
            ip(PROXY)
        );
    }

    #[test]
    fn a_malformed_hop_gives_the_peer() {
        for pairs in [
            &[("x-forwarded-for", "not an address")][..],
            &[("x-forwarded-for", "203.0.113.7, garbage")],
            &[("x-forwarded-for", "[2001:db8::7")],
            &[("x-forwarded-for", "[203.0.113.7]")],
            &[("x-forwarded-for", "unknown")],
            &[("forwarded", "for=unknown")],
            &[("forwarded", "for=_hidden")],
            &[("forwarded", "proto=https")],
            &[("forwarded", "for")],
            &[("forwarded", "for=\"203.0.113.7")],
            &[("forwarded", "for=203.0.113.7;for=198.51.100.1")],
            &[("forwarded", "for=\"[2001:db8::7]x\"")],
        ] {
            assert_eq!(resolve(PROXY, pairs), ip(PROXY), "{pairs:?}");
        }
        let mut opaque = HeaderMap::new();
        opaque.insert(
            HeaderName::from_static(X_FORWARDED_FOR),
            HeaderValue::from_bytes(b"203.0.113.\xff").unwrap(),
        );
        assert_eq!(
            trusted(&[PROXY]).client_address(ip(PROXY), &opaque),
            ip(PROXY)
        );
    }

    #[test]
    fn empty_elements_are_skipped() {
        assert_eq!(
            resolve(PROXY, &[("x-forwarded-for", " , 203.0.113.7 ,")]),
            ip(CLIENT)
        );
        assert_eq!(resolve(PROXY, &[("x-forwarded-for", "")]), ip(PROXY));
    }

    #[test]
    fn when_every_hop_is_trusted_the_farthest_is_the_client() {
        assert_eq!(
            resolve(PROXY, &[("x-forwarded-for", "10.0.0.5, 10.0.0.2")]),
            ip("10.0.0.5")
        );
        assert_eq!(
            resolve(PROXY, &[("forwarded", "for=\"[fd00::5]\", for=10.0.0.2")]),
            ip("fd00::5")
        );
    }

    #[test]
    fn a_forwarded_ipv4_mapped_address_is_its_ipv4_address() {
        assert_eq!(
            resolve(PROXY, &[("x-forwarded-for", "::ffff:203.0.113.7")]),
            ip(CLIENT)
        );
    }
}
