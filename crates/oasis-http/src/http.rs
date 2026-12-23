//! Desktop HTTP client: requests, redirects and HTTP/1.1.
//!
//! Supports plain HTTP over `std::net::TcpStream` and, when a
//! [`TlsProvider`] is supplied, HTTPS via the backend's TLS stack, over
//! HTTP/2 (`http2.rs`) when the server selects it. Connections are kept
//! alive and reused through `pool.rs`.

use std::io::{self, Read, Write};
use std::net::{IpAddr, TcpStream};
#[cfg(native_net)]
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[cfg(native_net)]
use rustc_hash::FxHashMap;

use brotli::Decompressor as BrotliDecoder;
use flate2::read::{DeflateDecoder, GzDecoder};
use oasis_net::tls::TlsProvider;
use oasis_types::backend::NetworkStream;
use oasis_types::error::{OasisError, Result};

use super::cookies::CookieHook;
use super::http1::{
    self, BodyLimit, Hop, MAX_HEADER_SIZE, Oversize, ResponseTracker, find_header, is_redirect,
};
use super::http2::H2Session;
use super::pool::{self, Connection, PoolKey};
use super::vfs::escape_html;
use super::{ContentType, ResourceResponse, Url};

pub use super::http1::HttpResponse;
pub use super::pool::{POOL_IDLE_TIMEOUT, close_expired_connections, close_idle_connections};

/// Maximum response body size (8 MB).
const MAX_BODY_SIZE: usize = 8 * 1024 * 1024;

/// Body-size policy of the desktop client: oversized bodies fail.
const BODY_LIMIT: BodyLimit = BodyLimit {
    max_body: MAX_BODY_SIZE,
    oversize: Oversize::Error,
};

/// Default maximum number of redirects to follow
/// (`BrowserConfig::max_redirects` overrides it for page loads).
pub const MAX_REDIRECTS: u8 = 5;

/// TCP connect timeout.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// TCP read (and write) timeout: the longest one socket call may stall.
const READ_TIMEOUT: Duration = Duration::from_secs(15);

/// Upper bound on reading one response. The read timeout only bounds a
/// single `read`, so without this a server trickling a byte every few
/// seconds would hold the request (and the I/O thread) for hours.
/// Extended by one second per [`DEADLINE_BYTES_PER_SEC`] received, so
/// only transfers slower than that are cut off.
const RESPONSE_DEADLINE: Duration = Duration::from_secs(60);

/// Throughput above which [`RESPONSE_DEADLINE`] never ends a response
/// (16 KiB/s: the 8 MB body cap then earns ~8.5 more minutes).
const DEADLINE_BYTES_PER_SEC: usize = 16 * 1024;

/// DNS cache TTL (5 minutes). The cache backs JS `fetch()` connect-src
/// checks (`oasis-browser`'s `js_dom::fetch`), so it only exists on
/// native-net targets.
#[cfg(native_net)]
const DNS_CACHE_TTL: Duration = Duration::from_secs(300);

/// Global DNS cache: maps hostname -> (resolved IPs, cached time).
#[cfg(native_net)]
type DnsCacheMap = FxHashMap<String, (Vec<std::net::IpAddr>, Instant)>;

#[cfg(native_net)]
static DNS_CACHE: std::sync::LazyLock<Mutex<DnsCacheMap>> =
    std::sync::LazyLock::new(|| Mutex::new(FxHashMap::default()));

/// Resolve a hostname using the DNS cache.
///
/// Returns cached addresses if still within TTL, otherwise performs a
/// fresh DNS resolution and updates the cache.
#[cfg(native_net)]
pub fn dns_resolve_cached(host: &str) -> io::Result<Vec<std::net::IpAddr>> {
    use std::net::ToSocketAddrs;

    // Check cache first.
    if let Ok(cache) = DNS_CACHE.lock()
        && let Some((addrs, cached_at)) = cache.get(host)
        && cached_at.elapsed() < DNS_CACHE_TTL
    {
        return Ok(addrs.clone());
    }

    // Fresh resolution.
    let addrs: Vec<std::net::IpAddr> = (host, 0u16).to_socket_addrs()?.map(|sa| sa.ip()).collect();

    if addrs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("DNS resolution failed for {host}"),
        ));
    }

    // Update cache.
    if let Ok(mut cache) = DNS_CACHE.lock() {
        cache.insert(host.to_string(), (addrs.clone(), Instant::now()));
    }

    Ok(addrs)
}

/// Perform an HTTP(S) GET request for the given URL.
///
/// When `tls` is `Some`, HTTPS URLs are supported.  When `None`, HTTPS
/// URLs produce a user-friendly error page instead.
///
/// Follows redirects (301/302/307/308) up to `MAX_REDIRECTS` hops.
pub fn http_get(url: &Url, tls: Option<&dyn TlsProvider>) -> Result<ResourceResponse> {
    http_request("GET", url, None, &[], tls)
}

/// Perform an HTTP(S) request with an arbitrary method, optional body,
/// and optional extra headers.
///
/// When `tls` is `Some`, HTTPS URLs are supported.  When `None`, HTTPS
/// URLs produce a user-friendly error page instead.
///
/// For `POST` requests with a body, `Content-Type` and `Content-Length`
/// headers are added automatically when no explicit `Content-Type` is
/// provided in `extra_headers`.
///
/// Follows redirects (301/302/307/308) up to `MAX_REDIRECTS` hops.
/// A 301/302/303 redirect falls back to GET without the body (as
/// browsers do); 307/308 keep the method and body. Redirects to a
/// non-http(s) scheme are refused.
pub fn http_request(
    method: &str,
    url: &Url,
    body: Option<&[u8]>,
    extra_headers: &[(&str, &str)],
    tls: Option<&dyn TlsProvider>,
) -> Result<ResourceResponse> {
    http_request_full(method, url, body, extra_headers, tls).map(|(resp, _headers)| resp)
}

/// Like [`http_request`] but also returns the raw response headers.
///
/// This is used internally by the loader to extract `Set-Cookie`,
/// `ETag`, and `Last-Modified` headers after the request completes.
pub fn http_request_full(
    method: &str,
    url: &Url,
    body: Option<&[u8]>,
    extra_headers: &[(&str, &str)],
    tls: Option<&dyn TlsProvider>,
) -> Result<(ResourceResponse, Vec<(String, String)>)> {
    http_request_inner(
        method,
        url,
        body,
        extra_headers,
        tls,
        RequestOptions::default(),
    )
}

