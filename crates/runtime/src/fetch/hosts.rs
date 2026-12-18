//! Which hosts an app may reach, and which addresses a host may have.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::{Host, Url};

const HTTPS: u16 = 443;

/// One entry of the config's `fetch.allow`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Allowed {
    /// As `Url` writes it, with the port if that is not 443.
    pub host: String,
    /// Whether it may be in a private network, and may be used without TLS.
    pub private: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Declared {
    host: String,
    #[serde(default)]
    private: bool,
}

/// What an address is compared by.
fn host_and_port(url: &Url) -> Option<String> {
    let host = url.host_str()?;
    Some(match url.port_or_known_default()? {
        HTTPS => host.into(),
        port => format!("{host}:{port}"),
    })
}

impl Allowed {
    pub fn parse(value: &Value) -> Result<Self, String> {
        let rule = "must be a host such as \"api.example.com\", or { host: \"localhost:9000\", private: true }";
        let Declared { host, private } = match value {
            Value::String(host) => Declared {
                host: host.clone(),
                private: false,
            },
            value => Declared::deserialize(value).map_err(|_| rule.to_string())?,
        };
        let parts = |c: char| matches!(c, '/' | '\\' | '?' | '#' | '@') || c.is_whitespace();
        if host.contains(parts) {
            return Err(format!(
                "{host:?} must be only a host, without \"https://\" or a path"
            ));
        }
        if host.contains('*') {
            return Err(format!(
                "{host:?}: name each host, since there are no wildcards"
            ));
        }
        let url =
            Url::parse(&format!("https://{host}/")).map_err(|_| format!("{host:?} {rule}"))?;
        // Otherwise it would look as if it allowed something else than it does.
        match host_and_port(&url) {
            Some(exact) if exact == host => {}
            Some(exact) => return Err(format!("write {host:?} as {exact:?}")),
            None => return Err(format!("{host:?} {rule}")),
        }
        let is_local = match url.host() {
            Some(Host::Ipv4(ip)) => !is_public(ip.into()),
            Some(Host::Ipv6(ip)) => !is_public(ip.into()),
            Some(Host::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
            None => true,
        };
        if is_local && !private {
            let entry = format!("{{ host: {host:?}, private: true }}");
            return Err(format!(
                "{host:?} is not on the internet. To allow it, write {entry}"
            ));
        }
        Ok(Self { host, private })
    }
}

impl Allowed {
    /// The entry that allows the host of this address.
    pub fn for_url(url: &Url, private: bool) -> Result<Self, String> {
        let host = host_and_port(url).ok_or("the address has no host")?;
        Self::parse(&serde_json::json!({ "host": host, "private": private }))
    }
}

/// The entry that allows this address, or why none does.
pub fn find<'a>(list: &'a [Allowed], url: &Url) -> Result<&'a Allowed, String> {
    if !matches!(url.scheme(), "https" | "http") {
        return Err("the address must start with https://".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("the address must not contain a user name or password".into());
    }
    let host = host_and_port(url).ok_or("the address has no host")?;
    let allowed = list.iter().find(|allowed| allowed.host == host);
    let allowed =
        allowed.ok_or_else(|| format!("{host} is not in \"fetch.allow\" of app.config.ts"))?;
    if url.scheme() != "https" && !allowed.private {
        return Err(format!("{host} must be used with https://"));
    }
    Ok(allowed)
}

/// Whether anyone on the internet could reach this address too. Everything that
/// is reserved, now or for later, counts as private.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let is_private = match ip.octets() {
        // "This" network, private, loopback
        [0 | 10 | 127, ..] => true,
        // Shared by the customers of a provider
        [100, 64..=127, ..] => true,
        // Link-local, with the metadata of most clouds
        [169, 254, ..] => true,
        [172, 16..=31, ..] => true,
        // For protocols, examples, and the old way to IPv6
        [192, 0, 0 | 2, _] | [192, 88, 99, _] => true,
        [192, 168, ..] => true,
        // For measurements and examples
        [198, 18 | 19, ..] | [198, 51, 100, _] | [203, 0, 113, _] => true,
        // Multicast, reserved, broadcast
        [224..=255, ..] => true,
        // Azure's own services for each virtual machine
        [168, 63, 129, 16] => true,
        _ => false,
    };
    !is_private
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if let Some(ip) = ip.to_ipv4_mapped() {
        return is_public_v4(ip);
    }
    let parts = ip.segments();
    match parts {
        // Networks with only IPv6 reach IPv4 addresses through these.
        [0x64, 0xff9b, 0, 0, 0, 0, high, low] => {
            is_public_v4(Ipv4Addr::from((u32::from(high) << 16) | u32::from(low)))
        }
        // For protocols, among them Teredo, which contains IPv4 addresses
        [0x2001, 0..=0x1ff, ..] => false,
        // Examples
        [0x2001, 0xdb8, ..] | [0x3fff, 0..=0xfff, ..] => false,
        // 6to4, which contains IPv4 addresses
        [0x2002, ..] => false,
        // The only part that is used for the internet so far
        [0x2000..=0x3fff, ..] => true,
        _ => false,
    }
}
