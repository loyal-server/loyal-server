//! Who is asking? An agent's client ID is a web address. The document there
//! names the agent and the addresses it may be sent back to.
//!
//! A stranger chooses that address, so fetching it must not reach our network.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;
use url::{Host, Url};

const MAX_DOCUMENT: usize = 16 * 1024;
const KEEP: Duration = Duration::from_secs(300);

#[derive(Clone, Debug, Deserialize)]
pub struct Client {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
    token_endpoint_auth_method: Option<String>,
}

impl Client {
    /// The domain that published the document.
    pub fn host(&self) -> String {
        host(&self.client_id)
    }

    /// Exact, except that programs on the user's computer may use any port.
    pub fn allows(&self, redirect: &str) -> bool {
        let Ok(asked) = Url::parse(redirect) else {
            return false;
        };
        if asked.fragment().is_some() || !asked.username().is_empty() || asked.password().is_some()
        {
            return false;
        }
        self.redirect_uris.iter().any(|known| {
            if is_local(&asked) {
                let Ok(mut known) = Url::parse(known) else {
                    return false;
                };
                let _ = known.set_port(asked.port());
                is_local(&known) && known == asked
            } else {
                asked.scheme() == "https" && known == redirect
            }
        })
    }
}

pub fn host(address: &str) -> String {
    Url::parse(address)
        .ok()
        .and_then(|url| url.host_str().map(String::from))
        .unwrap_or_default()
}

/// Any program on the user's computer can listen here and claim to be any agent.
pub fn is_local(url: &Url) -> bool {
    url.scheme() == "http" && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

/// Looks up clients, and remembers them for a while.
pub struct Clients {
    known: Mutex<HashMap<String, (Client, Instant)>>,
    /// Answers used instead of the network, for tests.
    fixed: HashMap<String, String>,
}

impl Clients {
    pub fn new(fixed: HashMap<String, String>) -> Self {
        Self {
            known: Mutex::default(),
            fixed,
        }
    }

    pub async fn find(&self, id: &str) -> Result<Client, String> {
        if let Some((client, found)) = self.known.lock().unwrap().get(id)
            && found.elapsed() < KEEP
        {
            return Ok(client.clone());
        }
        let url = check_address(id)?;
        let text = match self.fixed.get(id) {
            Some(text) => text.clone(),
            None => fetch(&url).await?,
        };
        let client: Client =
            serde_json::from_str(&text).map_err(|_| "the agent's document is not valid")?;
        if client.client_id != id {
            return Err("the agent's document belongs to another address".into());
        }
        if client
            .token_endpoint_auth_method
            .as_deref()
            .is_some_and(|method| method != "none")
        {
            return Err("agents that use a secret or key are not supported".into());
        }
        let mut known = self.known.lock().unwrap();
        known.retain(|_, (_, found)| found.elapsed() < KEEP);
        known.insert(id.into(), (client.clone(), Instant::now()));
        Ok(client)
    }
}

fn check_address(id: &str) -> Result<Url, String> {
    let url = Url::parse(id).map_err(|_| "the client ID is not a web address")?;
    let plain = url.scheme() == "https"
        && url.port().is_none()
        && url.path() != "/"
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        // Also refuses anything the parser had to tidy up, such as `/../`.
        && url.as_str() == id
        && id.len() <= 500;
    if plain {
        Ok(url)
    } else {
        Err("the client ID is not a plain https address".into())
    }
}

async fn fetch(url: &Url) -> Result<String, String> {
    let unreachable = |_| "the agent's address cannot be reached".to_string();
    let addresses: Vec<SocketAddr> = match url.host().unwrap() {
        Host::Ipv4(ip) => vec![(ip, 443).into()],
        Host::Ipv6(ip) => vec![(ip, 443).into()],
        Host::Domain(name) => {
            tokio::time::timeout(Duration::from_secs(3), tokio::net::lookup_host((name, 443)))
                .await
                .map_err(|_| "the agent's address cannot be reached")?
                .map_err(|_| "the agent's address cannot be reached")?
                .collect()
        }
    };
    if addresses.is_empty() || !addresses.iter().all(|address| is_public(address.ip())) {
        return Err("the agent's address is not on the public internet".into());
    }
    // Connects to the addresses just checked. Looking the name up again could
    // give a different answer.
    let http = reqwest::Client::builder()
        .resolve_to_addrs(url.host_str().unwrap(), &addresses)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(unreachable)?;
    let mut response = http.get(url.clone()).send().await.map_err(unreachable)?;
    if response.status() != 200 {
        return Err(format!(
            "the agent's address answered with {}",
            response.status()
        ));
    }
    let mut body = Vec::new();
    while let Some(part) = response.chunk().await.map_err(unreachable)? {
        body.extend_from_slice(&part);
        if body.len() > MAX_DOCUMENT {
            return Err("the agent's document is too large".into());
        }
    }
    String::from_utf8(body).map_err(|_| "the agent's document is not valid".into())
}

pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(a == 0
                || ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_documentation()
                || a == 100 && (64..128).contains(&b) // shared by internet providers
                || (a, b, c) == (192, 0, 0)
                || (a, b, c) == (192, 88, 99)
                || a == 198 && (18..20).contains(&b) // benchmarking
                || a >= 224) // multicast, reserved, broadcast
        }
        IpAddr::V6(ip) => {
            let part = ip.segments();
            match part {
                // Forms that carry an IPv4 address inside.
                [0x64, 0xff9b, 0, 0, 0, 0, high, low] => is_public(embedded(high, low)),
                [0x2002, high, low, ..] => is_public(embedded(high, low)),
                // Only 2000::/3 is in use on the internet. The exceptions are
                // Teredo and other special blocks, then documentation.
                _ => {
                    part[0] & 0xe000 == 0x2000
                        && !(part[0] == 0x2001 && (part[1] < 0x200 || part[1] == 0xdb8))
                        && part[0] != 0x3fff
                }
            }
        }
    }
}

fn embedded(high: u16, low: u16) -> IpAddr {
    Ipv4Addr::from((high as u32) << 16 | low as u32).into()
}