/// Like [`http_request_full`], following at most `max_redirects`
/// redirects (0 = none), with cookie handling done per redirect hop: every hop is sent the `Cookie:` header `cookies` yields
/// for that hop's own URL, and every hop's `Set-Cookie` headers
/// (redirect responses included) are stored against the hop that sent
/// them. A `Cookie` header in `extra_headers` is ignored in favour of the
/// jar.
///
/// See [`http1::hop_headers`] for how the other caller-supplied headers
/// (`Referer`, conditional and credential headers) change across hops.
pub fn http_request_with_cookies(
    method: &str,
    url: &Url,
    body: Option<&[u8]>,
    extra_headers: &[(&str, &str)],
    tls: Option<&dyn TlsProvider>,
    cookies: &mut dyn CookieHook,
    max_redirects: u8,
) -> Result<(ResourceResponse, Vec<(String, String)>)> {
    let opts = RequestOptions {
        max_redirects,
        cookies: Some(cookies),
        ..RequestOptions::default()
    };
    http_request_inner(method, url, body, extra_headers, tls, opts)
}

/// Policy hooks for [`http_request_guarded`].
///
/// Used by the JS `fetch()` binding to keep page-initiated requests off
/// loopback / private networks even via redirects or DNS rebinding.
pub struct RequestGuard<'a> {
    /// Consulted before following each redirect; `false` aborts the
    /// request with an error.
    pub redirect_ok: &'a dyn Fn(&Url) -> bool,
    /// Consulted with the resolved addresses right before every TCP
    /// connect; `false` for any of them aborts the request with an error.
    /// Pooled connections are reused only when it accepts the address
    /// they are connected to.
    pub addr_ok: &'a dyn Fn(IpAddr) -> bool,
}

/// Like [`http_request_full`] but enforces a [`RequestGuard`] on every
/// redirect hop and connection.
pub fn http_request_guarded(
    method: &str,
    url: &Url,
    body: Option<&[u8]>,
    extra_headers: &[(&str, &str)],
    tls: Option<&dyn TlsProvider>,
    guard: &RequestGuard<'_>,
) -> Result<(ResourceResponse, Vec<(String, String)>)> {
    let opts = RequestOptions {
        guard: Some(guard),
        ..RequestOptions::default()
    };
    http_request_inner(method, url, body, extra_headers, tls, opts)
}

/// Per-request knobs of [`http_request_inner`].
struct RequestOptions<'a, 'g> {
    guard: Option<&'a RequestGuard<'g>>,
    max_redirects: u8,
    cookies: Option<&'a mut dyn CookieHook>,
}

impl Default for RequestOptions<'_, '_> {
    fn default() -> Self {
        Self {
            guard: None,
            max_redirects: MAX_REDIRECTS,
            cookies: None,
        }
    }
}

fn http_request_inner(
    method: &str,
    url: &Url,
    body: Option<&[u8]>,
    extra_headers: &[(&str, &str)],
    tls: Option<&dyn TlsProvider>,
    opts: RequestOptions<'_, '_>,
) -> Result<(ResourceResponse, Vec<(String, String)>)> {
    let RequestOptions {
        guard,
        max_redirects,
        mut cookies,
    } = opts;
    if url.scheme == "https" && tls.is_none() {
        return Ok((https_error_page(url, url), Vec::new()));
    }
    if url.scheme != "http" && url.scheme != "https" {
        return Err(OasisError::Backend(
            format!("unsupported scheme for HTTP client: {}", url.scheme,).into(),
        ));
    }

    let mut current_url = url.clone();
    // After a redirect, the method reverts to GET (standard browser
    // behaviour for 301/302/303).
    let mut current_method = method.to_string();
    let mut current_body: Option<Vec<u8>> = body.map(|b| b.to_vec());
    let mut method_changed = false;
    let mut crossed_origin = false;

    // The initial request plus up to `max_redirects` followed redirects.
    for hop_index in 0..=usize::from(max_redirects) {
        // Headers are recomputed for every hop: credentials and cache
        // validators belong to the original URL, cookies to the hop.
        let hop = Hop {
            current: &current_url,
            crossed_origin,
            index: hop_index,
            method_changed,
        };
        let mut headers = http1::hop_headers(extra_headers, hop);
        if let Some(jar) = cookies.as_deref_mut() {
            headers.retain(|(k, _)| !k.eq_ignore_ascii_case("cookie"));
            if let Some(value) = jar.cookie_header(&current_url) {
                headers.push(("Cookie".to_string(), value));
            }
        }
        let header_refs: Vec<(&str, &str)> = headers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();

        let resp = do_request_with_method(
            &current_method,
            &current_url,
            current_body.as_deref(),
            &header_refs,
            tls,
            guard.map(|g| g.addr_ok),
        )?;

        // Every hop's Set-Cookie is filed under the hop that sent it
        // (a login -> 302 -> dashboard flow sets its session here).
        if let Some(jar) = cookies.as_deref_mut() {
            jar.store(&current_url, &resp.headers);
        }

        if is_redirect(resp.status_code)
            && let Some(location) = find_header(&resp.headers, "location")
        {
            let location = location.to_string();
            let next = current_url.resolve(&location).ok_or_else(|| {
                OasisError::Backend(format!("bad redirect Location: {location}").into())
            })?;
            crossed_origin |= !next.same_origin(&current_url);
            current_url = next;
            // A network response may only redirect to the network: a
            // `Location: vfs://…` / `file:` / `about:` hop would hand the
            // attacker's body back labelled with a local URL (local-page
            // privileges: VFS subresources, no fetch origin checks).
            if current_url.scheme != "http" && current_url.scheme != "https" {
                return Err(OasisError::Backend(
                    format!("redirect to non-HTTP scheme blocked: {current_url}").into(),
                ));
            }
            if let Some(g) = guard
                && !(g.redirect_ok)(&current_url)
            {
                return Err(OasisError::Backend(
                    format!("redirect to {current_url} blocked by request policy").into(),
                ));
            }
            if current_url.scheme == "https" && tls.is_none() {
                return Ok((https_error_page(url, &current_url), Vec::new()));
            }
            // 301/302/303 revert to GET and drop the body (what browsers
            // do); 307/308 must preserve the method and body (RFC 9110
            // §15.4.8-9), as the PSP client already did.
            if !matches!(resp.status_code, 307 | 308) {
                method_changed |= current_method != "GET";
                current_method = "GET".to_string();
                current_body = None;
            }
            continue;
        }

        let content_type = find_header(&resp.headers, "content-type")
            .map(ContentType::from_mime)
            .unwrap_or_else(|| super::detect_content_type(&current_url));

        let headers = resp.headers;
        return Ok((
            ResourceResponse {
                url: current_url.to_string(),
                content_type,
                body: resp.body,
                status: resp.status_code,
            },
            headers,
        ));
    }

    Err(OasisError::Backend("too many redirects".into()))
}

