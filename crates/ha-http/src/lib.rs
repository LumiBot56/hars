//! The one outbound HTTP client integrations share: HTTP/1.1, TLS with
//! Mozilla's CA roots compiled in (as HA ships `certifi`; no CA files are
//! read, so making a client is cheap and does no I/O), timeouts and a cap
//! on how much of a response is read. Connections are pooled only briefly,
//! so an idle `hars` holds no sockets, and a limit on connections per
//! client can be set (a Hue bridge allows few). Event streams
//! (`text/event-stream`) are read line by line as they arrive.

mod sse;
pub mod stream;
mod tls;

pub use sse::{EventStream, Line};

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, Uri, header::HeaderMap};
use hyper_util::client::legacy::{
    Client as Hyper,
    connect::{HttpConnector, dns::Name},
};
use hyper_util::rt::TokioExecutor;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub use hyper::{Method, StatusCode, header};

/// DNS resolver used by [`HttpConnector`]. When `public_only` is set, every
/// resolved IP is validated against private/loopback/link-local/CGNAT ranges
/// before Hyper connects, so DNS rebinding cannot bypass the policy.
#[derive(Clone, Copy)]
struct Resolver {
    public_only: bool,
}

impl tower_service::Service<Name> for Resolver {
    type Response = std::vec::IntoIter<SocketAddr>;
    type Error = std::io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, name: Name) -> Self::Future {
        let public_only = self.public_only;
        Box::pin(async move {
            let host = name.as_str().trim_matches(['[', ']']);
            if public_only {
                let lower = host.trim().trim_end_matches('.').to_ascii_lowercase();
                if lower == "localhost"
                    || lower.ends_with(".localhost")
                    || lower.ends_with(".local")
                {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!("blocked local host: {host}"),
                    ));
                }
            }
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, 0)).await?.collect();
            if public_only {
                if addrs.is_empty() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::AddrNotAvailable,
                        format!("no addresses resolved for {host}"),
                    ));
                }
                for addr in &addrs {
                    if is_private_ip(addr.ip()) {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            format!("blocked private address {} for host {host}", addr.ip()),
                        ));
                    }
                }
            }
            Ok(addrs.into_iter())
        })
    }
}

fn is_private_ip(ip: std::net::IpAddr) -> bool {
    let ip = match ip {
        std::net::IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, Into::into),
        v4 => v4,
    };
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0b1100_0000) == 64)
        }
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid URL: {0}")]
    Url(String),
    #[error("request failed: {0}")]
    Request(String),
    #[error("timed out after {0:?}")]
    Timeout(Duration),
    #[error("response larger than {0} bytes")]
    TooLarge(usize),
}

/// A response, read in full.
#[derive(Debug)]
pub struct Response {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}

#[derive(Clone)]
pub struct Client {
    inner: Hyper<hyper_rustls::HttpsConnector<HttpConnector<Resolver>>, Full<Bytes>>,
    user_agent: header::HeaderValue,
    headers_timeout: Duration,
    total_timeout: Duration,
    max_body: usize,
    /// At most this many requests (streams included) at once.
    slots: Option<Arc<Semaphore>>,
    /// Headers of the caller's that are credentials too
    /// ([`Builder::credential_header`]).
    credentials: Vec<header::HeaderName>,
    /// Require `https://` and non-private resolved IPs on every hop (initial
    /// URL and every redirect).
    public_https_only: bool,
}

/// aiohttp's `max_redirects`: the 10th redirect is an error.
const MAX_REDIRECTS: usize = 10;

/// What aiohttp 3.13.5 (`ClientSession._request`) takes out of a request
/// when a redirect leaves its origin.
const CREDENTIALS: [header::HeaderName; 3] = [
    header::AUTHORIZATION,
    header::COOKIE,
    header::PROXY_AUTHORIZATION,
];

/// A URL's origin as yarl 1.24.2's `URL.origin()` compares it: the scheme,
/// the host and the port as written. yarl compares the text, so a default
/// port that is spelled out (`https://a:443`) is another origin than none
/// (`https://a`); an IPv6 address is the same however it is spelled.
fn origin(uri: &Uri) -> (Option<String>, Option<String>, Option<u16>) {
    let host = uri.host().map(|host| {
        host.strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .and_then(|h| h.parse::<std::net::Ipv6Addr>().ok())
            .map_or_else(|| host.to_ascii_lowercase(), |ip| ip.to_string())
    });
    (
        uri.scheme_str().map(str::to_ascii_lowercase),
        host,
        uri.port_u16(),
    )
}

/// A redirect's `Location` for an error: without its query or fragment,
/// which can hold a signature or a token and end up in a log.
fn location_for_error(location: &str) -> String {
    let end = location.find(['?', '#']).unwrap_or(location.len());
    location[..end].to_owned()
}

/// How a [`Client`] is made.
pub struct Builder {
    user_agent: String,
    verify_tls: bool,
    max_connections: Option<usize>,
    keepalive: bool,
    credentials: Vec<header::HeaderName>,
    public_https_only: bool,
}

impl Builder {
    /// Accept any server certificate, as HA does for a Hue bridge
    /// (`ssl=False`): its certificate is self-signed by the bridge maker's
    /// own CA. The handshake's signatures are still checked.
    pub fn danger_accept_any_certificate(mut self) -> Self {
        self.verify_tls = false;
        self
    }

    /// At most `n` requests in flight; an open event stream holds one.
    pub fn max_connections(mut self, n: usize) -> Self {
        self.max_connections = Some(n);
        self
    }

