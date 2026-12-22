//! Background I/O thread for non-blocking network resource loading.
//!
//! The [`IoThread`] processes HTTP/HTTPS requests off the main thread,
//! preventing network latency from blocking the browser's rendering loop.
//! VFS (local) requests remain synchronous since they are fast in-memory
//! reads.
//!
//! The thread owns its own `CookieJar` clone and receives TLS provider
//! access via `Arc`. Cookie updates and cache validators are sent back
//! with each response so the main thread can apply them.

#[cfg(native_net)]
mod inner {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;

    use oasis_net::tls::TlsProvider;
    use oasis_types::error::OasisError;

    use crate::cookies::{CookieHook, CookieJar, SameSiteContext};
    use crate::{CacheValidators, LoadedResource, ResourceRequest, Url};

    /// Cookie hook for one request: reads and writes the worker's jar and
    /// records every hop's `Set-Cookie` headers (with the hop URL that
    /// sent them) for replay on the main-thread jar.
    struct RecordingJar<'a> {
        jar: &'a mut CookieJar,
        /// `SameSite` context of the request (applies to every hop).
        ctx: SameSiteContext,
        updates: Vec<(String, Vec<(String, String)>)>,
    }

    impl CookieHook for RecordingJar<'_> {
        fn cookie_header(&mut self, url: &Url) -> Option<String> {
            self.jar.cookie_header_in(url, &self.ctx)
        }

        fn store(&mut self, url: &Url, headers: &[(String, String)]) {
            let set_cookies: Vec<(String, String)> = headers
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
                .cloned()
                .collect();
            if !set_cookies.is_empty() {
                self.jar.set_cookies_in(url, &set_cookies, &self.ctx);
                self.updates.push((url.to_string(), set_cookies));
            }
        }
    }

    /// `Set-Cookie` headers received during one request, for replay on the
    /// main-thread jar.
    #[derive(Default)]
    pub struct CookieUpdates {
        /// `SameSite` context of the request that received them.
        ctx: SameSiteContext,
        /// One entry per response hop that set cookies: `(hop URL,
        /// set-cookie headers)`. Redirect hops are included, each under
        /// its own URL.
        hops: Vec<(String, Vec<(String, String)>)>,
    }

    impl CookieUpdates {
        /// Store the cookies in `jar`, under the same `SameSite` rules
        /// the worker's own jar applied.
        pub fn apply(&self, jar: &mut CookieJar) {
            for (url, headers) in &self.hops {
                if let Some(url) = Url::parse(url) {
                    jar.set_cookies_in(&url, headers, &self.ctx);
                }
            }
        }
    }

    /// Return type for `execute_request`.
    type RequestResult = (oasis_types::error::Result<LoadedResource>, CookieUpdates);

    /// Unique identifier for an in-flight I/O request.
    pub type IoRequestId = u64;

    /// Categorises what kind of request this is, so the main thread
    /// knows how to handle the response.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum IoRequestKind {
        /// A top-level page navigation (GET or POST).
        PageLoad,
        /// A sub-resource image fetch.
        Image,
        /// An external `<link rel="stylesheet">` CSS fetch.
        Stylesheet,
    }

    /// A request submitted to the I/O thread.
    pub struct IoWork {
        pub id: IoRequestId,
        pub kind: IoRequestKind,
        pub request: ResourceRequest,
        /// Pre-extracted conditional-request validators from the cache
        /// (ETag, If-Modified-Since). Avoids sending the non-Send cache.
        pub cache_validators: Option<CacheValidators>,
        /// The resolved image URL key (only for `Image` kind).
        pub image_key: Option<String>,
        /// Redirects to follow before failing.
        pub max_redirects: u8,
    }

    /// A completed response from the I/O thread.
    pub struct IoResult {
        pub id: IoRequestId,
        pub kind: IoRequestKind,
        pub result: oasis_types::error::Result<LoadedResource>,
        /// Cookies to apply to the main-thread jar.
        pub cookie_updates: CookieUpdates,
        /// The resolved image URL key (only for `Image` kind).
        pub image_key: Option<String>,
    }

    /// Background I/O thread for non-blocking HTTP requests.
    ///
    /// Lazily spawned on first use. Communicates via `mpsc` channels.
    /// The thread processes requests sequentially (not in parallel) to
    /// keep resource usage predictable.
    ///
    /// On drop, queued requests are abandoned and the sender channel is
    /// closed. An idle worker is joined; a worker blocked in a request
    /// (a slow or stalled server) is detached instead of stalling the
    /// caller's thread — it exits as soon as that request returns. The
    /// worker owns an `Arc` clone of the `TlsProvider`, so the provider
    /// can never be freed while the thread may still use it.
    pub struct IoThread {
        tx: mpsc::Sender<IoWork>,
        rx: mpsc::Receiver<IoResult>,
        handle: Option<std::thread::JoinHandle<()>>,
        next_id: IoRequestId,
        in_flight: usize,
        /// Set on drop: the worker stops before starting another request.
        cancelled: Arc<AtomicBool>,
        /// Redirect limit stamped on each request sent from now on.
        max_redirects: u8,
    }

    impl Drop for IoThread {
        fn drop(&mut self) {
            self.cancelled.store(true, Ordering::SeqCst);
            // Close the sender so the worker's `recv()` returns `Err`.
            // (Happens automatically when `tx` is dropped, but we drop
            // it explicitly here before joining for clarity.)
            drop(std::mem::replace(&mut self.tx, mpsc::channel().0));
            if let Some(handle) = self.handle.take()
                && (self.in_flight == 0 || handle.is_finished())
            {
                let _ = handle.join();
            }
        }
    }

    impl IoThread {
        /// Create and start the background I/O thread.
        ///
        /// `tls` is cloned into the thread for HTTPS support.
        /// `cookie_jar` is cloned so the thread can send/receive cookies.
        ///
        /// Returns the OS error if the thread cannot be spawned (e.g. thread
        /// or memory limits), so callers can degrade instead of panicking.
        pub fn spawn(
            tls: Option<Arc<dyn TlsProvider>>,
            cookie_jar: CookieJar,
        ) -> std::io::Result<Self> {
            let (work_tx, work_rx) = mpsc::channel::<IoWork>();
            let (result_tx, result_rx) = mpsc::channel::<IoResult>();
            let cancelled = Arc::new(AtomicBool::new(false));
            let worker_cancelled = Arc::clone(&cancelled);

            let handle = std::thread::Builder::new()
                .name("browser-io".into())
                .spawn(move || {
                    Self::worker_loop(work_rx, result_tx, tls, cookie_jar, &worker_cancelled);
                })?;

            Ok(IoThread {
                tx: work_tx,
                rx: result_rx,
                handle: Some(handle),
                next_id: 1,
                in_flight: 0,
                cancelled,
                max_redirects: crate::http::MAX_REDIRECTS,
            })
        }

        /// Follow at most `n` redirects for requests sent from now on.
        pub fn set_max_redirects(&mut self, n: u8) {
            self.max_redirects = n;
        }

        /// Submit a request to the I/O thread. Returns the request ID.
        pub fn send(
            &mut self,
            kind: IoRequestKind,
            request: ResourceRequest,
            cache_validators: Option<CacheValidators>,
            image_key: Option<String>,
        ) -> IoRequestId {
            let id = self.next_id;
            self.next_id += 1;
            let work = IoWork {
                id,
                kind,
                request,
                cache_validators,
                image_key,
                max_redirects: self.max_redirects,
            };
            // If the channel is disconnected the thread has panicked.
            // In that case we just drop the request (the caller will
            // time out or notice the missing response).
            if self.tx.send(work).is_ok() {
                self.in_flight += 1;
            }
            id
        }

        /// Poll for completed responses (non-blocking).
        ///
        /// Returns `None` when no responses are ready.
        pub fn poll(&mut self) -> Option<IoResult> {
            match self.rx.try_recv() {
                Ok(result) => {
                    self.in_flight = self.in_flight.saturating_sub(1);
                    Some(result)
                },
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    // Worker thread died. Reset in-flight counter.
                    self.in_flight = 0;
                    None
                },
            }
        }

        /// Number of requests currently in-flight.
        pub fn in_flight(&self) -> usize {
            self.in_flight
        }

        /// Worker loop running on the background thread.
        fn worker_loop(
            work_rx: mpsc::Receiver<IoWork>,
            result_tx: mpsc::Sender<IoResult>,
            tls: Option<Arc<dyn TlsProvider>>,
            mut cookie_jar: CookieJar,
            cancelled: &AtomicBool,
        ) {
            loop {
                // While idle, wake now and then to close pooled connections
                // (also those of UI-thread requests) past their time.
                let work = match work_rx.recv_timeout(crate::http::POOL_IDLE_TIMEOUT) {
                    Ok(work) => work,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        crate::http::close_expired_connections();
                        continue;
                    },
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                };
                // The owner is gone: drop the backlog (e.g. a closed
                // browser's queued image fetches) instead of fetching it.
                if cancelled.load(Ordering::SeqCst) {
                    break;
                }
                let (loaded, cookie_updates) =
                    Self::execute_request(&work, tls.as_deref(), &mut cookie_jar);

                let io_result = IoResult {
                    id: work.id,
                    kind: work.kind,
                    result: loaded,
                    cookie_updates,
                    image_key: work.image_key,
                };

                if result_tx.send(io_result).is_err() {
                    break; // Main thread dropped its receiver.
                }
            }
            // The browser is gone, and with it the thread that would close
            // its idle connections. Another browser's go too; it just
            // reconnects.
            crate::http::close_idle_connections();
        }

        /// Execute a single network request.
        ///
        /// Returns the loaded resource and any cookie updates that need
        /// to be applied to the main-thread cookie jar.
        fn execute_request(
            work: &IoWork,
            tls: Option<&dyn TlsProvider>,
            cookie_jar: &mut CookieJar,
        ) -> RequestResult {
            let request = &work.request;
            let url = match Url::parse(&request.url) {
                Some(u) => u,
                None => {
                    return (
                        Err(OasisError::Backend(
                            format!("invalid URL: {}", request.url).into(),
                        )),
                        CookieUpdates::default(),
                    );
                },
            };

            let method = request.method.as_str();
            let extra =
                crate::load_headers(request.referrer.as_deref(), work.cache_validators.as_ref());
            let extra_refs = crate::header_refs(&extra);

            match url.scheme.as_str() {
                "http" | "https" => {
                    let mut recorder = RecordingJar {
                        jar: cookie_jar,
                        ctx: SameSiteContext::new(
                            request.initiator.as_deref(),
                            work.kind == IoRequestKind::PageLoad,
                            method,
                        ),
                        updates: Vec::new(),
                    };
                    let result = crate::http::http_request_with_cookies(
                        method,
                        &url,
                        request.body.as_deref(),
                        &extra_refs,
                        tls,
                        &mut recorder,
                        work.max_redirects,
                    );
                    // Cookies set by hops before a failure still count.
                    let cookie_updates = CookieUpdates {
                        ctx: recorder.ctx,
                        hops: recorder.updates,
                    };
                    let loaded =
                        result.map(|(resp, headers)| LoadedResource::from_http(resp, &headers));
                    (loaded, cookie_updates)
                },
                "gemini" => {
                    let gemini_result = crate::gemini_fetch::gemini_get(&url, tls)
                        .map(LoadedResource::from_response);
                    (gemini_result, CookieUpdates::default())
                },
                scheme => (
                    Err(OasisError::Backend(
                        format!("unsupported network scheme: {scheme}").into(),
                    )),
                    CookieUpdates::default(),
                ),
            }
        }
    }
}