// -------------------------------------------------------------------
// Internals
// -------------------------------------------------------------------

/// Send one request and read its response, on a pooled connection if
/// there is a usable one, else on a new one.
///
/// Only bodyless requests with a safe method use the pool. The server may
/// close an idle connection just as we write to it; such a request is
/// sent again on a new connection, but only if nothing of a response had
/// arrived, and only once (the new connection is not from the pool).
/// Repeating a `POST` could repeat its side effects, so those always
/// connect; their connection is pooled afterwards.
fn do_request_with_method(
    method: &str,
    url: &Url,
    body: Option<&[u8]>,
    extra_headers: &[(&str, &str)],
    tls: Option<&dyn TlsProvider>,
    addr_ok: Option<&dyn Fn(IpAddr) -> bool>,
) -> Result<HttpResponse> {
    super::validate_request(method, url, extra_headers)?;
    let default_port = if url.scheme == "https" { 443 } else { 80 };
    let port = url.port.unwrap_or(default_port);
    let key = PoolKey::new(url, port, tls);

    let repeatable = body.is_none() && matches!(method, "GET" | "HEAD" | "OPTIONS" | "TRACE");
    if repeatable
        && let Some(key) = &key
        && let Some(mut conn) = pool::take(key, addr_ok)
    {
        match conn.exchange(method, url, body, extra_headers) {
            Ok((resp, reusable)) => {
                if reusable {
                    pool::put(key.clone(), conn);
                }
                return Ok(resp);
            },
            // Closed under us: fall through to a new connection.
            Err(e) if !e.response_started => {},
            Err(e) => return Err(e.error),
        }
    }

    let mut conn = connect(url, port, tls, addr_ok)?;
    let (resp, reusable) = conn
        .exchange(method, url, body, extra_headers)
        .map_err(|e| e.error)?;
    if reusable && let Some(key) = key {
        pool::put(key, conn);
    }
    Ok(resp)
}

/// Open a connection for `url`: TCP, then for `https:` the TLS handshake,
/// offering ALPN `h2` and `http/1.1`.
fn connect(
    url: &Url,
    port: u16,
    tls: Option<&dyn TlsProvider>,
    addr_ok: Option<&dyn Fn(IpAddr) -> bool>,
) -> Result<Connection> {
    let tcp = tcp_connect(&url.host, port, addr_ok)?;
    let peer = tcp.peer_addr().map_err(OasisError::Io)?.ip();
    let socket = tcp.try_clone().map_err(OasisError::Io)?;
    let mut stream: Box<dyn NetworkStream> = Box::new(oasis_net::StdNetworkStream::new(tcp));
    let mut h2 = None;
    if url.scheme == "https" {
        let provider = tls.ok_or_else(|| OasisError::Backend("TLS not available".into()))?;
        let tls_conn = provider.connect_tls_with_alpn(stream, &url.host, &[b"h2", b"http/1.1"])?;
        stream = tls_conn.stream;
        h2 = (tls_conn.alpn.as_deref() == Some(b"h2")).then(H2Session::new);
    }
    Ok(Connection {
        stream: NetworkStreamAdapter(stream),
        socket,
        peer,
        h2,
    })
}

/// A failed [`Connection::exchange`].
struct ExchangeError {
    error: OasisError,
    /// Part of a response had arrived, so the server did act on the
    /// request.
    response_started: bool,
}

impl Connection {
    /// One request / response cycle. Also reports whether the connection
    /// can carry another.
    fn exchange(
        &mut self,
        method: &str,
        url: &Url,
        body: Option<&[u8]>,
        extra_headers: &[(&str, &str)],
    ) -> std::result::Result<(HttpResponse, bool), ExchangeError> {
        let stream = &mut self.stream;
        if let Some(session) = &mut self.h2 {
            return match session.request(stream, method, url, body, extra_headers) {
                Ok(resp) => Ok((resp, session.is_reusable())),
                Err(error) => Err(ExchangeError {
                    error,
                    response_started: session.response_started(),
                }),
            };
        }
        let mut raw = Vec::with_capacity(8192);
        let result = send_request(stream, method, url, body, extra_headers)
            .and_then(|()| read_response(stream, method, &mut raw, Instant::now))
            .and_then(|reusable| {
                if raw.is_empty() {
                    return Err(OasisError::Backend(
                        "connection closed without a response".into(),
                    ));
                }
                Ok((parse_response(&raw)?, reusable))
            });
        result.map_err(|error| ExchangeError {
            error,
            response_started: !raw.is_empty(),
        })
    }
}