    /// TCP keepalive on its connections (30 s idle, then 3 probes 10 s
    /// apart): a silently dead peer is noticed by the kernel, with no
    /// timer in `hars`.
    pub fn tcp_keepalive(mut self) -> Self {
        self.keepalive = true;
        self
    }

    /// A header that carries a credential under a name of the service's
    /// own (a Hue bridge's `hue-application-key`): like `Authorization`,
    /// it is not sent on when a redirect leaves the origin. aiohttp knows
    /// only the standard names, so there HA would send it on.
    pub fn credential_header(mut self, name: header::HeaderName) -> Self {
        self.credentials.push(name);
        self
    }

    /// Require `https://` and reject loopback/private/link-local hosts (after
    /// DNS resolution) on both the initial request and every redirect hop.
    pub fn public_https_only(mut self) -> Self {
        self.public_https_only = true;
        self
    }

    pub fn build(self) -> Result<Client, Error> {
        let mut http = HttpConnector::new_with_resolver(Resolver {
            public_only: self.public_https_only,
        });
        http.enforce_http(false);
        if self.keepalive {
            http.set_keepalive(Some(Duration::from_secs(30)));
            http.set_keepalive_interval(Some(Duration::from_secs(10)));
            http.set_keepalive_retries(Some(3));
        }
        let https = if self.verify_tls {
            hyper_rustls::HttpsConnectorBuilder::new().with_webpki_roots()
        } else {
            let config = tls::accept_any().map_err(|e| Error::Request(e.to_string()))?;
            hyper_rustls::HttpsConnectorBuilder::new().with_tls_config(config)
        }
        .https_or_http()
        .enable_http1()
        .wrap_connector(http);
        let inner = Hyper::builder(TokioExecutor::new())
            // Don't keep connections open between the (rare) requests. The
            // pool needs a timer to close idle ones at all.
            .pool_timer(hyper_util::rt::TokioTimer::new())
            .pool_idle_timeout(Duration::from_secs(5))
            .pool_max_idle_per_host(1)
            .build(https);
        Ok(Client {
            inner,
            user_agent: header::HeaderValue::from_str(&self.user_agent)
                .map_err(|e| Error::Request(e.to_string()))?,
            headers_timeout: Duration::from_secs(30),
            total_timeout: Duration::from_secs(300),
            max_body: 4 * 1024 * 1024,
            slots: self.max_connections.map(|n| Arc::new(Semaphore::new(n))),
            credentials: self.credentials,
            public_https_only: self.public_https_only,
        })
    }
}

impl Client {
    /// `user_agent` identifies `hars` to the services it calls (api.met.no
    /// requires one). Timeouts are HA's: 30 s until the response headers
    /// (pyMetno's own timeout, redirects included), 300 s for everything
    /// (aiohttp's session default).
    pub fn new(user_agent: &str) -> Result<Self, Error> {
        Self::builder(user_agent).build()
    }

    pub fn builder(user_agent: &str) -> Builder {
        Builder {
            user_agent: user_agent.to_owned(),
            verify_tls: true,
            max_connections: None,
            keepalive: false,
            credentials: Vec::new(),
            public_https_only: false,
        }
    }

    /// How long to wait for the response headers, and for the whole
    /// exchange.
    pub fn with_timeouts(mut self, headers: Duration, total: Duration) -> Self {
        self.headers_timeout = headers;
        self.total_timeout = total;
        self
    }

    /// Override the maximum response body size in bytes (default: 4 MiB).
    pub fn with_max_body(mut self, max_body: usize) -> Self {
        self.max_body = max_body;
        self
    }

    /// A slot to make a request in, if connections are limited.
    async fn slot(&self) -> Option<OwnedSemaphorePermit> {
        match &self.slots {
            Some(s) => s.clone().acquire_owned().await.ok(),
            None => None,
        }
    }

    /// `GET url` with extra headers, following redirects as aiohttp does
    /// (the 10th is an error; one to another origin takes no
    /// `Authorization`, `Cookie` or `Proxy-Authorization` with it) and
    /// refusing one from a public host to a loopback or unspecified
    /// address, as HA's SSRF guard. The body is capped in size.
    pub async fn get(
        &self,
        url: &str,
        headers: &[(header::HeaderName, String)],
    ) -> Result<Response, Error> {
        self.request(Method::GET, url, headers, None).await
    }

    /// `PUT url` with a JSON body (sent as `application/json`).
    pub async fn put_json(
        &self,
        url: &str,
        headers: &[(header::HeaderName, String)],
        body: &serde_json::Value,
    ) -> Result<Response, Error> {
        let body = serde_json::to_vec(body).map_err(|e| Error::Request(e.to_string()))?;
        self.request(Method::PUT, url, headers, Some(body.into()))
            .await
    }

    fn build_request(
        &self,
        method: &Method,
        uri: &Uri,
        headers: &[(header::HeaderName, String)],
        body: Option<&Bytes>,
    ) -> Result<Request<Full<Bytes>>, Error> {
        let mut req = Request::builder()
            .method(method.clone())
            .uri(uri.clone())
            .header(header::USER_AGENT, self.user_agent.clone());
        if body.is_some() {
            req = req.header(header::CONTENT_TYPE, "application/json");
        }
        let mut req = req
            .body(Full::new(body.cloned().unwrap_or_default()))
            .map_err(|e| Error::Request(e.to_string()))?;
        for (name, value) in headers {
            let value =
                header::HeaderValue::from_str(value).map_err(|e| Error::Request(e.to_string()))?;
            req.headers_mut().insert(name.clone(), value);
        }
        Ok(req)
    }

