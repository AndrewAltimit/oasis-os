//! Keep-alive connection pool of the desktop HTTP client.
//!
//! One bounded, process-wide pool holds idle HTTP/1.1 and HTTP/2
//! connections, so a page and its subresources share one TCP + TLS
//! handshake per server whichever thread fetches them (page, image and
//! stylesheet loads run on the I/O thread, web fonts and script `fetch()`
//! on the UI thread). A connection is in the pool only while no request
//! uses it; HTTP/2 connections carry one request at a time like HTTP/1.1
//! ones.
//!
//! A connection is reused only for the same scheme, host, port and TLS
//! settings ([`PoolKey`]), and only if a last look at the socket finds it
//! open and quiet ([`Connection::is_quiet`]).

use std::io::{self, Read};
use std::net::{IpAddr, TcpStream};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use oasis_net::tls::TlsProvider;

use super::Url;
use super::http::NetworkStreamAdapter;
use super::http2::H2Session;

/// Most idle connections kept per [`PoolKey`]: two threads fetch.
const MAX_IDLE_PER_KEY: usize = 2;

/// Most idle connections kept in all; the oldest makes room.
const MAX_IDLE: usize = 8;

/// How long an idle connection is kept. Shorter than the usual server
/// limits (nginx: 75 s), so we normally close first.
pub const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Which requests may share a connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PoolKey {
    host: String,
    port: u16,
    /// `None` for plain `http:`, else the [`TlsProvider::settings_id`] the
    /// handshake was made under: a server certificate accepted by one
    /// provider says nothing about what another would accept.
    tls: Option<u64>,
}

impl PoolKey {
    /// The key for requests to `url`; `None` when its connections must
    /// not be reused (`https:` through a provider without a
    /// [`TlsProvider::settings_id`]).
    pub(super) fn new(url: &Url, port: u16, tls: Option<&dyn TlsProvider>) -> Option<Self> {
        let tls = match url.scheme.as_str() {
            "https" => Some(tls?.settings_id()?),
            _ => None,
        };
        Some(Self {
            host: url.host.to_ascii_lowercase(),
            port,
            tls,
        })
    }
}

/// An open connection to a server.
pub(super) struct Connection {
    pub(super) stream: NetworkStreamAdapter,
    /// Second handle on the socket under `stream` (which may be wrapped
    /// in TLS), to switch it to non-blocking for [`Self::is_quiet`].
    pub(super) socket: TcpStream,
    /// The address connected to.
    pub(super) peer: IpAddr,
    /// HTTP/2 state when ALPN selected `h2`; `None` for HTTP/1.1.
    pub(super) h2: Option<H2Session>,
}

impl Connection {
    /// Whether an idle connection can take a request: the server has
    /// neither closed it nor (HTTP/1.1) sent anything, which would be
    /// taken for the next request's response. Reading through `stream`
    /// also digests TLS session tickets that arrived after the last
    /// response.
    fn is_quiet(&mut self) -> bool {
        if self.socket.set_nonblocking(true).is_err() {
            return false;
        }
        let quiet = match &mut self.h2 {
            Some(session) => session.is_quiet(&mut self.stream),
            None => matches!(
                self.stream.read(&mut [0u8; 1]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock
            ),
        };
        self.socket.set_nonblocking(false).is_ok() && quiet
    }
}

struct Idle {
    key: PoolKey,
    conn: Connection,
    since: Instant,
}

/// Idle connections, oldest first.
static POOL: Mutex<Vec<Idle>> = Mutex::new(Vec::new());

/// Lock the pool and drop its expired connections.
fn lock() -> MutexGuard<'static, Vec<Idle>> {
    let mut pool = POOL.lock().unwrap_or_else(PoisonError::into_inner);
    expire(&mut pool, Instant::now());
    pool
}

fn expire(pool: &mut Vec<Idle>, now: Instant) {
    pool.retain(|idle| now.saturating_duration_since(idle.since) < POOL_IDLE_TIMEOUT);
}

/// Add a connection idle since `since`, dropping the oldest one (of its
/// key, else of all) when that exceeds a limit.
fn insert(pool: &mut Vec<Idle>, key: PoolKey, conn: Connection, since: Instant) {
    let same_key = pool.iter().filter(|idle| idle.key == key).count();
    let evict = if same_key >= MAX_IDLE_PER_KEY {
        pool.iter().position(|idle| idle.key == key)
    } else {
        (pool.len() >= MAX_IDLE).then_some(0)
    };
    if let Some(i) = evict {
        pool.remove(i);
    }
    pool.push(Idle { key, conn, since });
}

/// Take the most recently used idle connection for `key` that is still
/// usable and whose peer address `addr_ok` accepts.
pub(super) fn take(key: &PoolKey, addr_ok: Option<&dyn Fn(IpAddr) -> bool>) -> Option<Connection> {
    loop {
        // The lock is released before the socket is probed.
        let mut conn = {
            let mut pool = lock();
            let i = pool.iter().rposition(|idle| {
                idle.key == *key && addr_ok.is_none_or(|check| check(idle.conn.peer))
            })?;
            pool.remove(i).conn
        };
        if conn.is_quiet() {
            return Some(conn);
        }
    }
}

/// Keep `conn` for later requests with `key`.
pub(super) fn put(key: PoolKey, conn: Connection) {
    insert(&mut lock(), key, conn, Instant::now());
}

/// Close pooled connections idle for longer than [`POOL_IDLE_TIMEOUT`].
/// Every request does this too; an idle fetching thread calls it so that
/// sockets don't stay open until the next request.
pub fn close_expired_connections() {
    drop(lock());
}

/// Close every pooled connection (the fetching thread is going away).
pub fn close_idle_connections() {
    lock().clear();
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    fn key(host: &str) -> PoolKey {
        let url = Url::parse(&format!("http://{host}/")).unwrap();
        PoolKey::new(&url, 80, None).unwrap()
    }

    fn hosts(pool: &[Idle]) -> Vec<&str> {
        pool.iter().map(|idle| idle.key.host.as_str()).collect()
    }

    #[test]
    fn limits_evict_the_oldest_and_idle_connections_expire() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let conn = || {
            let tcp = TcpStream::connect(addr).unwrap();
            Connection {
                socket: tcp.try_clone().unwrap(),
                stream: NetworkStreamAdapter(Box::new(oasis_net::StdNetworkStream::new(tcp))),
                peer: addr.ip(),
                h2: None,
            }
        };
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let mut pool = Vec::new();
        for (i, host) in ["a", "b", "A", "a"].iter().enumerate() {
            insert(&mut pool, key(host), conn(), at(i as u64));
        }
        // The third "a" replaced the first; "b" stayed.
        assert_eq!(hosts(&pool), ["b", "a", "a"]);

        for i in 0..6 {
            insert(&mut pool, key(&format!("h{i}")), conn(), at(10));
        }
        assert_eq!(pool.len(), MAX_IDLE);
        assert_eq!(hosts(&pool)[..3], ["a", "a", "h0"]);

        let timeout = POOL_IDLE_TIMEOUT.as_secs();
        expire(&mut pool, at(timeout + 1));
        assert_eq!(pool.len(), MAX_IDLE);
        expire(&mut pool, at(timeout + 3));
        assert_eq!(hosts(&pool)[0], "h0");
        expire(&mut pool, at(timeout + 10));
        assert!(pool.is_empty());
    }
}