/// Open a TCP connection with a connect timeout.
///
/// When `addr_ok` is given, the resolved peer address must pass it or
/// the connect is refused (checked on the exact address we dial, so a
/// DNS answer cannot change between the check and the connect).
fn tcp_connect(
    host: &str,
    port: u16,
    addr_ok: Option<&dyn Fn(IpAddr) -> bool>,
) -> Result<TcpStream> {
    use std::net::ToSocketAddrs;

    let addrs: Vec<std::net::SocketAddr> = format!("{host}:{port}")
        .to_socket_addrs()
        .map_err(|e| OasisError::Backend(format!("DNS resolution failed: {e}").into()))?
        .collect();
    if addrs.is_empty() {
        return Err(OasisError::Backend(
            format!("no addresses for {host}:{port}").into(),
        ));
    }

    // Try every resolved address in order (an unreachable IPv6 answer
    // must not hide a working IPv4 one). A guarded request refuses the
    // whole connect if *any* answer is disallowed, so a rebinding DNS
    // reply cannot mix a public address with a private fallback.
    if let Some(check) = addr_ok
        && let Some(bad) = addrs.iter().find(|a| !check(a.ip()))
    {
        return Err(OasisError::Backend(
            format!("connection to {} blocked by request policy", bad.ip()).into(),
        ));
    }

    let mut last_err = None;
    for addr in &addrs {
        match TcpStream::connect_timeout(addr, CONNECT_TIMEOUT) {
            Ok(stream) => {
                // Requests are complete when written; holding back their
                // last segment (Nagle) until the server's delayed ACK
                // would cost up to 200 ms on a reused connection.
                let _ = stream.set_nodelay(true);
                for (what, res) in [
                    ("read", stream.set_read_timeout(Some(READ_TIMEOUT))),
                    ("write", stream.set_write_timeout(Some(READ_TIMEOUT))),
                ] {
                    res.map_err(|e| {
                        OasisError::Backend(format!("set {what} timeout: {e}").into())
                    })?;
                }
                return Ok(stream);
            },
            Err(e) => last_err = Some(e),
        }
    }
    Err(OasisError::Backend(
        format!(
            "TCP connect failed: {}",
            last_err.map_or_else(|| "no address".to_string(), |e| e.to_string())
        )
        .into(),
    ))
}

/// Send an HTTP/1.1 request with the given method, optional body, and
/// optional extra headers.
fn send_request(
    stream: &mut impl Write,
    method: &str,
    url: &Url,
    body: Option<&[u8]>,
    extra_headers: &[(&str, &str)],
) -> Result<()> {
    let default_port: u16 = if url.scheme == "https" { 443 } else { 80 };
    let host_header = match url.port {
        Some(p) if p != default_port => format!("{}:{}", url.host, p),
        _ => url.host.clone(),
    };

    let path = url.request_target();

    let mut request = format!(
        "{method} {path} HTTP/1.1\r\n\
         Host: {host_header}\r\n\
         User-Agent: OASIS/1.0\r\n\
         Accept: */*\r\n\
         Accept-Encoding: gzip, deflate, br\r\n\
         Connection: keep-alive\r\n"
    );

    // Append extra headers.
    for (name, value) in extra_headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }

    // For POST with a body, add Content-Type and Content-Length if not
    // already provided by extra_headers.
    if let Some(data) = body {
        let has_ct = extra_headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("content-type"));
        if !has_ct {
            request.push_str("Content-Type: application/x-www-form-urlencoded\r\n");
        }
        request.push_str(&format!("Content-Length: {}\r\n", data.len()));
    }

    request.push_str("\r\n");

    let mut request = request.into_bytes();
    request.extend_from_slice(body.unwrap_or_default());
    stream
        .write_all(&request)
        .map_err(|e| OasisError::Backend(format!("send request: {e}").into()))?;

    Ok(())
}

/// Read one HTTP response into `buf`, stopping when the body is complete,
/// and report whether the connection may carry another request
/// ([`ResponseTracker::reusable`]).
///
/// With `Connection: keep-alive` the server does not close the connection
/// after the response, so we cannot rely on EOF. A [`ResponseTracker`]
/// parses the header lines as they arrive to find the body length and
/// stops there; without one, reading runs until EOF or the read timeout.
/// The connection is not reusable then: the response may be truncated,
/// and leftover bytes would be read as the next request's response.
///
/// The deadline (on the injectable clock `now`) is [`RESPONSE_DEADLINE`]
/// plus one second per [`DEADLINE_BYTES_PER_SEC`] received: a server
/// trickling bytes still gets cut off after about a minute, while a large
/// body on a slow but working link (a 6 MB image at 80 KB/s) is not.
fn read_response(
    stream: &mut impl Read,
    method: &str,
    buf: &mut Vec<u8>,
    mut now: impl FnMut() -> Instant,
) -> Result<bool> {
    let mut chunk = [0u8; 8192];
    let mut tracker = ResponseTracker::for_method(method);
    let start = now();
    loop {
        let earned = Duration::from_secs((buf.len() / DEADLINE_BYTES_PER_SEC) as u64);
        if now().duration_since(start) > RESPONSE_DEADLINE + earned {
            return Err(OasisError::Backend("HTTP response timed out".into()));
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() + n > MAX_BODY_SIZE + MAX_HEADER_SIZE {
                    return Err(OasisError::Backend("response too large".into()));
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(end) = tracker.poll(buf)? {
                    let reusable = tracker.reusable(buf, end);
                    // Trim any excess bytes.
                    buf.truncate(end);
                    return Ok(reusable);
                }
            },
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {},
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut =>
            {
                break;
            },
            Err(e) => {
                return Err(OasisError::Backend(format!("read response: {e}").into()));
            },
        }
    }
    Ok(false)
}

/// Parse raw bytes into status code, headers, and body, then undo any
/// `Content-Encoding` (gzip / deflate / brotli, bounded at 8 MB).
///
/// Accepts both `\r\n` (standard) and bare `\n` (RFC 9112 §2.2) line
/// endings in the header section.
pub fn parse_response(data: &[u8]) -> Result<HttpResponse> {
    let mut resp = http1::parse_response(data, BODY_LIMIT)?;
    resp.body = decode_body(&resp.headers, std::mem::take(&mut resp.body))?;
    Ok(resp)
}

/// Decompress the response body based on the `Content-Encoding` header
/// (shared with the HTTP/2 driver).
pub(super) fn decode_body(headers: &[(String, String)], body: Vec<u8>) -> Result<Vec<u8>> {
    if body.is_empty() {
        return Ok(body);
    }

    let encoding = match find_header(headers, "content-encoding") {
        Some(e) => e.trim().to_lowercase(),
        None => return Ok(body),
    };

    match encoding.as_str() {
        "gzip" => read_decoded_bounded(GzDecoder::new(&body[..]), "gzip"),
        "deflate" => read_decoded_bounded(DeflateDecoder::new(&body[..]), "deflate"),
        "br" => read_decoded_bounded(BrotliDecoder::new(&body[..], 4096), "brotli"),
        _ => Ok(body),
    }
}