    /// Send and follow redirects until a final response's headers.
    async fn send(
        &self,
        method: Method,
        url: &str,
        headers: &[(header::HeaderName, String)],
        body: Option<Bytes>,
        headers_by: tokio::time::Instant,
    ) -> Result<hyper::Response<hyper::body::Incoming>, Error> {
        let mut uri: Uri = url.parse().map_err(|_| Error::Url(url.to_owned()))?;
        let mut method = method;
        let mut body = body;
        let mut redirects = 0;
        let mut headers = std::borrow::Cow::Borrowed(headers);
        loop {
            if self.public_https_only {
                if !uri
                    .scheme_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case("https"))
                {
                    return Err(Error::Request("only https:// URLs are allowed".into()));
                }
                // Hyper's `HttpConnector` bypasses `Resolver` for IP literals,
                // so validate literal IPs here on every hop (initial + redirects).
                if let Some(host) = uri.host()
                    && let Ok(ip) = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>()
                    && is_private_ip(ip)
                {
                    return Err(Error::Request(format!("blocked private address: {ip}")));
                }
            }
            let req = self.build_request(&method, &uri, &headers, body.as_ref())?;
            let res = tokio::time::timeout_at(headers_by, self.inner.request(req))
                .await
                .map_err(|_| Error::Timeout(self.headers_timeout))?
                .map_err(|e| Error::Request(e.to_string()))?;
            let location = res
                .headers()
                .get(header::LOCATION)
                .and_then(|l| l.to_str().ok());
            let status = res.status().as_u16();
            let redirect = matches!(status, 301 | 302 | 303 | 307 | 308);
            let Some(location) = location.filter(|_| redirect) else {
                return Ok(res);
            };
            redirects += 1;
            if redirects >= MAX_REDIRECTS {
                return Err(Error::Request(format!("{MAX_REDIRECTS} redirects")));
            }
            let next =
                resolve(&uri, location).ok_or_else(|| Error::Url(location_for_error(location)))?;
            // HA's guard, per hop: a redirect from a host that isn't
            // blocked may not lead to one that is. Name lookups count
            // against the headers deadline.
            let check = async { !blocked(&uri).await && blocked(&next).await };
            if tokio::time::timeout_at(headers_by, check)
                .await
                .map_err(|_| Error::Timeout(self.headers_timeout))?
            {
                return Err(Error::Request(format!(
                    "redirect to a blocked address: {}",
                    next.host().unwrap_or_default()
                )));
            }
            // aiohttp: a 303 (but for HEAD), and a 301/302 after a POST,
            // become a GET without a body; anything else is repeated.
            if (status == 303 && method != Method::HEAD)
                || (matches!(status, 301 | 302) && method == Method::POST)
            {
                method = Method::GET;
                body = None;
            }
            // aiohttp: a redirect to another origin takes no credentials
            // with it, on that hop or any after it (a token must not reach
            // whatever host a compromised or mistaken server names).
            let credential = |name: &header::HeaderName| {
                CREDENTIALS.contains(name) || self.credentials.contains(name)
            };
            if origin(&uri) != origin(&next) && headers.iter().any(|(name, _)| credential(name)) {
                headers.to_mut().retain(|(name, _)| !credential(name));
            }
            uri = next;
        }
    }

    /// One request: headers within the headers timeout, the whole exchange
    /// within the total one, the body capped.
    pub async fn request(
        &self,
        method: Method,
        url: &str,
        headers: &[(header::HeaderName, String)],
        body: Option<Bytes>,
    ) -> Result<Response, Error> {
        let start = tokio::time::Instant::now();
        let total_by = start + self.total_timeout;
        let headers_by = (start + self.headers_timeout).min(total_by);
        let _slot = tokio::time::timeout_at(total_by, self.slot())
            .await
            .map_err(|_| Error::Timeout(self.total_timeout))?;
        let res = self.send(method, url, headers, body, headers_by).await?;
        let (parts, body) = res.into_parts();
        let body = tokio::time::timeout_at(total_by, Limited::new(body, self.max_body).collect())
            .await
            .map_err(|_| Error::Timeout(self.total_timeout))?
            .map_err(|e| {
                if e.downcast_ref::<http_body_util::LengthLimitError>()
                    .is_some()
                {
                    Error::TooLarge(self.max_body)
                } else {
                    Error::Request(e.to_string())
                }
            })?
            .to_bytes();
        Ok(Response {
            status: parts.status,
            headers: parts.headers,
            body,
        })
    }

    /// `GET url` as an event stream: the headers within the headers
    /// timeout, then lines as they come, with no time limit (pair it with
    /// [`Builder::tcp_keepalive`]). The stream holds a connection slot.
    pub async fn stream(
        &self,
        url: &str,
        headers: &[(header::HeaderName, String)],
    ) -> Result<EventStream, Error> {
        let headers_by = tokio::time::Instant::now() + self.headers_timeout;
        let slot = tokio::time::timeout_at(headers_by, self.slot())
            .await
            .map_err(|_| Error::Timeout(self.headers_timeout))?;
        let res = self
            .send(Method::GET, url, headers, None, headers_by)
            .await?;
        let (parts, body) = res.into_parts();
        Ok(EventStream::new(parts.status, parts.headers, body, slot))
    }
}