#[cfg(native_net)]
pub use inner::*;

#[cfg(all(test, native_net))]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use oasis_net::tls::TlsProvider;
    use oasis_types::backend::NetworkStream;

    use super::IoThread;
    use crate::cookies::CookieJar;

    /// TLS provider that records when it is dropped.
    struct DropFlagProvider(Arc<AtomicBool>);

    impl Drop for DropFlagProvider {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    impl TlsProvider for DropFlagProvider {
        fn connect_tls(
            &self,
            stream: Box<dyn NetworkStream>,
            _server_name: &str,
        ) -> oasis_types::error::Result<Box<dyn NetworkStream>> {
            Ok(stream)
        }
    }

    #[test]
    fn worker_keeps_tls_provider_alive_after_caller_drops_it() {
        let dropped = Arc::new(AtomicBool::new(false));
        let provider: Arc<dyn TlsProvider> = Arc::new(DropFlagProvider(Arc::clone(&dropped)));

        let io = IoThread::spawn(Some(Arc::clone(&provider)), CookieJar::new())
            .expect("spawn I/O thread");
        // The caller's handle goes away (e.g. `set_tls_provider` replaced it).
        drop(provider);
        assert!(
            !dropped.load(Ordering::SeqCst),
            "provider must outlive the I/O thread that references it"
        );

        // Joining the worker releases the last strong reference.
        drop(io);
        assert!(dropped.load(Ordering::SeqCst));
    }

    /// Dropping the thread while a request is blocked on a stalled server
    /// must not block the dropping (UI) thread until the request returns,
    /// and the worker must exit once it does, skipping queued work.
    #[test]
    fn drop_with_request_in_flight_does_not_block() {
        use std::io::Read;
        use std::net::TcpListener;
        use std::time::{Duration, Instant};

        use super::IoRequestKind;
        use crate::{HttpMethod, ResourceRequest, ResourceSource};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let (accepted_tx, accepted_rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let mut conns = Vec::new();
            // Accept the first request, stall it, then answer it.
            if let Ok((mut c, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = c.read(&mut buf);
                let _ = accepted_tx.send(());
                std::thread::sleep(Duration::from_millis(600));
                use std::io::Write;
                let _ = c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
                conns.push(c);
            }
            // Any further request would be the abandoned backlog.
            listener.set_nonblocking(true).expect("nonblocking");
            let deadline = Instant::now() + Duration::from_millis(800);
            let mut extra = 0;
            while Instant::now() < deadline {
                if listener.accept().is_ok() {
                    extra += 1;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            extra
        });

        let mut io = IoThread::spawn(None, CookieJar::new()).expect("spawn");
        let req = |path: &str| ResourceRequest {
            url: format!("http://127.0.0.1:{port}{path}"),
            base_url: None,
            source: ResourceSource::Network,
            method: HttpMethod::Get,
            body: None,
            referrer: None,
            initiator: None,
        };
        io.send(IoRequestKind::PageLoad, req("/slow"), None, None);
        for i in 0..5 {
            io.send(IoRequestKind::Image, req(&format!("/img{i}")), None, None);
        }
        accepted_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("server saw the first request");
        let start = Instant::now();
        drop(io);
        assert!(
            start.elapsed() < Duration::from_millis(300),
            "drop blocked for {:?}",
            start.elapsed()
        );
        let extra = server.join().expect("server thread");
        assert_eq!(extra, 0, "queued requests must be abandoned after drop");
    }
}
