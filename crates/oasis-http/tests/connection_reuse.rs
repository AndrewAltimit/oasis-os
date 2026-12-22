//! Connection reuse of the HTTP client, against loopback servers speaking
//! HTTP/1.1, HTTP/1.1 over TLS and HTTP/2.
//!
//! `cargo test --release -p oasis-http --test connection_reuse -- \
//! --ignored --nocapture` prints the time saved per request.

#![allow(clippy::unwrap_used)]

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use oasis_http::Url;
use oasis_http::http::{RequestGuard, http_get, http_request, http_request_guarded};
use oasis_net::{RustlsTlsProvider, TlsProvider};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Proto {
    Http,
    Https,
    H2,
}

/// What a server sends for a request, and whether it then closes.
struct Answer {
    raw: Vec<u8>,
    close: bool,
}

/// An ordinary HTTP/1.1 response.
fn ok(body: &str) -> Answer {
    raw(&format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    ))
}

fn raw(bytes: &str) -> Answer {
    Answer {
        raw: bytes.as_bytes().to_vec(),
        close: false,
    }
}

impl Answer {
    fn then_close(mut self) -> Self {
        self.close = true;
        self
    }
}

/// `(connection index, request index on it)`.
type Handler = dyn Fn(usize, usize) -> Answer + Send + Sync;

struct Server {
    port: u16,
    connections: Arc<AtomicUsize>,
    requests: Arc<AtomicUsize>,
    tls: RustlsTlsProvider,
    proto: Proto,
}

impl Server {
    fn start(
        proto: Proto,
        handler: impl Fn(usize, usize) -> Answer + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (server_config, client_config) = tls_configs(proto);
        let connections = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(AtomicUsize::new(0));
        let (conn_count, req_count) = (Arc::clone(&connections), Arc::clone(&requests));
        let handler: Arc<Handler> = Arc::new(handler);
        std::thread::spawn(move || {
            for tcp in listener.incoming() {
                let tcp = tcp.unwrap();
                tcp.set_nodelay(true).unwrap();
                let conn = conn_count.fetch_add(1, Ordering::SeqCst);
                let (config, handler) = (Arc::clone(&server_config), Arc::clone(&handler));
                let requests = Arc::clone(&req_count);
                std::thread::spawn(move || {
                    let answer = |req| {
                        requests.fetch_add(1, Ordering::SeqCst);
                        handler(conn, req)
                    };
                    let mut socket = tcp.try_clone().unwrap();
                    if proto == Proto::Http {
                        serve_h1(tcp, answer);
                    } else {
                        let session = rustls::ServerConnection::new(config).unwrap();
                        let tls = rustls::StreamOwned::new(session, tcp);
                        match proto {
                            Proto::H2 => serve_h2(tls, answer),
                            _ => serve_h1(tls, answer),
                        }
                    }
                    // Close like a real server: closing with unread input
                    // (an HTTP/2 SETTINGS ACK) would reset the connection
                    // and could discard the response.
                    let _ = socket.shutdown(Shutdown::Write);
                    let _ = std::io::copy(&mut socket, &mut std::io::sink());
                });
            }
        });
        Self {
            port,
            connections,
            requests,
            tls: RustlsTlsProvider::with_config(client_config),
            proto,
        }
    }

    fn url(&self) -> Url {
        let scheme = if self.proto == Proto::Http {
            "http"
        } else {
            "https"
        };
        Url::parse(&format!("{scheme}://127.0.0.1:{}/", self.port)).unwrap()
    }

    fn get(&self) -> oasis_types::error::Result<String> {
        self.get_with(&self.tls)
    }

    fn get_with(&self, tls: &dyn TlsProvider) -> oasis_types::error::Result<String> {
        http_get(&self.url(), Some(tls)).map(|r| String::from_utf8(r.body).unwrap())
    }

    /// `(connections, requests)` seen so far.
    fn seen(&self) -> (usize, usize) {
        (
            self.connections.load(Ordering::SeqCst),
            self.requests.load(Ordering::SeqCst),
        )
    }
}

fn tls_configs(proto: Proto) -> (Arc<rustls::ServerConfig>, Arc<rustls::ClientConfig>) {
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
    let key = rustls::pki_types::PrivateKeyDer::try_from(cert.key_pair.serialize_der()).unwrap();
    let der = cert.cert.der().clone();
    let mut server = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![der.clone()], key)
        .unwrap();
    let alpn: &[u8] = if proto == Proto::H2 {
        b"h2"
    } else {
        b"http/1.1"
    };
    server.alpn_protocols = vec![alpn.to_vec()];
    let mut roots = rustls::RootCertStore::empty();
    roots.add(der).unwrap();
    let client = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    (Arc::new(server), Arc::new(client))
}

