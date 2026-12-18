//! Who made a request, also when a reverse proxy passes it on.

use std::net::{IpAddr, Ipv6Addr};
use std::sync::Once;

use axum::http::{HeaderMap, HeaderName};

use crate::Result;
use crate::fetch::is_public;
use crate::log::log_warn;

/// The environment value that lists them.
pub const TRUSTED_PROXIES: &str = "TRUSTED_PROXIES";
const FORWARDED_FOR: HeaderName = HeaderName::from_static("x-forwarded-for");

/// Addresses that start with the same bits.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Network {
    first: u128,
    bits: u32,
}

/// IPv4 addresses are the ones that IPv6 reserves for them.
fn number(ip: IpAddr) -> u128 {
    match ip {
        IpAddr::V4(ip) => ip.to_ipv6_mapped(),
        IpAddr::V6(ip) => ip,
    }
    .to_bits()
}

impl Network {
    fn parse(text: &str) -> Option<Self> {
        let (ip, bits) = match text.split_once('/') {
            Some((ip, bits)) => (ip, Some(bits.parse::<u32>().ok()?)),
            None => (text, None),
        };
        let ip: IpAddr = ip.parse().ok()?;
        let (most, before) = if ip.is_ipv4() { (32, 96) } else { (128, 0) };
        let bits = bits.unwrap_or(most);
        // All addresses at once would let every client pick its own.
        let is_possible = (1..=most).contains(&bits);
        is_possible.then(|| Self {
            first: number(ip),
            bits: bits + before,
        })
    }

    fn has(&self, ip: IpAddr) -> bool {
        (self.first ^ number(ip)) >> (128 - self.bits) == 0
    }
}

/// The proxies whose word counts. Those on the same computer always do.
#[derive(Debug, Clone, Default)]
pub struct Proxies(Vec<Network>);

/// Nginx and others can be told to add the port.
fn address(text: &str) -> Option<IpAddr> {
    let text = text.trim();
    let ip = text.parse().ok();
    let ip = ip.or_else(|| Some(text.parse::<std::net::SocketAddr>().ok()?.ip()));
    ip.or_else(|| {
        let inside = text.strip_prefix('[')?.strip_suffix(']')?;
        Some(inside.parse::<Ipv6Addr>().ok()?.into())
    })
}

impl Proxies {
    /// `value` is that of [`TRUSTED_PROXIES`].
    pub fn parse(value: Option<&str>) -> Result<Self> {
        let parts = value.unwrap_or_default().split(',').map(str::trim);
        let networks = parts.filter(|part| !part.is_empty()).map(|part| {
            Network::parse(part).ok_or_else(|| {
                format!(
                    "{TRUSTED_PROXIES} must be addresses or networks such as 10.0.0.5, 172.16.0.0/12, not {part:?}"
                )
            })
        });
        networks.collect::<Result<_>>().map(Self)
    }

    pub(crate) fn trusts(&self, ip: IpAddr) -> bool {
        ip.to_canonical().is_loopback() || self.0.iter().any(|network| network.has(ip))
    }