/// A redirect's `Location`, resolved against the URL that answered with
/// it (RFC 3986 section 5.2). The fragment is dropped: it is never sent.
fn resolve(base: &Uri, location: &str) -> Option<Uri> {
    let r = location.split('#').next().unwrap_or_default();
    // A scheme: a letter, then letters, digits or `+-.`, then `:`.
    let has_scheme = r.find(':').is_some_and(|i| {
        r.as_bytes()[0].is_ascii_alphabetic()
            && r[..i]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    });
    let scheme = base.scheme_str()?;
    let absolute = if has_scheme {
        Some(r.to_owned())
    } else {
        r.strip_prefix("//")
            .map(|rest| format!("{scheme}://{rest}"))
    };
    if let Some(absolute) = absolute {
        // Its own path still loses its dot segments.
        let uri: Uri = absolute.parse().ok()?;
        let (Some(scheme), Some(authority)) = (uri.scheme_str(), uri.authority()) else {
            return Some(uri);
        };
        let query = uri.query().map_or(String::new(), |q| format!("?{q}"));
        let path = remove_dot_segments(uri.path());
        return format!("{scheme}://{authority}{path}{query}").parse().ok();
    }
    let authority = base.authority()?;
    let (path, query) = match r.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (r, None),
    };
    let (path, query) = if path.is_empty() {
        (base.path().to_owned(), query.or(base.query()))
    } else if path.starts_with('/') {
        (remove_dot_segments(path), query)
    } else {
        let dir = base.path().rsplit_once('/').map_or("", |(d, _)| d);
        (remove_dot_segments(&format!("{dir}/{path}")), query)
    };
    let query = query.map_or(String::new(), |q| format!("?{q}"));
    format!("{scheme}://{authority}{path}{query}").parse().ok()
}

/// RFC 3986 section 5.2.4, for an absolute path.
fn remove_dot_segments(path: &str) -> String {
    let segments: Vec<&str> = path.split('/').skip(1).collect();
    let last = segments.len().saturating_sub(1);
    let mut out: Vec<&str> = Vec::new();
    for (i, seg) in segments.iter().enumerate() {
        match *seg {
            "." | ".." => {
                if *seg == ".." {
                    out.pop();
                }
                // A trailing dot segment leaves the path ending in `/`.
                if i == last {
                    out.push("");
                }
            }
            s => out.push(s),
        }
    }
    format!("/{}", out.join("/"))
}