fn serve_h1(mut stream: impl Read + Write, answer: impl Fn(usize) -> Answer) {
    for req in 0.. {
        // Header block, then the body (`Content-Length` only).
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            match stream.read(&mut byte) {
                Ok(1) => head.push(byte[0]),
                _ => return,
            }
        }
        let head = String::from_utf8(head).unwrap().to_ascii_lowercase();
        if let Some((_, rest)) = head.split_once("content-length: ") {
            let len: usize = rest.split("\r\n").next().unwrap().parse().unwrap();
            stream.read_exact(&mut vec![0; len]).unwrap();
        }
        let answer = answer(req);
        if stream.write_all(&answer.raw).is_err() || stream.flush().is_err() || answer.close {
            return;
        }
    }
}

/// Just enough HTTP/2: `Answer::raw` is the body of a `200`; an empty one
/// means "close without answering".
fn serve_h2(mut stream: impl Read + Write, answer: impl Fn(usize) -> Answer) {
    let frame = |kind: u8, flags: u8, id: u32, payload: &[u8]| {
        let mut out = (payload.len() as u32).to_be_bytes()[1..].to_vec();
        out.extend([kind, flags]);
        out.extend(id.to_be_bytes());
        out.extend(payload);
        out
    };
    let mut preface = [0u8; 24];
    if stream.read_exact(&mut preface).is_err() {
        return;
    }
    assert_eq!(&preface, b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n");
    stream.write_all(&frame(4, 0, 0, &[])).unwrap();
    let mut req = 0;
    loop {
        let mut head = [0u8; 9];
        if stream.read_exact(&mut head).is_err() {
            return;
        }
        let len = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
        let id = u32::from_be_bytes([head[5], head[6], head[7], head[8]]);
        stream.read_exact(&mut vec![0; len]).unwrap();
        // Requests end with HEADERS or DATA carrying END_STREAM.
        if !(head[3] <= 1 && head[4] & 1 != 0) {
            continue;
        }
        assert_eq!(id as usize, 2 * req + 1, "one new stream per request");
        let answer = answer(req);
        req += 1;
        if answer.raw.is_empty() {
            return;
        }
        let mut out = frame(1, 4, id, &[0x88]);
        out.extend(frame(0, 1, id, &answer.raw));
        if stream.write_all(&out).is_err() || stream.flush().is_err() || answer.close {
            return;
        }
    }
}

/// The pool is shared by the whole process: tests take turns so that they
/// don't evict each other's connections.
fn serial() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Let the server's FIN arrive.
fn settle() {
    std::thread::sleep(Duration::from_millis(100));
}

/// A plain answer body in the framing of `proto`.
fn answer(proto: Proto, body: &str) -> Answer {
    match proto {
        Proto::H2 => raw(body),
        _ => ok(body),
    }
}

const PROTOS: [Proto; 3] = [Proto::Http, Proto::Https, Proto::H2];

#[test]
fn sequential_requests_share_a_connection() {
    let _turn = serial();
    for proto in PROTOS {
        let server = Server::start(proto, move |c, r| answer(proto, &format!("c{c}r{r}")));
        for i in 0..5 {
            assert_eq!(server.get().unwrap(), format!("c0r{i}"), "{proto:?}");
        }
        assert_eq!(server.seen(), (1, 5), "{proto:?}");
        // Another thread finds the connection too.
        std::thread::scope(|s| {
            s.spawn(|| assert_eq!(server.get().unwrap(), "c0r5"));
        });
    }
}

#[test]
fn connection_closed_while_idle_is_replaced() {
    let _turn = serial();
    for proto in PROTOS {
        // Closes after every response without announcing it.
        let server = Server::start(proto, move |c, _| {
            answer(proto, &format!("c{c}")).then_close()
        });
        for i in 0..3 {
            assert_eq!(server.get().unwrap(), format!("c{i}"), "{proto:?}");
            settle();
        }
        // The dead sockets were noticed before anything was sent.
        assert_eq!(server.seen(), (3, 3), "{proto:?}");
    }
}

#[test]
fn unanswered_request_on_a_pooled_connection_is_sent_again_once() {
    let _turn = serial();
    for proto in PROTOS {
        // The first connection answers one request and drops the second.
        let server = Server::start(proto, move |c, r| match (c, r) {
            (0, 1) => raw("").then_close(),
            _ => answer(proto, &format!("c{c}r{r}")),
        });
        assert_eq!(server.get().unwrap(), "c0r0", "{proto:?}");
        assert_eq!(server.get().unwrap(), "c1r0", "{proto:?}");
        assert_eq!(server.seen(), (2, 3), "{proto:?}");
    }
    // New connections get no second attempt.
    let server = Server::start(Proto::Http, |_, _| raw("").then_close());
    assert!(server.get().is_err());
    assert_eq!(server.seen(), (1, 1));
}

#[test]
fn partly_answered_request_is_not_repeated() {
    let _turn = serial();
    let server = Server::start(Proto::Http, |c, r| match (c, r) {
        (0, 1) => raw("HTTP/1.1 200").then_close(),
        _ => ok("fine"),
    });
    assert_eq!(server.get().unwrap(), "fine");
    assert!(server.get().is_err());
    assert_eq!(server.seen(), (1, 2));
}

#[test]
fn post_never_runs_on_a_pooled_connection() {
    let _turn = serial();
    let server = Server::start(Proto::Https, |c, _| ok(&format!("c{c}")));
    let post = || {
        let resp = http_request("POST", &server.url(), Some(b"a=1"), &[], Some(&server.tls));
        String::from_utf8(resp.unwrap().body).unwrap()
    };
    assert_eq!(server.get().unwrap(), "c0");
    assert_eq!(post(), "c1");
    // Its connection serves later GETs.
    assert_eq!(server.get().unwrap(), "c1");
    assert_eq!(post(), "c2");
}

#[test]
fn undelimited_or_closing_responses_end_the_connection() {
    let _turn = serial();
    for first in [
        "HTTP/1.1 200 OK\r\nConnection: x, Close\r\nContent-Length: 2\r\n\r\nok",
        "HTTP/1.0 200 OK\r\nContent-Length: 2\r\n\r\nok",
        // An unsolicited second response must not answer the next request.
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok\
         HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nevil",
    ] {
        let server = Server::start(Proto::Http, move |c, _| match c {
            0 => raw(first),
            _ => ok("next"),
        });
        assert_eq!(server.get().unwrap(), "ok");
        assert_eq!(server.get().unwrap(), "next", "{first}");
        assert_eq!(server.seen(), (2, 2), "{first}");
    }
}

#[test]
fn response_pushed_while_idle_is_not_taken_for_an_answer() {
    let _turn = serial();
    // The second response arrives after the first was read and pooled.
    let server = Server::start(Proto::Http, |c, _| ok(&format!("c{c}")));
    assert_eq!(server.get().unwrap(), "c0");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for (i, tcp) in listener.incoming().enumerate() {
            let mut tcp: TcpStream = tcp.unwrap();
            let _ = tcp.read(&mut [0; 4096]).unwrap();
            tcp.write_all(&ok(&format!("c{i}")).raw).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            tcp.write_all(&ok("evil").raw).unwrap();
            std::mem::forget(tcp);
        }
    });
    let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
    let get = || http_get(&url, None).unwrap().body;
    assert_eq!(get(), b"c0");
    settle();
    assert_eq!(get(), b"c1");
}