/// Drain a decompressor, refusing output larger than [`MAX_BODY_SIZE`].
///
/// The compressed body is already capped, but a few KB of gzip can expand to
/// gigabytes (a "decompression bomb"), so the decoded size is capped too.
/// Reading at most `MAX_BODY_SIZE + 1` bytes lets us tell "exactly at the
/// limit" from "over it" without ever buffering more than that.
fn read_decoded_bounded(decoder: impl Read, name: &str) -> Result<Vec<u8>> {
    let mut decompressed = Vec::new();
    decoder
        .take(MAX_BODY_SIZE as u64 + 1)
        .read_to_end(&mut decompressed)
        .map_err(|e| OasisError::Backend(format!("{name} decode: {e}").into()))?;
    if decompressed.len() > MAX_BODY_SIZE {
        return Err(OasisError::Backend(
            format!("{name} decode: decompressed body exceeds 8 MB limit").into(),
        ));
    }
    Ok(decompressed)
}

// -------------------------------------------------------------------
// NetworkStream → Read + Write adapter
// -------------------------------------------------------------------

/// Adapts a `Box<dyn NetworkStream>` to `std::io::Read` + `std::io::Write`
/// so it can be used with the generic `send_request` / `read_response`.
pub(super) struct NetworkStreamAdapter(pub(super) Box<dyn NetworkStream>);

impl Read for NetworkStreamAdapter {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf).map_err(oasis_err_to_io)
    }
}

impl Write for NetworkStreamAdapter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf).map_err(oasis_err_to_io)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Convert an [`OasisError`] to [`io::Error`], preserving the original
/// `io::Error` (and its error kind) when the variant is `OasisError::Io`.
fn oasis_err_to_io(e: OasisError) -> io::Error {
    match e {
        OasisError::Io(io_err) => io_err,
        other => io::Error::other(other.to_string()),
    }
}

// -------------------------------------------------------------------
// Error pages
// -------------------------------------------------------------------

/// Generate a user-friendly error page when a site requires HTTPS.
fn https_error_page(original_url: &Url, https_url: &Url) -> ResourceResponse {
    let escaped_https = escape_html(&https_url.to_string());
    let escaped_original = escape_html(&original_url.to_string());
    let html = format!(
        "<html><head><style>\
         body {{ font-family: sans-serif; margin: 40px; color: #333; \
                background: #f8f8f8; }}\
         .error-box {{ background: white; border: 1px solid #ddd; \
                       border-radius: 8px; padding: 24px; max-width: 480px; }}\
         h1 {{ color: #c33; font-size: 18px; margin: 0 0 12px 0; }}\
         p {{ font-size: 13px; line-height: 1.5; margin: 8px 0; }}\
         ul {{ font-size: 13px; line-height: 1.6; padding-left: 20px; }}\
         code {{ background: #eee; padding: 2px 4px; border-radius: 3px; \
                 font-size: 12px; word-break: break-all; }}\
         .detail {{ color: #888; font-size: 11px; margin-top: 16px; \
                    border-top: 1px solid #eee; padding-top: 12px; }}\
         </style></head>\
         <body><div class=\"error-box\">\
         <h1>HTTPS Required</h1>\
         <p>This site requires a secure (HTTPS) connection, but TLS/SSL \
         is not available in this browser configuration.</p>\
         <p>The site redirected to: <code>{escaped_https}</code></p>\
         <p><strong>Try:</strong></p>\
         <ul>\
         <li>Access a site that serves plain HTTP.</li>\
         <li>Enable TLS support if your platform supports it.</li>\
         </ul>\
         <div class=\"detail\">\
         <p>Original URL: <code>{escaped_original}</code></p>\
         </div></div></body></html>"
    );
    ResourceResponse {
        url: original_url.to_string(),
        content_type: ContentType::Html,
        body: html.into_bytes(),
        status: 200,
    }
}

#[cfg(test)]
mod tests {
    use super::http1::{find_subsequence, parse_status_line};
    use super::*;

    fn decode_chunked(data: &[u8]) -> Result<Vec<u8>> {
        http1::decode_chunked(data, BODY_LIMIT)
    }

    #[test]
    fn parse_simple_response() {
        let raw = b"HTTP/1.1 200 OK\r\n\
                     Content-Type: text/html\r\n\
                     Content-Length: 13\r\n\
                     \r\n\
                     <html>hi</html>";
        let resp = parse_response(raw).unwrap();
        assert_eq!(resp.status_code, 200);
        assert_eq!(
            find_header(&resp.headers, "content-type"),
            Some("text/html"),
        );
        // Body is trimmed to Content-Length (13 bytes).
        assert_eq!(resp.body, b"<html>hi</htm");
    }

    #[test]
    fn parse_response_no_content_length() {
        let raw = b"HTTP/1.1 200 OK\r\n\
                     Content-Type: text/plain\r\n\
                     \r\n\
                     hello world";
        let resp = parse_response(raw).unwrap();
        assert_eq!(resp.status_code, 200);
        assert_eq!(resp.body, b"hello world");
    }

    #[test]
    fn parse_404_response() {
        let raw = b"HTTP/1.1 404 Not Found\r\n\
                     Content-Length: 9\r\n\
                     \r\n\
                     not found";
        let resp = parse_response(raw).unwrap();
        assert_eq!(resp.status_code, 404);
        assert_eq!(resp.body, b"not found");
    }

    #[test]
    fn parse_chunked_response() {
        let raw = b"HTTP/1.1 200 OK\r\n\
                     Transfer-Encoding: chunked\r\n\
                     \r\n\
                     5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let resp = parse_response(raw).unwrap();
        assert_eq!(resp.body, b"hello world");
    }

    #[test]
    fn decode_chunked_basic() {
        let data = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let result = decode_chunked(data).unwrap();
        assert_eq!(result, b"hello world");
    }

    #[test]
    fn decode_chunked_with_extension() {
        let data = b"5;ext=val\r\nhello\r\n0\r\n\r\n";
        let result = decode_chunked(data).unwrap();
        assert_eq!(result, b"hello");
    }

