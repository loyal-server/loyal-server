//! Sends one request, over a connection of its own. This looks up the address
//! itself, so that the one that was checked is the one that is used. It knows
//! nothing of proxies or redirects.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::time::Duration;

use axum::http::header::{CONNECTION, HOST};
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Bytes, Incoming};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use url::{Host, Url};

use crate::room::Room;

use super::hosts::{Allowed, is_public};
use super::{MAX_RECEIVED, Request, Response, TOO_BUSY, TOO_LARGE, leads_elsewhere};

type Pending<T> = Pin<Box<dyn Future<Output = T> + Send>>;
type Lookup = Box<dyn Fn(String) -> Pending<io::Result<Vec<IpAddr>>> + Send + Sync>;

/// When the next address of a host is tried as well.
const IMPATIENCE: Duration = Duration::from_millis(250);
const MAX_ADDRESSES: usize = 8;
const MAX_HEAD: usize = 64 * 1024;

pub struct Network {
    lookup: Lookup,
    tls: TlsConnector,
}

impl Network {
    pub fn new() -> Self {
        let roots = webpki_roots::TLS_SERVER_ROOTS.iter().cloned().collect();
        let lookup = |host: String| -> Pending<_> {
            Box::pin(async move {
                let found = tokio::net::lookup_host((host, 0)).await?;
                Ok(found.map(|address| address.ip()).collect())
            })
        };
        Self::with(roots, Box::new(lookup))
    }

    pub fn with(roots: RootCertStore, lookup: Lookup) -> Self {
        let mut config = ClientConfig::builder_with_provider(aws_lc_rs::default_provider().into())
            .with_safe_default_protocol_versions()
            .expect("the provider supports them")
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Self {
            lookup,
            tls: Arc::new(config).into(),
        }
    }

    /// The addresses to connect to, all of them checked.
    async fn addresses(&self, url: &Url, allowed: &Allowed) -> Result<Vec<SocketAddr>, String> {
        let found = match url.host() {
            Some(Host::Ipv4(ip)) => vec![ip.into()],
            Some(Host::Ipv6(ip)) => vec![ip.into()],
            Some(Host::Domain(name)) => (self.lookup)(name.into())
                .await
                .map_err(|_| "the host was not found")?,
            None => return Err("the address has no host".into()),
        };
        let port = url
            .port_or_known_default()
            .ok_or("the address has no port")?;
        let usable = |ip: &IpAddr| allowed.private || is_public(*ip);
        let usable = found.iter().copied().filter(usable).take(MAX_ADDRESSES);
        let addresses: Vec<_> = usable.map(|ip| SocketAddr::new(ip, port)).collect();
        match addresses.is_empty() {
            true if found.is_empty() => Err("the host was not found".into()),
            true => Err("it is in a private network, and its entry in \"fetch.allow\" does not have \"private: true\"".into()),
            false => Ok(addresses),
        }
    }

    pub(super) async fn send(
        &self,
        request: &Request,
        allowed: &Allowed,
        room: &mut Room,
    ) -> Result<Response, String> {
        let addresses = self.addresses(&request.url, allowed).await?;
        let stream = connect(addresses).await;
        let stream = stream.map_err(|error| format!("cannot connect: {error}"))?;
        // Requests are sent in one piece, so waiting for more gains nothing.
        let _ = stream.set_nodelay(true);
        if request.url.scheme() != "https" {
            return exchange(stream, request, room).await;
        }
        let name = match request.url.host() {
            Some(Host::Domain(name)) => ServerName::try_from(name.to_string())
                .map_err(|_| "the host is not a valid name")?,
            Some(Host::Ipv4(ip)) => ServerName::IpAddress(IpAddr::from(ip).into()),
            Some(Host::Ipv6(ip)) => ServerName::IpAddress(IpAddr::from(ip).into()),
            None => return Err("the address has no host".into()),
        };
        let stream = self.tls.connect(name, stream).await;
        let stream = stream.map_err(|error| format!("no secure connection: {error}"))?;
        exchange(stream, request, room).await
    }
}

/// Uses the first address that answers.
async fn connect(addresses: Vec<SocketAddr>) -> io::Result<TcpStream> {
    let mut addresses = addresses.into_iter();
    let mut attempts = JoinSet::new();
    let mut failure = io::ErrorKind::NotFound.into();
    loop {
        match addresses.next() {
            Some(address) => drop(attempts.spawn(TcpStream::connect(address))),
            None if attempts.is_empty() => return Err(failure),
            None => {}
        }
        tokio::select! {
            Some(attempt) = attempts.join_next() => match attempt {
                Ok(Ok(stream)) => return Ok(stream),
                Ok(Err(error)) => failure = error,
                Err(error) => failure = error.into(),
            },
            () = tokio::time::sleep(IMPATIENCE), if addresses.len() > 0 => {}
        }
    }
}

async fn exchange(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    request: &Request,
    room: &mut Room,
) -> Result<Response, String> {
    // Names the cause too, such as "connection closed before message completed".
    let failed = |error: hyper::Error| match std::error::Error::source(&error) {
        Some(cause) => format!("the request failed: {error}: {cause}"),
        None => format!("the request failed: {error}"),
    };
    let url = &request.url;
    let target = match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().into(),
    };
    let host = match url.port() {
        Some(port) => format!("{}:{port}", url.host_str().unwrap_or_default()),
        None => url.host_str().unwrap_or_default().into(),
    };
    let mut message = hyper::Request::builder()
        .method(&request.method)
        .uri(target)
        .header(HOST, host)
        // Whoever closes first cannot use the port again for a while, and we have
        // fewer to spare.
        .header(CONNECTION, "close")
        .body(Full::new(request.body.clone()))
        .map_err(|_| "the address has characters that cannot be sent")?;
    message.headers_mut().extend(request.headers.clone());

    let (mut sender, connection) = hyper::client::conn::http1::Builder::new()
        .max_buf_size(MAX_HEAD)
        .handshake(TokioIo::new(stream))
        .await
        .map_err(failed)?;
    let answer = async {
        let (head, body) = sender
            .send_request(message)
            .await
            .map_err(failed)?
            .into_parts();
        let mut response = Response {
            status: head.status,
            headers: head.headers,
            body: Bytes::new(),
        };
        if !leads_elsewhere(&response) {
            response.body = receive(body, room).await?;
        }
        Ok(response)
    };
    // Part of this future, and not a task, so that giving up also ends it.
    let (mut answer, mut connection) = (pin!(answer), pin!(connection));
    let mut is_open = true;
    loop {
        tokio::select! {
            answer = &mut answer => return answer,
            // What it has received can still be read. Its errors also arrive there.
            _ = &mut connection, if is_open => is_open = false,
        }
    }
}

async fn receive(mut body: Incoming, room: &mut Room) -> Result<Bytes, String> {
    if body.size_hint().lower() > MAX_RECEIVED as u64 {
        return Err(TOO_LARGE.into());
    }
    let mut received = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|error| format!("the answer was cut off: {error}"))?;
        let Ok(data) = frame.into_data() else {
            continue;
        };
        if received.len() + data.len() > MAX_RECEIVED {
            return Err(TOO_LARGE.into());
        }
        if !room.take(data.len()) {
            return Err(TOO_BUSY.into());
        }
        received.extend_from_slice(&data);
    }
    Ok(received.into())
}