#[test]
fn tls_connections_are_not_shared_across_settings() {
    let _turn = serial();
    let server = Server::start(Proto::Https, |c, _| ok(&format!("c{c}")));
    assert_eq!(server.get().unwrap(), "c0");
    // Clones have the same settings.
    assert_eq!(server.get_with(&server.tls.clone()).unwrap(), "c0");
    // The default provider does not trust the certificate; it must not get
    // around its own verification through the pooled connection.
    assert!(server.get_with(&RustlsTlsProvider::new()).is_err());
    assert_eq!(server.get().unwrap(), "c0");
}

#[test]
fn guarded_requests_check_the_pooled_peer() {
    let _turn = serial();
    let server = Server::start(Proto::Http, |c, _| ok(&format!("c{c}")));
    let get = |allow: bool| {
        let guard = RequestGuard {
            redirect_ok: &|_| true,
            addr_ok: &|_| allow,
        };
        http_request_guarded("GET", &server.url(), None, &[], None, &guard)
            .map(|(r, _)| String::from_utf8(r.body).unwrap())
    };
    assert_eq!(server.get().unwrap(), "c0");
    assert_eq!(get(true).unwrap(), "c0");
    assert!(get(false).is_err());
    assert_eq!(server.seen(), (1, 2));
}

/// Time per request with and without reuse. "New connection" is a server
/// that closes after each response, which is what every HTTPS request cost
/// before connections were pooled.
#[test]
#[ignore = "benchmark"]
fn measure_reuse() {
    let _turn = serial();
    const N: u32 = 200;
    let body = "x".repeat(8 * 1024);
    for proto in PROTOS {
        for close in [true, false] {
            let body = body.clone();
            let server = Server::start(proto, move |_, _| {
                let mut a = answer(proto, &body);
                if close && proto != Proto::H2 {
                    a = raw(&format!(
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    ));
                }
                a.close = close;
                a
            });
            let start = Instant::now();
            for _ in 0..N {
                assert_eq!(server.get().unwrap().len(), 8 * 1024);
            }
            let each = start.elapsed() / N;
            let label = if close { "new connection" } else { "reused" };
            println!("{proto:?} {label}: {each:?}/request, {:?}", server.seen());
        }
    }
}