    #[test]
    fn https_returns_error_page_without_tls() {
        let url = Url::parse("https://example.com/page").unwrap();
        let resp = http_get(&url, None).unwrap();
        let body = String::from_utf8(resp.body).unwrap();
        assert!(body.contains("HTTPS Required"));
    }

    #[test]
    fn unsupported_scheme_rejected() {
        let url = Url::parse("ftp://example.com/file").unwrap();
        let err = http_get(&url, None).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("unsupported scheme"));
    }

    #[test]
    fn redirect_location_detected() {
        let raw = b"HTTP/1.1 301 Moved\r\n\
                     Location: /new-page\r\n\
                     \r\n";
        let resp = parse_response(raw).unwrap();
        assert_eq!(resp.status_code, 301);
        assert!(is_redirect(resp.status_code));
        assert_eq!(find_header(&resp.headers, "location"), Some("/new-page"),);
    }

    #[test]
    fn case_insensitive_header_lookup() {
        let headers = vec![
            ("content-type".to_string(), "text/html".to_string()),
            ("x-custom".to_string(), "value".to_string()),
        ];
        assert_eq!(find_header(&headers, "Content-Type"), Some("text/html"));
        assert_eq!(find_header(&headers, "CONTENT-TYPE"), Some("text/html"));
        assert_eq!(find_header(&headers, "X-Custom"), Some("value"));
        assert_eq!(find_header(&headers, "missing"), None);
    }

    #[test]
    fn max_body_enforced_content_length() {
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY_SIZE + 1,
        );
        let err = parse_response(header.as_bytes()).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("8 MB"));
    }

    #[test]
    fn is_redirect_codes() {
        assert!(is_redirect(301));
        assert!(is_redirect(302));
        assert!(is_redirect(307));
        assert!(is_redirect(308));
        assert!(!is_redirect(200));
        assert!(!is_redirect(404));
        assert!(!is_redirect(500));
    }

    #[test]
    fn parse_status_line_ok() {
        assert_eq!(parse_status_line("HTTP/1.1 200 OK").unwrap(), 200);
        assert_eq!(
            parse_status_line("HTTP/1.0 301 Moved Permanently").unwrap(),
            301,
        );
    }

    #[test]
    fn parse_status_line_bad() {
        assert!(parse_status_line("garbage").is_err());
    }

    #[test]
    fn find_subsequence_works() {
        assert_eq!(
            find_subsequence(b"hello\r\n\r\nworld", b"\r\n\r\n"),
            Some(5)
        );
        assert_eq!(find_subsequence(b"no boundary", b"\r\n\r\n"), None);
    }

    #[test]
    fn decode_chunked_truncated_no_panic() {
        // Chunk size says 100 but data is much shorter -- must not panic.
        let data = b"64\r\nshort";
        let result = decode_chunked(data).unwrap();
        assert_eq!(result, b"short");
    }

    #[test]
    fn decode_chunked_huge_size_no_panic() {
        // Chunk size overflows usize::MAX-range -- must not panic.
        let data = b"fffffffffffffffe\r\ndata\r\n0\r\n\r\n";
        let result = decode_chunked(data).unwrap();
        assert!(result.is_empty() || result == b"data");
    }

    #[test]
    fn parse_response_fuzz_crash_regression() {
        // Crash input from fuzzer: malformed chunked response with truncated
        // chunks that previously caused slice-out-of-bounds panics.
        let crash: &[u8] = &[
            0x50, 0x2f, 0x31, 0x20, 0x32, 0x30, 0x30, 0x20, 0x4f, 0x0a, 0x44, 0x00, 0x00, 0x0a,
            0x20, 0x00, 0x0a, 0x0a, 0x0d, 0x0a, 0x3c, 0x70, 0xc2, 0xb9, 0x0d, 0x3a, 0x0a, 0x70,
            0x3e, 0x3c, 0x70, 0xc2, 0xb9, 0x0d, 0x3a, 0x20, 0x4a, 0x0d, 0x0a, 0x44, 0x00, 0x00,
            0x0a, 0x0d, 0x0a, 0x0a, 0x0d, 0x0a, 0x0a, 0x3c, 0x00, 0x20, 0x0a, 0x0a, 0x0d, 0x0a,
            0x3c, 0x70, 0xc2, 0xb9, 0x0d, 0x3a, 0x20, 0x4a, 0x0d, 0x0a, 0x44, 0x00, 0x00, 0x0a,
            0x0d, 0x0a, 0x0a, 0x0d, 0x0a, 0x0a, 0x20, 0x31, 0x32, 0x0d, 0x48, 0x32, 0x5d, 0x44,
            0x00, 0x00, 0x0a, 0x20, 0x00, 0x0a, 0x0a, 0x0d, 0x0a, 0x3c, 0x70, 0xc2, 0xb9, 0x0d,
            0x3a, 0x20, 0x31, 0x76, 0x65, 0x64, 0x4d, 0x0a, 0x48, 0x65, 0x0d, 0x0a, 0x43, 0x0a,
            0x44, 0x00, 0x00, 0x0a, 0x20, 0x00, 0x0a, 0x0a, 0x0d, 0x0a, 0x3c, 0x70, 0xc2, 0xb9,
            0x0d, 0x3a, 0x0a, 0x0d, 0x0a, 0x3c, 0x70, 0xc2, 0xb9, 0x0d, 0x3a, 0x20, 0x4a, 0x0d,
            0x0a, 0x44, 0x00, 0x00, 0x30, 0x2e, 0x31, 0x20, 0x32, 0x30, 0x30, 0x20, 0x0d, 0x6c,
            0x0d, 0x36, 0x31, 0x0d, 0x0a, 0x74, 0x72, 0x61, 0x6e, 0x73, 0x66, 0x65, 0x72, 0x2d,
            0x65, 0x6e, 0x63, 0x6f, 0x64, 0x69, 0x6e, 0x67, 0x0a, 0x3a, 0x4d, 0x63, 0x68, 0x75,
            0x6e, 0x6b, 0x65, 0x64, 0x4e, 0x00, 0x0a, 0x3a, 0x2d, 0x00, 0x00, 0x00, 0x00, 0x74,
            0x68, 0x3a, 0x0d, 0x0a, 0x2f, 0x20, 0x0d, 0x0a, 0x0d, 0x0a, 0x32, 0x30, 0x32, 0x0d,
            0x0a, 0xf3, 0x0a, 0x0d, 0x0a, 0x0a, 0x0d, 0x0a, 0x0a, 0x3c, 0x00, 0x20, 0x0a, 0x70,
            0xc2, 0xb9, 0x0d, 0x3a, 0x0a, 0x0d, 0x0a, 0x3c, 0x70, 0xc2, 0xb9, 0x0d, 0x3a, 0x20,
            0x6e, 0x0d, 0x3a, 0x20, 0x31, 0x33, 0x0d, 0x48, 0x32, 0x5d, 0x44, 0x00, 0x00, 0x0a,
            0x0d, 0x0a, 0x3c, 0x70, 0xc2, 0xb9, 0x0d, 0x3a, 0x20, 0x6e, 0x0d, 0x3a, 0x20, 0x31,
            0x32, 0x0d, 0x48, 0x32, 0x5d, 0x44, 0x00, 0x00, 0x0a, 0x20, 0x00, 0x0a, 0x0a, 0x0d,
            0x0a, 0x3c, 0x70, 0xc2, 0xb9, 0x0d, 0x3a, 0x20, 0x31, 0x76, 0x65, 0x64, 0x4d, 0x0a,
            0x48, 0x65, 0x0d, 0x0a, 0xc0, 0x91, 0xaf, 0xd0, 0xce, 0xdf, 0xcd, 0xcf, 0x30, 0x20,
            0x4f, 0x0a, 0x44, 0x00, 0x00, 0x0a, 0x20, 0x00, 0x0a, 0x0a, 0x0d,
        ];
        // Must not panic. Either Ok or Err is fine.
        let _ = parse_response(crash);
    }

    #[test]
    fn http_to_https_redirect_without_tls() {
        use std::io::Write as IoWrite;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 301 Moved\r\n\
                 Location: https://127.0.0.1:{port}/secure\r\n\
                 Content-Length: 0\r\n\
                 \r\n"
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        });

        let url = Url::parse(&format!("http://127.0.0.1:{port}/page")).unwrap();
        // No TLS provider -- redirect to HTTPS should produce error page.
        let resp = http_get(&url, None).unwrap();
        let body = String::from_utf8(resp.body).unwrap();
        assert!(
            body.contains("HTTPS Required"),
            "expected HTTPS Required page, got: {body}",
        );
        let _ = handle.join();
    }

    /// Yields `data` once, then a read timeout.
    struct ThenTimeout(Option<Vec<u8>>);

    impl Read for ThenTimeout {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.0.take() {
                Some(d) => {
                    buf[..d.len()].copy_from_slice(&d);
                    Ok(d.len())
                },
                None => Err(io::Error::new(io::ErrorKind::TimedOut, "timeout")),
            }
        }
    }

    /// [`read_response`] on the real clock: `(received, reusable)`.
    fn read_all(stream: &mut impl Read) -> (Vec<u8>, bool) {
        let mut raw = Vec::new();
        let reusable = read_response(stream, "GET", &mut raw, Instant::now).unwrap();
        (raw, reusable)
    }

    #[test]
    fn only_framed_responses_leave_a_reusable_connection() {
        // A truncated body ended by a timeout must not be reported as
        // reusable: that connection would go back to the keep-alive
        // pool with the rest of the body still in flight.
        let partial = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc".to_vec();
        let (raw, reusable) = read_all(&mut ThenTimeout(Some(partial)));
        assert!(!reusable);
        assert!(raw.ends_with(b"abc"));
        let full = b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc".to_vec();
        let (_, reusable) = read_all(&mut ThenTimeout(Some(full)));
        assert!(reusable);
    }

    /// Serves `body_len` body bytes in 8 KiB reads, each taking `step` on
    /// a fake clock.
    struct SlowBody {
        head: Option<Vec<u8>>,
        left: usize,
    }

    impl Read for SlowBody {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if let Some(h) = self.head.take() {
                buf[..h.len()].copy_from_slice(&h);
                return Ok(h.len());
            }
            let n = self.left.min(buf.len());
            buf[..n].fill(b'x');
            self.left -= n;
            Ok(n)
        }
    }

    fn read_with_rate(body_len: usize, bytes_per_sec: u64) -> Result<(Vec<u8>, bool)> {
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {body_len}\r\n\r\n");
        let mut stream = SlowBody {
            head: Some(head.into_bytes()),
            left: body_len,
        };
        let t0 = Instant::now();
        let mut calls = 0u64;
        // Each clock reading follows one 8 KiB read.
        let mut raw = Vec::new();
        read_response(&mut stream, "GET", &mut raw, move || {
            calls += 1;
            t0 + Duration::from_millis(calls * 8192 * 1000 / bytes_per_sec)
        })
        .map(|reusable| (raw, reusable))
    }

    #[test]
    fn slow_but_steady_bodies_outlive_the_response_deadline() {
        // A 6 MB image at 80 KB/s takes ~77 s: it must load.
        let (raw, reusable) = read_with_rate(6_000_000, 80_000).unwrap();
        assert!(reusable);
        assert!(raw.len() > 6_000_000);
        // A trickle (1 KB/s) is still cut off.
        assert!(read_with_rate(1_000_000, 1_000).is_err());
    }

    #[test]
    fn redirect_to_local_scheme_is_refused() {
        use std::io::Write as IoWrite;
        use std::net::TcpListener;

        // Regression: `Location: vfs://…` used to be followed (as plain
        // HTTP to the same host) and the attacker's body came back
        // labelled `vfs://…`, i.e. with local-page privileges.
        for target in [
            "vfs://127.0.0.1/x",
            "file:///etc/passwd",
            "gemini://127.0.0.1/",
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let handle = std::thread::spawn(move || {
                // Serve every connection the same redirect (the vfs://
                // case would otherwise reconnect here).
                for _ in 0..2 {
                    let Ok((mut stream, _)) = listener.accept() else {
                        return;
                    };
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf);
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: {target}\r\n\
                         Content-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
            });
            let url = Url::parse(&format!("http://127.0.0.1:{port}/page")).unwrap();
            let err = http_get(&url, None).expect_err(target);
            assert!(
                err.to_string().contains("non-HTTP scheme"),
                "{target}: {err}"
            );
            // Unblock the server's second accept and let it exit.
            let _ = std::net::TcpStream::connect(("127.0.0.1", port));
            let _ = handle.join();
        }
    }

    #[test]
    fn parse_response_lf_only() {
        let raw = b"HTTP/1.1 200 OK\n\
                     Content-Type: text/plain\n\
                     Content-Length: 5\n\
                     \n\
                     hello";
        let resp = parse_response(raw).unwrap();
        assert_eq!(resp.status_code, 200);
        assert_eq!(
            find_header(&resp.headers, "content-type"),
            Some("text/plain"),
        );
        assert_eq!(resp.body, b"hello");
    }

    #[test]
    fn header_size_limit_enforced() {
        // Build a response with headers exceeding MAX_HEADER_SIZE.
        let mut huge = b"HTTP/1.1 200 OK\r\n".to_vec();
        // Each header line ~110 bytes; 160 of them ≈ 17.6 KB > 16 KB.
        for i in 0..160 {
            let line = format!("X-Pad-{i}: {}\r\n", "A".repeat(90));
            huge.extend_from_slice(line.as_bytes());
        }
        huge.extend_from_slice(b"\r\n");
        huge.extend_from_slice(b"body");
        let err = parse_response(&huge).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("16 KB"), "expected header limit error: {msg}");
    }

    // -- Decompression bomb protection --

    fn gzip(data: &[u8]) -> Vec<u8> {
        use std::io::Write as _;
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    fn encoding(value: &str) -> Vec<(String, String)> {
        vec![("content-encoding".to_string(), value.to_string())]
    }

    /// Decoded size well beyond the cap: 12 MiB of zeros vs an 8 MiB limit.
    const BOMB_SIZE: usize = 12 * 1024 * 1024;

    #[test]
    fn gzip_body_round_trips() {
        let body = gzip(b"<html>hello</html>");
        let out = decode_body(&encoding("gzip"), body).unwrap();
        assert_eq!(out, b"<html>hello</html>");
    }

    #[test]
    fn gzip_bomb_is_rejected() {
        const { assert!(BOMB_SIZE > MAX_BODY_SIZE) };
        let body = gzip(&vec![0u8; BOMB_SIZE]);
        // The compressed form is tiny, so it passes the wire-size limit...
        assert!(body.len() < 64 * 1024, "compressed {} bytes", body.len());
        // ...but decoding it must fail rather than allocate 12 MiB+.
        let err = decode_body(&encoding("gzip"), body).unwrap_err();
        assert!(err.to_string().contains("exceeds 8 MB"), "{err}");
    }

    #[test]
    fn gzip_body_exactly_at_limit_is_accepted() {
        let body = gzip(&vec![0u8; MAX_BODY_SIZE]);
        let out = decode_body(&encoding("gzip"), body).unwrap();
        assert_eq!(out.len(), MAX_BODY_SIZE);
    }

    #[test]
    fn deflate_bomb_is_rejected() {
        use std::io::Write as _;
        let mut enc =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(&vec![0u8; BOMB_SIZE]).unwrap();
        let body = enc.finish().unwrap();
        let err = decode_body(&encoding("deflate"), body).unwrap_err();
        assert!(err.to_string().contains("exceeds 8 MB"), "{err}");
    }

    #[test]
    fn brotli_bomb_is_rejected() {
        use std::io::Write as _;
        let mut body = Vec::new();
        {
            let mut enc = brotli::CompressorWriter::new(&mut body, 4096, 5, 22);
            enc.write_all(&vec![0u8; BOMB_SIZE]).unwrap();
        }
        let err = decode_body(&encoding("br"), body).unwrap_err();
        assert!(err.to_string().contains("exceeds 8 MB"), "{err}");
    }

    #[test]
    fn parse_response_rejects_gzip_bomb() {
        let body = gzip(&vec![0u8; BOMB_SIZE]);
        let mut raw = format!(
            "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        raw.extend_from_slice(&body);
        assert!(parse_response(&raw).is_err());
    }

    /// Regression: `Authorization` was withheld from B but sent again when
    /// B redirected back to A, to a URL of B's choosing.
    #[test]
    fn authorization_is_not_sent_again_after_a_cross_origin_detour() {
        use std::net::TcpListener;
        use std::sync::mpsc;

        let (a, b) = (
            TcpListener::bind("127.0.0.1:0").unwrap(),
            TcpListener::bind("127.0.0.1:0").unwrap(),
        );
        let base = |l: &TcpListener| format!("http://{}", l.local_addr().unwrap());
        let (base_a, base_b) = (base(&a), base(&b));
        let (tx, rx) = mpsc::channel();
        let serve = |listener: TcpListener, to_other: String| {
            let tx = tx.clone();
            std::thread::spawn(move || {
                for tcp in listener.incoming() {
                    let mut tcp = tcp.unwrap();
                    let mut buf = [0u8; 4096];
                    let n = tcp.read(&mut buf).unwrap();
                    let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let path = head.split(' ').nth(1).unwrap().to_string();
                    let next = match path.as_str() {
                        "/start" => "Location: /same\r\n".to_string(),
                        "/same" | "/b" => format!("Location: {to_other}\r\n"),
                        _ => String::new(),
                    };
                    let status = if next.is_empty() {
                        "200 OK"
                    } else {
                        "302 Found"
                    };
                    tx.send((path, head.contains("Authorization: Basic x")))
                        .unwrap();
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nConnection: close\r\n{next}Content-Length: 0\r\n\r\n"
                    );
                    tcp.write_all(resp.as_bytes()).unwrap();
                }
            });
        };
        serve(a, format!("{base_b}/b"));
        serve(b, format!("{base_a}/back"));

        let url = Url::parse(&format!("{base_a}/start")).unwrap();
        http_request("GET", &url, None, &[("Authorization", "Basic x")], None).unwrap();
        let seen: Vec<(String, bool)> = rx.try_iter().collect();
        let expect = [
            ("/start", true),
            ("/same", true),
            ("/b", false),
            ("/back", false),
        ];
        assert_eq!(seen, expect.map(|(p, auth)| (p.to_string(), auth)));
    }
}