/// HA's `_async_is_blocked_host`: `localhost` (or a `.localhost` name,
/// trailing dot ignored), a loopback or unspecified address, or a name
/// that resolves to one. A name that doesn't resolve isn't blocked.
async fn blocked(uri: &Uri) -> bool {
    let Some(host) = uri.host() else {
        return false;
    };
    let host = host.trim_matches(['[', ']']);
    let name = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if name == "localhost" || name.ends_with(".localhost") {
        return true;
    }
    let bad = |ip: std::net::IpAddr| {
        let ip = match ip {
            std::net::IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, Into::into),
            v4 => v4,
        };
        ip.is_loopback() || ip.is_unspecified()
    };
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return bad(ip);
    }
    match tokio::net::lookup_host((host, 0)).await {
        Ok(mut addrs) => addrs.any(|a| bad(a.ip())),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A one-shot HTTP server: returns what it received and answers with
    /// `reply`.
    async fn serve_once(reply: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/path?q=1", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = s.read(&mut buf).await.unwrap();
            s.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&buf[..n]).into_owned()
        });
        (url, task)
    }

    #[tokio::test]
    async fn sends_the_user_agent_and_headers_and_reads_the_body() {
        let (url, server) =
            serve_once("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nExpires: Thu, 01 Jan 2026 00:00:00 GMT\r\n\r\nhello").await;
        let client = Client::new("hars/0.1 test").unwrap();
        let res = client
            .get(
                &url,
                &[(
                    header::IF_MODIFIED_SINCE,
                    "Wed, 31 Dec 2025 00:00:00 GMT".into(),
                )],
            )
            .await
            .unwrap();
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(&res.body[..], b"hello");
        assert_eq!(
            res.headers[header::EXPIRES],
            "Thu, 01 Jan 2026 00:00:00 GMT"
        );
        let request = server.await.unwrap().to_lowercase();
        assert!(request.starts_with("get /path?q=1 http/1.1"), "{request}");
        assert!(request.contains("user-agent: hars/0.1 test"));
        assert!(request.contains("if-modified-since: wed, 31 dec 2025 00:00:00 gmt"));
    }

    #[tokio::test]
    async fn times_out_and_caps_the_body() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        // Accepts but never answers.
        let _hold = tokio::spawn(async move {
            let (_s, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(60)).await;
        });
        let client = Client::new("t")
            .unwrap()
            .with_timeouts(Duration::from_millis(200), Duration::from_secs(5));
        assert!(matches!(
            client.get(&url, &[]).await,
            Err(Error::Timeout(_))
        ));

        let (url, _server) =
            serve_once("HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n0123456789").await;
        let mut client = Client::new("t").unwrap();
        client.max_body = 4;
        assert!(matches!(
            client.get(&url, &[]).await,
            Err(Error::TooLarge(4))
        ));
    }

    /// Headers in time, then the body slower than the headers timeout but
    /// within the total: that works (as in HA); past the total it doesn't.
    #[tokio::test]
    async fn the_body_has_the_total_timeout() {
        async fn slow(delay: Duration) -> String {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/", listener.local_addr().unwrap());
            tokio::spawn(async move {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let _ = s.read(&mut buf).await.unwrap();
                s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nab")
                    .await
                    .unwrap();
                tokio::time::sleep(delay).await;
                let _ = s.write_all(b"cd").await;
            });
            url
        }
        let client = Client::new("t")
            .unwrap()
            .with_timeouts(Duration::from_millis(100), Duration::from_millis(1500));
        let res = client
            .get(&slow(Duration::from_millis(400)).await, &[])
            .await
            .unwrap();
        assert_eq!(&res.body[..], b"abcd");
        let client = client.with_timeouts(Duration::from_millis(100), Duration::from_millis(300));
        assert!(matches!(
            client.get(&slow(Duration::from_secs(5)).await, &[]).await,
            Err(Error::Timeout(_))
        ));
    }

    /// A server answering each request from `replies` in turn; returns the
    /// request lines it saw.
    async fn serve(replies: Vec<String>) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let mut seen = Vec::new();
            for reply in replies {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = s.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                seen.push(req.lines().next().unwrap_or_default().to_owned());
                s.write_all(reply.as_bytes()).await.unwrap();
            }
            seen
        });
        (base, task)
    }

    #[tokio::test]
    async fn follows_redirects() {
        let moved = |to: &str| {
            format!(
                "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
        };
        let ok = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_owned();
        let (base, server) = serve(vec![moved("/b/c?x=1"), moved("d"), ok]).await;
        let client = Client::new("t").unwrap();
        let res = client.get(&format!("{base}/a"), &[]).await.unwrap();
        assert_eq!((res.status, &res.body[..]), (StatusCode::OK, &b"ok"[..]));
        assert_eq!(
            server.await.unwrap(),
            [
                "GET /a HTTP/1.1",
                "GET /b/c?x=1 HTTP/1.1",
                "GET /b/d HTTP/1.1"
            ]
        );

        // 9 redirects are followed; the 10th is an error, as aiohttp.
        let mut replies: Vec<String> = (0..9).map(|_| moved("/again")).collect();
        replies
            .push("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_owned());
        let (base, _server) = serve(replies).await;
        assert!(client.get(&format!("{base}/a"), &[]).await.is_ok());
        let (base, _server) = serve((0..10).map(|_| moved("/again")).collect()).await;
        assert!(matches!(
            client.get(&format!("{base}/a"), &[]).await,
            Err(Error::Request(e)) if e.contains("redirects")
        ));
    }

    #[tokio::test]
    async fn redirects_resolve_and_blocked_hosts_are_spotted() {
        // RFC 3986 section 5.4's examples.
        let base: Uri = "http://a/b/c/d;p?q".parse().unwrap();
        for (r, want) in [
            ("g", "http://a/b/c/g"),
            ("./g", "http://a/b/c/g"),
            ("g/", "http://a/b/c/g/"),
            ("/g", "http://a/g"),
            ("//g", "http://g/"),
            ("?y", "http://a/b/c/d;p?y"),
            ("g?y", "http://a/b/c/g?y"),
            ("#s", "http://a/b/c/d;p?q"),
            ("", "http://a/b/c/d;p?q"),
            (".", "http://a/b/c/"),
            ("./", "http://a/b/c/"),
            ("..", "http://a/b/"),
            ("../", "http://a/b/"),
            ("../g", "http://a/b/g"),
            ("../..", "http://a/"),
            ("../../g", "http://a/g"),
            ("../../../g", "http://a/g"),
            ("/./g", "http://a/g"),
            ("/../g", "http://a/g"),
            ("g.", "http://a/b/c/g."),
            ("..g", "http://a/b/c/..g"),
            ("./../g", "http://a/b/g"),
            ("g/./h", "http://a/b/c/g/h"),
            ("g/../h", "http://a/b/c/h"),
            ("https://other.example/x?y", "https://other.example/x?y"),
            (
                "https://other.example/x/../f?y",
                "https://other.example/f?y",
            ),
            ("//other.example/x/./../f", "http://other.example/f"),
        ] {
            let got = resolve(&base, r).map(|u| u.to_string());
            assert_eq!(got.as_deref(), Some(want), "{r:?}");
        }
        for (u, is) in [
            ("http://localhost:8123/", true),
            ("http://LOCALHOST./", true),
            ("http://foo.localhost/", true),
            ("http://127.0.0.2/", true),
            ("http://127.1/", true),
            ("http://0.0.0.0/", true),
            ("http://[::1]/", true),
            ("http://[::ffff:127.0.0.1]/", true),
            ("http://10.0.0.2/", false),
            ("http://does-not-resolve.invalid/", false),
        ] {
            assert_eq!(blocked(&u.parse().unwrap()).await, is, "{u}");
        }
    }

    #[tokio::test]
    async fn a_public_host_may_not_redirect_to_loopback() {
        // Served on a non-loopback address of this machine, if it has one.
        let Some(ip) = std::net::UdpSocket::bind("0.0.0.0:0")
            .and_then(|s| s.connect("192.0.2.1:9").map(|()| s))
            .and_then(|s| s.local_addr())
            .ok()
            .map(|a| a.ip())
            .filter(|ip| !ip.is_loopback() && !ip.is_unspecified())
        else {
            return;
        };
        /// Answers each connection with a redirect to `to(n)`.
        async fn redirector(
            listener: tokio::net::TcpListener,
            to: impl Fn(usize) -> String + Send + 'static,
        ) {
            for n in 0.. {
                let Ok((mut s, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = vec![0u8; 4096];
                let _ = s.read(&mut buf).await;
                let reply = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    to(n)
                );
                let _ = s.write_all(reply.as_bytes()).await;
            }
        }
        let Ok(public) = tokio::net::TcpListener::bind((ip, 0)).await else {
            return;
        };
        let local = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (public_at, local_port) = (
            public.local_addr().unwrap(),
            local.local_addr().unwrap().port(),
        );
        // The public host sends everyone to `127.1` (loopback, spelt so
        // only a name lookup sees it); the local one sends its first
        // visitor to the public host.
        tokio::spawn(redirector(public, move |_| {
            format!("http://127.1:{local_port}/")
        }));
        tokio::spawn(redirector(local, move |_| format!("http://{public_at}/")));
        let client = Client::new("t").unwrap();
        let blocked = |r: Result<Response, Error>| matches!(r, Err(Error::Request(e)) if e.contains("blocked"));
        assert!(blocked(
            client.get(&format!("http://{public_at}/"), &[]).await
        ));
        // Loopback to public is allowed, but the public host's redirect
        // back to loopback is not: each hop is judged by its own origin.
        assert!(blocked(
            client
                .get(&format!("http://127.0.0.1:{local_port}/"), &[])
                .await
        ));
    }

    /// A server that answers each connection with `reply`, keeping what it
    /// received.
    async fn serve_each(reply: String, n: usize) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let mut seen = Vec::new();
            for _ in 0..n {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 8192];
                let k = s.read(&mut buf).await.unwrap();
                seen.push(String::from_utf8_lossy(&buf[..k]).into_owned());
                s.write_all(reply.as_bytes()).await.unwrap();
            }
            seen
        });
        (base, task)
    }

    #[tokio::test]
    async fn puts_json() {
        let ok = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_owned();
        let (base, server) = serve_each(ok, 1).await;
        let client = Client::new("t").unwrap();
        let res = client
            .put_json(
                &format!("{base}/clip/v2/resource/light/1"),
                &[],
                &serde_json::json!({"on": {"on": true}}),
            )
            .await
            .unwrap();
        assert_eq!(res.status, StatusCode::OK);
        let req = server.await.unwrap().remove(0);
        assert!(
            req.starts_with("PUT /clip/v2/resource/light/1 HTTP/1.1"),
            "{req}"
        );
        assert!(
            req.to_lowercase()
                .contains("content-type: application/json")
        );
        assert!(req.ends_with(r#"{"on":{"on":true}}"#), "{req}");
    }

    #[tokio::test]
    async fn streams_lines_as_they_come() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/eventstream/clip/v2",
            listener.local_addr().unwrap()
        );
        let (more_tx, mut more_rx) = tokio::sync::mpsc::channel::<&'static [u8]>(4);
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = s.read(&mut buf).await.unwrap();
            s.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
            while let Some(chunk) = more_rx.recv().await {
                s.write_all(chunk).await.unwrap();
            }
        });
        let client = Client::builder("t").tcp_keepalive().build().unwrap();
        more_tx.send(b": hi\n\nid: 17:0\nda").await.unwrap();
        let mut stream = client.stream(&url, &[]).await.unwrap();
        assert_eq!(stream.status, StatusCode::OK);
        let line = |k: &str, v: &str| {
            Some(Line {
                key: k.into(),
                value: v.into(),
            })
        };
        assert_eq!(stream.next_line().await.unwrap(), line("", " hi"));
        assert_eq!(stream.next_line().await.unwrap(), line("id", " 17:0"));
        // The rest of a line split across reads, then lines without `:`.
        more_tx.send(b"ta: [1]\r\nno colon here\n\n").await.unwrap();
        assert_eq!(stream.next_line().await.unwrap(), line("data", " [1]"));
        drop(more_tx);
        assert_eq!(stream.next_line().await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_line_too_long_is_an_error() {
        let body = "x".repeat(sse::MAX_LINE + 1);
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let (base, _server) = serve_each(reply, 1).await;
        let client = Client::new("t").unwrap();
        let mut stream = client.stream(&base, &[]).await.unwrap();
        assert!(matches!(stream.next_line().await, Err(Error::TooLarge(_))));
    }

    #[tokio::test]
    async fn a_held_stream_uses_a_connection_slot() {
        let reply = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned();
        let (base, _server) = serve_each(reply, 2).await;
        let client = Client::builder("t").max_connections(1).build().unwrap();
        let stream = client.stream(&base, &[]).await.unwrap();
        let client2 = client.clone();
        let url = base.clone();
        let get = tokio::spawn(async move { client2.get(&url, &[]).await.map(|r| r.status) });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!get.is_finished(), "waits for the slot");
        drop(stream);
        assert_eq!(get.await.unwrap().unwrap(), StatusCode::OK);
    }

    #[tokio::test]
    async fn bridge_mode_accepts_a_self_signed_certificate() {
        use rustls::pki_types::pem::PemObject;
        use rustls::pki_types::{CertificateDer, PrivateKeyDer};
        let cert = CertificateDer::from_pem_slice(include_bytes!("testdata/cert.pem")).unwrap();
        let key = PrivateKeyDer::from_pem_slice(include_bytes!("testdata/key.pem")).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("https://{}/api/config", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let (s, _) = listener.accept().await.unwrap();
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    // The verifying client gives up during the handshake.
                    let Ok(mut s) = acceptor.accept(s).await else {
                        return;
                    };
                    let mut buf = vec![0u8; 4096];
                    let _ = s.read(&mut buf).await;
                    let _ = s
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        )
                        .await;
                    let _ = s.shutdown().await;
                });
            }
        });
        let verifying = Client::new("t").unwrap();
        assert!(matches!(
            verifying.get(&url, &[]).await,
            Err(Error::Request(_))
        ));
        let bridge = Client::builder("t")
            .danger_accept_any_certificate()
            .build()
            .unwrap();
        let res = bridge.get(&url, &[]).await.unwrap();
        assert_eq!(&res.body[..], b"ok");
    }

    /// Against a real Hue bridge, read-only and unauthenticated:
    /// `HARS_TEST_HUE_HOST=<ip> cargo test -p ha-http -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn a_real_bridge_answers_in_bridge_mode() {
        let host = std::env::var("HARS_TEST_HUE_HOST").expect("HARS_TEST_HUE_HOST");
        let bridge = Client::builder("hars-test")
            .danger_accept_any_certificate()
            .build()
            .unwrap();
        let res = bridge
            .get(&format!("https://{host}/api/config"), &[])
            .await
            .unwrap();
        assert_eq!(res.status, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&res.body).unwrap();
        assert!(v["bridgeid"].is_string(), "{v}");
    }

    #[tokio::test]
    async fn redirects_change_the_method_as_aiohttp() {
        let moved = |code: &str| {
            format!(
                "HTTP/1.1 {code}\r\nLocation: /next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
        };
        let ok = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned();
        let client = Client::new("t").unwrap();
        let body = Some(Bytes::from_static(b"{}"));
        for (method, code, want) in [
            (Method::POST, "302 Found", "GET /next HTTP/1.1"),
            (Method::POST, "301 Moved", "GET /next HTTP/1.1"),
            (Method::PUT, "302 Found", "PUT /next HTTP/1.1"),
            (Method::PUT, "303 See Other", "GET /next HTTP/1.1"),
            (Method::PUT, "307 Temporary", "PUT /next HTTP/1.1"),
        ] {
            let (base, server) = serve(vec![moved(code), ok.clone()]).await;
            let res = client
                .request(method.clone(), &format!("{base}/a"), &[], body.clone())
                .await
                .unwrap();
            assert_eq!(res.status, StatusCode::OK);
            assert_eq!(server.await.unwrap()[1], want, "{method} after {code}");
        }
    }

    /// A request's head, lower-cased: everything up to the blank line,
    /// however many reads it arrives in.
    async fn read_head(s: &mut tokio::net::TcpStream) -> String {
        let mut head = Vec::new();
        let mut buf = [0u8; 1024];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = s.read(&mut buf).await.unwrap();
            assert!(n > 0, "the request ended before its head did");
            head.extend_from_slice(&buf[..n]);
        }
        String::from_utf8_lossy(&head).to_lowercase()
    }

    /// A server answering each request from `replies` in turn (`{to}` in a
    /// reply is `to`); returns each request's head, lower-cased.
    async fn serve_heads(replies: Vec<String>) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let mut seen = Vec::new();
            for reply in replies {
                let (mut s, _) = listener.accept().await.unwrap();
                seen.push(read_head(&mut s).await);
                s.write_all(reply.as_bytes()).await.unwrap();
            }
            seen
        });
        (base, task)
    }

    /// A header the caller named as a credential
    /// ([`Builder::credential_header`]) stays within the origin too, where
    /// one aiohttp doesn't know by name is sent on.
    #[tokio::test]
    async fn a_named_credential_header_does_not_cross_origins() {
        let moved = |to: &str| {
            format!(
                "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
        };
        let ok = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned();
        let key = header::HeaderName::from_static("hue-application-key");
        let headers = [(key.clone(), "the-key".to_owned())];
        let client = Client::builder("t").credential_header(key).build().unwrap();
        // Within the origin it is sent again.
        let (base, server) = serve_heads(vec![moved("/next"), ok.clone()]).await;
        client.get(&format!("{base}/a"), &headers).await.unwrap();
        assert!(server.await.unwrap()[1].contains("the-key"));
        // To another origin it is not.
        let (second, second_server) = serve_heads(vec![ok.clone()]).await;
        let (first, first_server) = serve_heads(vec![moved(&format!("{second}/there"))]).await;
        client.get(&format!("{first}/a"), &headers).await.unwrap();
        assert!(first_server.await.unwrap()[0].contains("the-key"));
        let there = &second_server.await.unwrap()[0];
        assert!(there.starts_with("get /there "), "{there}");
        assert!(
            !there.contains("the-key"),
            "the key crossed origins:\n{there}"
        );
    }

    /// aiohttp 3.13.5: a redirect to another origin (here another port)
    /// gets no `Authorization`, `Cookie` or `Proxy-Authorization`, and
    /// they don't come back on a later hop; other headers go on, and a
    /// redirect within the origin keeps everything.
    #[tokio::test]
    async fn a_redirect_to_another_origin_takes_no_credentials() {
        let moved = |to: &str| {
            format!(
                "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
        };
        let ok = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned();
        let name = |n: &'static str| header::HeaderName::from_static(n);
        let headers = [
            (header::AUTHORIZATION, "the-token".to_owned()),
            (header::COOKIE, "session=the-cookie".to_owned()),
            (header::PROXY_AUTHORIZATION, "Basic the-proxy".to_owned()),
            (name("sign"), "the-signature".to_owned()),
        ];
        let client = Client::new("t").unwrap();
        let secret = |head: &str| {
            ["the-token", "the-cookie", "the-proxy"]
                .iter()
                .any(|s| head.contains(s))
        };

        // Within the origin: everything is sent again.
        let (base, server) = serve_heads(vec![moved("/next"), ok.clone()]).await;
        client.get(&format!("{base}/a"), &headers).await.unwrap();
        let seen = server.await.unwrap();
        assert!(seen[1].starts_with("get /next "));
        for value in ["the-token", "the-cookie", "the-proxy", "the-signature"] {
            assert!(
                seen[1].contains(value),
                "{value} wasn't sent within the origin"
            );
        }

        // To another origin, then back to the first: the credentials stop
        // at the first hop and stay off.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let second = format!("http://{}", listener.local_addr().unwrap());
        let (first, first_server) =
            serve_heads(vec![moved(&format!("{second}/there")), ok.clone()]).await;
        let back = moved(&format!("{first}/back"));
        let second_server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let head = read_head(&mut s).await;
            s.write_all(back.as_bytes()).await.unwrap();
            head
        });
        let res = client.get(&format!("{first}/a"), &headers).await.unwrap();
        assert_eq!(res.status, StatusCode::OK);
        let there = second_server.await.unwrap();
        assert!(there.starts_with("get /there "), "{there}");
        assert!(!secret(&there), "a credential crossed origins:\n{there}");
        assert!(there.contains("sign: the-signature"), "{there}");
        let seen = first_server.await.unwrap();
        assert!(secret(&seen[0]), "the first request carries them");
        assert!(seen[1].starts_with("get /back "));
        assert!(!secret(&seen[1]), "a credential came back:\n{}", seen[1]);
    }

    /// Each pair with what `URL(a).origin() == URL(b).origin()` gives in
    /// yarl 1.24.2, the one aiohttp 3.13.5 compares origins with.
    #[test]
    fn origins_compare_as_yarl() {
        let o = |u: &str| origin(&u.parse().unwrap());
        for (a, b, same) in [
            ("https://api.test/a", "https://API.test/b?c", true),
            ("HTTPS://api.test/", "https://api.test/", true),
            ("http://[::1]/", "http://[0:0:0:0:0:0:0:1]/", true),
            // A default port that is written out is another origin.
            ("https://api.test/a", "https://API.test:443/b", false),
            ("http://api.test/", "http://api.test:80/", false),
            ("http://[::1]:80/", "http://[::1]/", false),
            ("https://api.test/", "http://api.test/", false),
            ("https://api.test/", "https://api.test:8443/", false),
            ("https://api.test/", "https://evil.test/", false),
            ("https://api.test/", "https://sub.api.test/", false),
            ("https://api.test./", "https://api.test/", false),
            ("http://127.0.0.1/", "http://127.1/", false),
        ] {
            assert_eq!(o(a) == o(b), same, "{a} and {b}");
        }
    }

    #[test]
    fn a_bad_location_is_reported_without_its_query() {
        assert_eq!(
            location_for_error("http://[bad/next?sign=secret#frag"),
            "http://[bad/next"
        );
        assert_eq!(location_for_error("ht tp://x#token"), "ht tp://x");
    }

    #[tokio::test]
    async fn lines_that_arent_utf8_are_dropped_and_the_limit_is_exact() {
        let mut body = b"data: \xff\xfe bad\ndata: ok\n".to_vec();
        // An unterminated last line of exactly the limit is fine.
        body.extend(std::iter::once(b'a').chain(std::iter::once(b':')));
        body.extend(std::iter::repeat_n(b'x', sse::MAX_LINE - 2));
        let mut reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        reply.extend(body);
        let (base, _server) = serve_bytes(reply).await;
        let client = Client::new("t").unwrap();
        let mut stream = client.stream(&base, &[]).await.unwrap();
        assert_eq!(stream.next_line().await.unwrap().unwrap().value, " ok");
        let last = stream.next_line().await.unwrap().unwrap();
        assert_eq!(
            (last.key.as_str(), last.value.len()),
            ("a", sse::MAX_LINE - 2)
        );
        assert_eq!(stream.next_line().await.unwrap(), None);
    }

    /// One connection answered with raw bytes.
    async fn serve_bytes(reply: Vec<u8>) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = s.read(&mut buf).await.unwrap();
            s.write_all(&reply).await.unwrap();
        });
        (base, task)
    }

    /// An idle pooled connection is closed after 5 s, not kept until the
    /// server drops it.
    #[tokio::test]
    async fn idle_connections_are_closed() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = s.read(&mut buf).await.unwrap();
            // Keep-alive: the client may reuse this connection.
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                .await
                .unwrap();
            // A read returns 0 when the client closes it.
            let n = s.read(&mut buf).await.unwrap_or(0);
            let _ = closed_tx.send(n);
        });
        let client = Client::new("t").unwrap();
        client.get(&url, &[]).await.unwrap();
        let n = tokio::time::timeout(Duration::from_secs(10), closed_rx)
            .await
            .expect("closed within 10 s")
            .unwrap();
        assert_eq!(n, 0);
    }

    #[tokio::test]
    async fn public_https_only_rejects_http_and_literal_private_ips() {
        let client = Client::builder("t").public_https_only().build().unwrap();
        for url in [
            "http://example.invalid/plugin.json",
            "https://127.0.0.1/plugin.json",
            "https://192.168.1.1/plugin.json",
            "https://10.0.0.1/plugin.json",
            "https://172.16.0.1/plugin.json",
            "https://169.254.169.254/latest/meta-data/",
            "https://100.64.0.1/plugin.json",
            "https://[::1]/plugin.json",
            "https://[fc00::1]/plugin.json",
            "https://[fe80::1]/plugin.json",
            "https://[::ffff:127.0.0.1]/plugin.json",
        ] {
            let err = client.get(url, &[]).await.unwrap_err();
            assert!(
                matches!(
                    &err,
                    Error::Request(msg)
                        if msg.contains("https://") || msg.contains("blocked private address")
                ),
                "expected policy Error::Request for {url}, got {err:?}"
            );
        }
    }

    #[tokio::test]
    async fn with_max_body_controls_the_response_limit() {
        let (url1, _s1) =
            serve_once("HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\n01234567890123456789").await;
        let small = Client::new("t").unwrap().with_max_body(16);
        assert!(matches!(
            small.get(&url1, &[]).await,
            Err(Error::TooLarge(16))
        ));

        let (url2, _s2) =
            serve_once("HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\n01234567890123456789").await;
        let larger = Client::new("t").unwrap().with_max_body(32);
        let res = larger.get(&url2, &[]).await.unwrap();
        assert_eq!(&res.body[..], b"01234567890123456789");
    }
}