    /// The client behind `peer`, which connected to us. `None` if a proxy does not
    /// say who it is.
    pub fn client(&self, peer: IpAddr, headers: &HeaderMap) -> Option<IpAddr> {
        let peer = peer.to_canonical();
        let is_passed_on = headers.contains_key(FORWARDED_FOR);
        if !self.trusts(peer) {
            if is_passed_on && !is_public(peer) {
                static FIRST: Once = Once::new();
                FIRST.call_once(|| {
                    log_warn!(
                        "a proxy at {peer} is not trusted, so rate limits count all its visitors as one. If it is yours, set {TRUSTED_PROXIES}"
                    );
                });
            }
            return Some(peer);
        }
        if !is_passed_on {
            return None;
        }
        // Each proxy adds who connected to it at the end. Clients can send the
        // header too, so nothing before the first address we do not trust counts.
        let lines = headers.get_all(FORWARDED_FOR).iter();
        let mut client = peer;
        for line in lines.rev() {
            for text in line.to_str().unwrap_or("?").rsplit(',') {
                let Some(ip) = address(text) else {
                    return Some(client);
                };
                client = ip.to_canonical();
                if !self.trusts(client) {
                    return Some(client);
                }
            }
        }
        Some(client)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(trusted: &str, peer: &str, lines: &[&str]) -> Option<String> {
        let mut headers = HeaderMap::new();
        for line in lines {
            headers.append(FORWARDED_FOR, line.parse().unwrap());
        }
        let proxies = Proxies::parse(Some(trusted)).unwrap();
        let client = proxies.client(peer.parse().unwrap(), &headers);
        client.map(|ip| ip.to_string())
    }

    #[test]
    fn only_trusted_proxies_name_the_client() {
        for (trusted, peer, lines, expected) in [
            // Nobody in between.
            ("", "8.8.8.8", &[][..], "8.8.8.8"),
            ("", "8.8.8.8", &["1.1.1.1"], "8.8.8.8"),
            ("", "172.17.0.2", &["1.1.1.1"], "172.17.0.2"),
            // On the same computer.
            ("", "127.0.0.1", &["1.1.1.1"], "1.1.1.1"),
            ("", "::1", &["1.1.1.1"], "1.1.1.1"),
            ("", "::ffff:127.0.0.1", &["::ffff:1.1.1.1"], "1.1.1.1"),
            ("", "127.0.0.1", &["192.168.1.5"], "192.168.1.5"),
            // What a client sends itself comes before what the proxy adds.
            ("", "127.0.0.1", &["2.2.2.2, 1.1.1.1"], "1.1.1.1"),
            ("", "127.0.0.1", &["2.2.2.2", "1.1.1.1"], "1.1.1.1"),
            ("", "127.0.0.1", &["127.0.0.1, 1.1.1.1"], "1.1.1.1"),
            // Several proxies.
            ("", "127.0.0.1", &["1.1.1.1, 10.0.0.5"], "10.0.0.5"),
            ("10.0.0.5", "127.0.0.1", &["1.1.1.1, 10.0.0.5"], "1.1.1.1"),
            ("10.0.0.0/8", "10.9.9.9", &["1.1.1.1,10.0.0.5"], "1.1.1.1"),
            ("9.9.9.9, 10.0.0.0/8", "10.9.9.9", &["1.1.1.1"], "1.1.1.1"),
            ("10.0.0.0/8", "11.0.0.1", &["1.1.1.1"], "11.0.0.1"),
            ("fd00::/8", "fd12::1", &["2001:db8::1"], "2001:db8::1"),
            ("10.0.0.0/8", "10.0.0.1", &["10.0.0.7"], "10.0.0.7"),
            // Other forms, and nonsense.
            ("", "127.0.0.1", &["1.1.1.1:5000"], "1.1.1.1"),
            ("", "127.0.0.1", &["[2001:db8::1]:5000"], "2001:db8::1"),
            ("", "127.0.0.1", &["[2001:db8::1]"], "2001:db8::1"),
            ("", "127.0.0.1", &["1.1.1.1, unknown"], "127.0.0.1"),
            ("", "127.0.0.1", &[""], "127.0.0.1"),
        ] {
            let found = client(trusted, peer, lines);
            assert_eq!(found.as_deref(), Some(expected), "{trusted} {lines:?}");
        }
        assert_eq!(client("", "127.0.0.1", &[]), None);
        assert_eq!(client("10.0.0.5", "10.0.0.5", &[]), None);
    }

    #[test]
    fn proxies_are_addresses_or_networks() {
        for text in ["", " ", "10.0.0.5", "10.0.0.5/8 , ::1,", "fd00::/8"] {
            assert!(Proxies::parse(Some(text)).is_ok(), "{text}");
        }
        for text in [
            "proxy.example",
            "10.0.0.0/33",
            "0.0.0.0/0",
            "::/0",
            "10.0.0.5:80",
            "10.0.0.5 10.0.0.6",
            "10.0.0.0/",
            "*",
        ] {
            let error = Proxies::parse(Some(text)).unwrap_err();
            assert!(error.contains("TRUSTED_PROXIES must be"), "{text}: {error}");
        }
    }
}
