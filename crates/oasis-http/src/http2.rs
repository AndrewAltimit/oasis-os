//! Minimal synchronous HTTP/2 client (RFC 9113) for TLS connections where
//! ALPN selected `h2`.
//!
//! Scope:
//!
//! * One request at a time per connection, each on its own stream
//!   ([`H2Session`]); no multiplexing.
//! * Request bodies up to the caller's limit, streamed out respecting
//!   the initial flow-control window; only on a connection's first
//!   request, so the peer's window never needs tracking.
//! * Response bodies up to 8 MB (same cap as the HTTP/1.1 path),
//!   streamed back as DATA frames. Flow control is handled by
//!   opening a generous initial window and sending `WINDOW_UPDATE`
//!   for every DATA frame to keep traffic flowing.
//! * Full HPACK decode for server headers; encoder uses the simple
//!   literal-without-indexing path (see the `hpack` sibling module).
//! * Gracefully declines server push by RST_STREAM'ing any
//!   `PUSH_PROMISE`.
//!
//! HTTP/2 multiplexing, prioritization, and ALTSVC are out of scope —
//! they add complexity without meaningfully improving "can this page
//! load on our browser" compatibility.

use std::collections::VecDeque;
use std::io::{self, Read, Write};

use oasis_types::error::{OasisError, Result};

use super::Url;
use super::hpack::{DynamicTable, decode_block_limited, encode_literal};
use super::http::HttpResponse;

// --- Constants -------------------------------------------------------

/// HTTP/2 connection preface, RFC 9113 §3.4.
const CLIENT_PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

/// Maximum response body we're willing to buffer.
const MAX_BODY_SIZE: usize = 8 * 1024 * 1024;

/// Generous initial stream window so we don't stall on normal pages.
const INITIAL_WINDOW_SIZE: u32 = 1_048_576;

/// Maximum frame payload we're willing to accept from the peer.
const MAX_FRAME_SIZE: u32 = 1 << 20; // 1 MiB

/// Header table size we advertise to the peer.
const HEADER_TABLE_SIZE: usize = 4096;

/// `SETTINGS_MAX_HEADER_LIST_SIZE` we advertise and enforce: the cap on
/// the encoded header block (HEADERS + CONTINUATION payloads) and on the
/// decoded header list.
const MAX_HEADER_LIST_SIZE: usize = 64 * 1024;

/// The peer's `SETTINGS_MAX_FRAME_SIZE` before its SETTINGS arrive, and
/// the floor every peer must accept (RFC 9113 §4.2): our outgoing frames
/// never exceed it.
const DEFAULT_MAX_FRAME_SIZE: usize = 16_384;

/// Frames that carry no response progress (PING, SETTINGS, PRIORITY,
/// WINDOW_UPDATE, empty DATA, frames on other streams, unknown types)
/// tolerated per response before the connection is dropped with
/// `ENHANCE_YOUR_CALM` -- the HTTP/2 "ping / settings / empty frame
/// flood" DoS class (CVE-2019-9512, -9515, -9518). Real servers send a
/// handful.
const MAX_IDLE_FRAMES: u32 = 1024;

// --- Frame types (RFC 9113 §11.2) ------------------------------------

const FRAME_DATA: u8 = 0x0;
const FRAME_HEADERS: u8 = 0x1;
const FRAME_PRIORITY: u8 = 0x2;
const FRAME_RST_STREAM: u8 = 0x3;
const FRAME_SETTINGS: u8 = 0x4;
const FRAME_PUSH_PROMISE: u8 = 0x5;
const FRAME_PING: u8 = 0x6;
const FRAME_GOAWAY: u8 = 0x7;
const FRAME_WINDOW_UPDATE: u8 = 0x8;
const FRAME_CONTINUATION: u8 = 0x9;

// Flags
const FLAG_END_STREAM: u8 = 0x1;
const FLAG_ACK: u8 = 0x1;
const FLAG_END_HEADERS: u8 = 0x4;
const FLAG_PADDED: u8 = 0x8;
const FLAG_PRIORITY: u8 = 0x20;

// Settings identifiers (RFC 9113 §6.5.2)
const SETTINGS_HEADER_TABLE_SIZE: u16 = 0x1;
const SETTINGS_ENABLE_PUSH: u16 = 0x2;
const SETTINGS_MAX_CONCURRENT_STREAMS: u16 = 0x3;
const SETTINGS_INITIAL_WINDOW_SIZE: u16 = 0x4;
const SETTINGS_MAX_FRAME_SIZE: u16 = 0x5;
const SETTINGS_MAX_HEADER_LIST_SIZE: u16 = 0x6;

// Error codes (RFC 9113 §7)
const ERROR_CODE_NO_ERROR: u32 = 0x0;
const ERROR_CODE_PROTOCOL_ERROR: u32 = 0x1;
const ERROR_CODE_FLOW_CONTROL_ERROR: u32 = 0x3;
const ERROR_CODE_FRAME_SIZE_ERROR: u32 = 0x6;
const ERROR_CODE_REFUSED_STREAM: u32 = 0x7;
const ERROR_CODE_CANCEL: u32 = 0x8;
const ERROR_CODE_COMPRESSION_ERROR: u32 = 0x9;
const ERROR_CODE_ENHANCE_YOUR_CALM: u32 = 0xb;

// --- Frame header ----------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct FrameHeader {
    length: u32,
    frame_type: u8,
    flags: u8,
    stream_id: u32,
}

fn read_exact<R: Read>(r: &mut R, buf: &mut [u8]) -> Result<()> {
    let mut read = 0;
    while read < buf.len() {
        match r.read(&mut buf[read..]) {
            Ok(0) => {
                return Err(OasisError::Backend(
                    "HTTP/2: unexpected EOF in frame".into(),
                ));
            },
            Ok(n) => read += n,
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(OasisError::Backend(format!("HTTP/2 read: {e}").into()));
            },
        }
    }
    Ok(())
}

fn read_frame_header<R: Read>(r: &mut R) -> Result<FrameHeader> {
    let mut hdr = [0u8; 9];
    read_exact(r, &mut hdr)?;
    let length = ((hdr[0] as u32) << 16) | ((hdr[1] as u32) << 8) | (hdr[2] as u32);
    let frame_type = hdr[3];
    let flags = hdr[4];
    let stream_id = (((hdr[5] & 0x7f) as u32) << 24)
        | ((hdr[6] as u32) << 16)
        | ((hdr[7] as u32) << 8)
        | (hdr[8] as u32);
    Ok(FrameHeader {
        length,
        frame_type,
        flags,
        stream_id,
    })
}

fn write_frame_header<W: Write>(
    w: &mut W,
    length: u32,
    frame_type: u8,
    flags: u8,
    stream_id: u32,
) -> Result<()> {
    let hdr = [
        ((length >> 16) & 0xff) as u8,
        ((length >> 8) & 0xff) as u8,
        (length & 0xff) as u8,
        frame_type,
        flags,
        ((stream_id >> 24) & 0x7f) as u8,
        ((stream_id >> 16) & 0xff) as u8,
        ((stream_id >> 8) & 0xff) as u8,
        (stream_id & 0xff) as u8,
    ];
    w.write_all(&hdr)
        .map_err(|e| OasisError::Backend(format!("HTTP/2 write: {e}").into()))
}

fn write_all<W: Write>(w: &mut W, data: &[u8]) -> Result<()> {
    w.write_all(data)
        .map_err(|e| OasisError::Backend(format!("HTTP/2 write: {e}").into()))
}

// --- Public entry point ---------------------------------------------

/// Unread bytes a server may send on an idle connection before it is
/// given up instead of buffered (it has no reason to send more than a few
/// control frames).
const MAX_IDLE_BYTES: usize = 16 * 1024;

/// Client side of one HTTP/2 connection, used for one request at a time.
///
/// Holds everything that outlives a stream: the HPACK decoding table, the
/// next stream id and the connection flow-control window. The transport is
/// passed to each call and must always be the same one.
pub struct H2Session {
    /// Header table of the peer's encoder.
    table: DynamicTable,
    /// Stream id of the next request (client streams are odd).
    next_stream_id: u32,
    /// Bytes the peer sent while the connection was idle.
    pending: VecDeque<u8>,
    /// Received bytes not yet credited to the connection window. The end
    /// of a response is credited with the next request, not at once: the
    /// server may already have closed the connection.
    uncredited: u32,
    /// No further request may be sent on this connection.
    closing: bool,
    /// Response headers for the latest request have arrived.
    response_started: bool,
}

impl Default for H2Session {
    fn default() -> Self {
        Self::new()
    }
}

impl H2Session {
    /// State for a connection that just completed its TLS handshake with
    /// ALPN having selected `h2`.
    pub fn new() -> Self {
        Self {
            table: DynamicTable::new(HEADER_TABLE_SIZE),
            next_stream_id: 1,
            pending: VecDeque::new(),
            uncredited: 0,
            closing: false,
            response_started: false,
        }
    }

    /// Whether another request may follow the last one, which succeeded.
    pub fn is_reusable(&self) -> bool {
        !self.closing && self.next_stream_id < 1 << 31
    }

    /// Whether the peer began to answer the latest request. If it did not,
    /// a failed request with a safe method may be sent again.
    pub fn response_started(&self) -> bool {
        self.response_started
    }

    /// Whether the idle connection is still open for requests. `stream`
    /// must be non-blocking. Frames that arrived meanwhile are kept for
    /// the next request to process.
    pub(super) fn is_quiet(&mut self, stream: &mut impl Read) -> bool {
        let mut buf = [0u8; 1024];
        loop {
            match stream.read(&mut buf) {
                Ok(0) => return false,
                Ok(n) if self.pending.len() + n <= MAX_IDLE_BYTES => {
                    self.pending.extend(&buf[..n]);
                },
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                _ => return false,
            }
        }
        // A GOAWAY ends the connection: don't start a request on it.
        let mut frames: &[u8] = self.pending.make_contiguous();
        while let Ok(fh) = read_frame_header(&mut frames) {
            if fh.frame_type == FRAME_GOAWAY {
                return false;
            }
            frames = frames.get(fh.length as usize..).unwrap_or_default();
        }
        true
    }

    /// Send a request on the next stream (the first one is preceded by the
    /// connection preface) and read frames until the server ends the
    /// stream. After an error the connection must be dropped.
    pub fn request<S: Read + Write>(
        &mut self,
        stream: &mut S,
        method: &str,
        url: &Url,
        body: Option<&[u8]>,
        extra_headers: &[(&str, &str)],
    ) -> Result<HttpResponse> {
        self.response_started = false;

        // HTTP/2's default initial send window is 64 KiB (RFC 9113
        // §6.9.2), per stream and for the connection as a whole; anything
        // bigger would need us to track the peer's WINDOW_UPDATE frames.
        if let Some(data) = body
            && (data.len() > 65_535 || self.next_stream_id != 1)
        {
            return Err(OasisError::Backend(
                "HTTP/2: request body exceeds default send window".into(),
            ));
        }

        // Everything goes out in one write: one TLS record, and no small
        // segments waiting for ACKs.
        let mut out = Vec::new();
        if self.next_stream_id == 1 {
            write_all(&mut out, CLIENT_PREFACE)?;
            send_initial_settings(&mut out)?;
        }
        if self.uncredited > 0 {
            send_window_update(&mut out, 0, std::mem::take(&mut self.uncredited))?;
        }
        let stream_id = self.next_stream_id;
        self.next_stream_id += 2;
        // HEADERS are fragmented into CONTINUATION frames if the block
        // exceeds the default MAX_FRAME_SIZE (16 KiB is HTTP/2's floor and
        // also the peer's initial limit before SETTINGS arrives).
        let header_block =
            encode_request_headers(method, url, body.map(|b| b.len()), extra_headers);
        write_header_block(&mut out, &header_block, stream_id, body.is_none())?;
        // The body goes out as DATA frames of at most the default
        // MAX_FRAME_SIZE, END_STREAM on the last.
        if let Some(data) = body {
            write_body(&mut out, data, stream_id)?;
        }
        write_all(stream, &out)?;

        self.read_response(stream, stream_id)
    }
}

/// A transport whose reads first drain the bytes received while idle.
struct Resumed<'a, S> {
    pending: VecDeque<u8>,
    stream: &'a mut S,
}

impl<S: Read> Read for Resumed<'_, S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pending.is_empty() {
            self.stream.read(buf)
        } else {
            self.pending.read(buf)
        }
    }
}

impl<S: Write> Write for Resumed<'_, S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// Write a HEADERS frame, splitting into CONTINUATION frames if the
/// block is larger than the HTTP/2 default `MAX_FRAME_SIZE` (16 KiB).
/// This keeps us conformant even if a server advertises the spec
/// minimum.
fn write_header_block<W: Write>(
    w: &mut W,
    block: &[u8],
    stream_id: u32,
    end_stream: bool,
) -> Result<()> {
    let es_flag = if end_stream { FLAG_END_STREAM } else { 0 };

    if block.len() <= DEFAULT_MAX_FRAME_SIZE {
        let flags = FLAG_END_HEADERS | es_flag;
        write_frame_header(w, block.len() as u32, FRAME_HEADERS, flags, stream_id)?;
        write_all(w, block)?;
        return Ok(());
    }

    // First chunk as HEADERS (with END_STREAM if requested, but not
    // END_HEADERS), remaining chunks as CONTINUATION, final CONTINUATION
    // with END_HEADERS.
    let (first, rest) = block.split_at(DEFAULT_MAX_FRAME_SIZE);
    write_frame_header(w, first.len() as u32, FRAME_HEADERS, es_flag, stream_id)?;
    write_all(w, first)?;

    let mut cursor = rest;
    while !cursor.is_empty() {
        let take = cursor.len().min(DEFAULT_MAX_FRAME_SIZE);
        let (chunk, tail) = cursor.split_at(take);
        let flags = if tail.is_empty() { FLAG_END_HEADERS } else { 0 };
        write_frame_header(w, chunk.len() as u32, FRAME_CONTINUATION, flags, stream_id)?;
        write_all(w, chunk)?;
        cursor = tail;
    }
    Ok(())
}

/// Write a request body as DATA frames no larger than
/// [`DEFAULT_MAX_FRAME_SIZE`], with END_STREAM on the last one (an empty
/// body is one empty END_STREAM frame).
///
/// Regression: the body used to go out as one frame, which every server
/// keeping the default 16 KiB `MAX_FRAME_SIZE` (nginx, most CDNs) must
/// reject with FRAME_SIZE_ERROR for any POST over 16 KiB.
fn write_body<W: Write>(w: &mut W, data: &[u8], stream_id: u32) -> Result<()> {
    let mut chunks = data.chunks(DEFAULT_MAX_FRAME_SIZE).peekable();
    if chunks.peek().is_none() {
        return write_frame_header(w, 0, FRAME_DATA, FLAG_END_STREAM, stream_id);
    }
    while let Some(chunk) = chunks.next() {
        let flags = if chunks.peek().is_none() {
            FLAG_END_STREAM
        } else {
            0
        };
        write_frame_header(w, chunk.len() as u32, FRAME_DATA, flags, stream_id)?;
        write_all(w, chunk)?;
    }
    Ok(())
}

// --- Settings --------------------------------------------------------

fn send_initial_settings<W: Write>(w: &mut W) -> Result<()> {
    // Advertise our receive preferences. Each setting is 2 bytes id + 4 bytes value.
    let mut payload = Vec::with_capacity(24);
    push_setting(&mut payload, SETTINGS_ENABLE_PUSH, 0);
    push_setting(
        &mut payload,
        SETTINGS_INITIAL_WINDOW_SIZE,
        INITIAL_WINDOW_SIZE,
    );
    push_setting(&mut payload, SETTINGS_MAX_FRAME_SIZE, MAX_FRAME_SIZE);
    push_setting(
        &mut payload,
        SETTINGS_HEADER_TABLE_SIZE,
        HEADER_TABLE_SIZE as u32,
    );
    push_setting(
        &mut payload,
        SETTINGS_MAX_HEADER_LIST_SIZE,
        MAX_HEADER_LIST_SIZE as u32,
    );
    // Only one concurrent stream (push is off, and we never have two
    // requests in flight).
    push_setting(&mut payload, SETTINGS_MAX_CONCURRENT_STREAMS, 1);

    write_frame_header(w, payload.len() as u32, FRAME_SETTINGS, 0, 0)?;
    write_all(w, &payload)?;

    // Also open the connection-level flow-control window to match
    // INITIAL_WINDOW_SIZE so we don't immediately stall.
    let delta = INITIAL_WINDOW_SIZE.saturating_sub(65_535);
    if delta > 0 {
        send_window_update(w, 0, delta)?;
    }
    Ok(())
}

fn push_setting(buf: &mut Vec<u8>, id: u16, value: u32) {
    buf.extend_from_slice(&id.to_be_bytes());
    buf.extend_from_slice(&value.to_be_bytes());
}

fn send_settings_ack<W: Write>(w: &mut W) -> Result<()> {
    write_frame_header(w, 0, FRAME_SETTINGS, FLAG_ACK, 0)
}

fn send_window_update<W: Write>(w: &mut W, stream_id: u32, delta: u32) -> Result<()> {
    write_frame_header(w, 4, FRAME_WINDOW_UPDATE, 0, stream_id)?;
    write_all(w, &delta.to_be_bytes())
}

fn send_rst_stream<W: Write>(w: &mut W, stream_id: u32, error_code: u32) -> Result<()> {
    write_frame_header(w, 4, FRAME_RST_STREAM, 0, stream_id)?;
    write_all(w, &error_code.to_be_bytes())
}

fn send_goaway<W: Write>(w: &mut W, last_stream: u32, error_code: u32) -> Result<()> {
    let mut payload = Vec::with_capacity(8);
    payload.extend_from_slice(&last_stream.to_be_bytes());
    payload.extend_from_slice(&error_code.to_be_bytes());
    write_frame_header(w, payload.len() as u32, FRAME_GOAWAY, 0, 0)?;
    write_all(w, &payload)
}

fn send_ping_ack<W: Write>(w: &mut W, opaque: &[u8; 8]) -> Result<()> {
    write_frame_header(w, 8, FRAME_PING, FLAG_ACK, 0)?;
    write_all(w, opaque)
}

// --- Request header encoding ----------------------------------------

fn encode_request_headers(
    method: &str,
    url: &Url,
    body_len: Option<usize>,
    extra_headers: &[(&str, &str)],
) -> Vec<u8> {
    let mut out = Vec::new();

    // Pseudo-headers must come first, in this order.
    encode_literal(&mut out, ":method", method);
    encode_literal(&mut out, ":scheme", &url.scheme);

    // `request_target` normalizes "" to "/" (some servers reject an
    // empty :path) and percent-encodes controls / space / non-ASCII.
    encode_literal(&mut out, ":path", &url.request_target());

    let default_port = if url.scheme == "https" { 443 } else { 80 };
    let authority = match url.port {
        Some(p) if p != default_port => format!("{}:{}", url.host, p),
        _ => url.host.clone(),
    };
    encode_literal(&mut out, ":authority", &authority);

    // Regular headers. HTTP/2 requires header names to be lowercase.
    let mut saw_ua = false;
    let mut saw_accept = false;
    let mut saw_accept_encoding = false;
    let mut saw_content_type = false;
    let mut saw_content_length = false;
    for (name, value) in extra_headers {
        let lower = name.to_ascii_lowercase();
        // Skip connection-specific headers that are banned in HTTP/2
        // (RFC 9113 §8.2.2).
        if is_connection_specific(&lower) {
            continue;
        }
        match lower.as_str() {
            "user-agent" => saw_ua = true,
            "accept" => saw_accept = true,
            "accept-encoding" => saw_accept_encoding = true,
            "content-type" => saw_content_type = true,
            "content-length" => saw_content_length = true,
            _ => {},
        }
        encode_literal(&mut out, &lower, value);
    }
    if !saw_ua {
        encode_literal(&mut out, "user-agent", "OASIS/1.0");
    }
    if !saw_accept {
        encode_literal(&mut out, "accept", "*/*");
    }
    if !saw_accept_encoding {
        encode_literal(&mut out, "accept-encoding", "gzip, deflate, br");
    }
    if let Some(len) = body_len {
        if !saw_content_type {
            encode_literal(
                &mut out,
                "content-type",
                "application/x-www-form-urlencoded",
            );
        }
        if !saw_content_length {
            // Content-length is optional in HTTP/2 when END_STREAM
            // terminates the body, but strict API gateways reject
            // body-carrying requests without it.
            encode_literal(&mut out, "content-length", &len.to_string());
        }
    }

    out
}

fn is_connection_specific(name: &str) -> bool {
    matches!(
        name,
        "connection"
            | "transfer-encoding"
            | "upgrade"
            | "keep-alive"
            | "proxy-connection"
            | "host"
            // `te` is allowed only with value "trailers"; we just drop it.
            | "te"
    )
}

// --- Response read loop ---------------------------------------------

impl H2Session {
    /// Read frames until stream `stream_id` ends.
    fn read_response<S: Read + Write>(
        &mut self,
        transport: &mut S,
        stream_id: u32,
    ) -> Result<HttpResponse> {
        let stream = &mut Resumed {
            pending: std::mem::take(&mut self.pending),
            stream: transport,
        };
        let mut header_buf: Vec<u8> = Vec::new();
        let mut waiting_continuation = false;

        let mut response_headers: Option<Vec<(String, String)>> = None;
        let mut body: Vec<u8> = Vec::new();
        let mut stream_closed = false;

        // Deadline to bound the read loop in case the server misbehaves.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut idle_frames = 0u32;

        // Keep reading while the request stream is still open, or while
        // we're still stitching CONTINUATION frames together (END_STREAM
        // can arrive on the HEADERS frame before END_HEADERS completes
        // the block, and we must still read the CONTINUATIONs).
        while !stream_closed || waiting_continuation {
            if std::time::Instant::now() > deadline {
                return Err(OasisError::Backend("HTTP/2 response timed out".into()));
            }

            let fh = read_frame_header(stream)?;
            // RFC 9113 §4.2: a frame larger than our advertised
            // SETTINGS_MAX_FRAME_SIZE is a FRAME_SIZE_ERROR. Checked on the
            // header, before the payload is allocated.
            if fh.length > MAX_FRAME_SIZE {
                let _ = send_goaway(stream, 0, ERROR_CODE_FRAME_SIZE_ERROR);
                return Err(OasisError::Backend(
                    format!("HTTP/2 frame too large: {}", fh.length).into(),
                ));
            }
            if waiting_continuation && fh.frame_type != FRAME_CONTINUATION {
                let _ = send_goaway(stream, 0, ERROR_CODE_PROTOCOL_ERROR);
                return Err(OasisError::Backend(
                    "HTTP/2: expected CONTINUATION frame".into(),
                ));
            }

            // Read payload.
            let mut payload = vec![0u8; fh.length as usize];
            read_exact(stream, &mut payload)?;

            let progress = match fh.frame_type {
                FRAME_HEADERS | FRAME_CONTINUATION => fh.stream_id == stream_id,
                FRAME_DATA => {
                    fh.stream_id == stream_id
                        && (!payload.is_empty() || fh.flags & FLAG_END_STREAM != 0)
                },
                FRAME_RST_STREAM | FRAME_GOAWAY => true,
                _ => false,
            };
            if !progress {
                idle_frames += 1;
                if idle_frames > MAX_IDLE_FRAMES {
                    let _ = send_goaway(stream, 0, ERROR_CODE_ENHANCE_YOUR_CALM);
                    return Err(OasisError::Backend(
                        "HTTP/2: too many frames without response progress".into(),
                    ));
                }
            }

            match fh.frame_type {
                FRAME_SETTINGS => {
                    // SETTINGS, like PING, is connection-level and MUST
                    // carry stream_id == 0 (RFC 9113 §6.5).
                    if fh.stream_id != 0 {
                        let _ = send_goaway(stream, 0, ERROR_CODE_PROTOCOL_ERROR);
                        return Err(OasisError::Backend(
                            "HTTP/2: SETTINGS on non-zero stream".into(),
                        ));
                    }
                    if fh.flags & FLAG_ACK != 0 {
                        // Server ACK'd our settings. RFC 9113 §6.5:
                        // "Receipt of a SETTINGS frame with the ACK flag
                        //  set and a length field value other than 0 MUST
                        //  be treated as a connection error of type
                        //  FRAME_SIZE_ERROR."
                        if !payload.is_empty() {
                            let _ = send_goaway(stream, 0, ERROR_CODE_FRAME_SIZE_ERROR);
                            return Err(OasisError::Backend(
                                "HTTP/2: SETTINGS ACK with non-empty payload".into(),
                            ));
                        }
                    } else {
                        if !payload.len().is_multiple_of(6) {
                            let _ = send_goaway(stream, 0, ERROR_CODE_FRAME_SIZE_ERROR);
                            return Err(OasisError::Backend(
                                "HTTP/2: malformed SETTINGS frame".into(),
                            ));
                        }
                        // Walk the 6-byte entries. We only care about a
                        // handful; everything else we accept silently.
                        // RFC 9113 §6.5.2 gives the legal bounds and
                        // requires FLOW_CONTROL_ERROR / PROTOCOL_ERROR on
                        // out-of-range values.
                        let mut i = 0;
                        while i + 6 <= payload.len() {
                            let id = u16::from_be_bytes([payload[i], payload[i + 1]]);
                            let val = u32::from_be_bytes([
                                payload[i + 2],
                                payload[i + 3],
                                payload[i + 4],
                                payload[i + 5],
                            ]);
                            i += 6;
                            match id {
                                SETTINGS_INITIAL_WINDOW_SIZE if val > 0x7fff_ffff => {
                                    let _ = send_goaway(stream, 0, ERROR_CODE_FLOW_CONTROL_ERROR);
                                    return Err(OasisError::Backend(
                                        "HTTP/2: FLOW_CONTROL_ERROR on INITIAL_WINDOW_SIZE".into(),
                                    ));
                                },
                                SETTINGS_MAX_FRAME_SIZE
                                    if !(16_384..=16_777_215).contains(&val) =>
                                {
                                    let _ = send_goaway(stream, 0, ERROR_CODE_PROTOCOL_ERROR);
                                    return Err(OasisError::Backend(
                                        "HTTP/2: PROTOCOL_ERROR on MAX_FRAME_SIZE".into(),
                                    ));
                                },
                                SETTINGS_ENABLE_PUSH if val > 1 => {
                                    let _ = send_goaway(stream, 0, ERROR_CODE_PROTOCOL_ERROR);
                                    return Err(OasisError::Backend(
                                        "HTTP/2: PROTOCOL_ERROR on ENABLE_PUSH".into(),
                                    ));
                                },
                                SETTINGS_MAX_CONCURRENT_STREAMS if val == 0 => self.closing = true,
                                _ => {},
                            }
                        }
                        send_settings_ack(stream)?;
                    }
                },
                FRAME_HEADERS => {
                    if fh.stream_id == 0 {
                        // HEADERS on the connection stream is a protocol
                        // error (RFC 9113 §6.2). RST_STREAM on 0 is itself
                        // illegal, so we must escalate to a connection
                        // error via GOAWAY.
                        let _ = send_goaway(stream, 0, ERROR_CODE_PROTOCOL_ERROR);
                        return Err(OasisError::Backend("HTTP/2: HEADERS on stream 0".into()));
                    }
                    if fh.stream_id != stream_id {
                        // Stray frame on an unknown stream: reset it. Its
                        // block is not decoded, so the HPACK table is out of
                        // sync from here on.
                        self.closing = true;
                        send_rst_stream(stream, fh.stream_id, ERROR_CODE_CANCEL)?;
                        continue;
                    }
                    self.response_started = true;
                    let block = strip_headers_padding_and_priority(&payload, fh.flags)?;
                    extend_header_block(stream, &mut header_buf, block)?;

                    if fh.flags & FLAG_END_HEADERS != 0 {
                        let headers = decode_header_block(stream, &header_buf, &mut self.table)?;
                        keep_final_headers(&mut response_headers, headers);
                        header_buf.clear();
                        waiting_continuation = false;
                    } else {
                        waiting_continuation = true;
                    }

                    if fh.flags & FLAG_END_STREAM != 0 {
                        stream_closed = true;
                    }
                },
                FRAME_CONTINUATION => {
                    if fh.stream_id != stream_id || !waiting_continuation {
                        let _ = send_goaway(stream, 0, ERROR_CODE_PROTOCOL_ERROR);
                        return Err(OasisError::Backend(
                            "HTTP/2: unexpected CONTINUATION".into(),
                        ));
                    }
                    extend_header_block(stream, &mut header_buf, &payload)?;
                    if fh.flags & FLAG_END_HEADERS != 0 {
                        let headers = decode_header_block(stream, &header_buf, &mut self.table)?;
                        keep_final_headers(&mut response_headers, headers);
                        header_buf.clear();
                        waiting_continuation = false;
                    }
                },
                FRAME_DATA => {
                    if fh.stream_id == 0 {
                        // DATA on stream 0 is a connection-level protocol
                        // error (RFC 9113 §6.1). Same escalation as above.
                        let _ = send_goaway(stream, 0, ERROR_CODE_PROTOCOL_ERROR);
                        return Err(OasisError::Backend("HTTP/2: DATA on stream 0".into()));
                    }
                    if fh.stream_id != stream_id {
                        // The bytes still used up connection-level window.
                        if !payload.is_empty() {
                            send_window_update(stream, 0, fh.length)?;
                        }
                        send_rst_stream(stream, fh.stream_id, ERROR_CODE_CANCEL)?;
                        continue;
                    }
                    let data = strip_data_padding(&payload, fh.flags)?;
                    if body.len() + data.len() > MAX_BODY_SIZE {
                        send_rst_stream(stream, stream_id, ERROR_CODE_CANCEL)?;
                        send_goaway(stream, 0, ERROR_CODE_CANCEL)?;
                        return Err(OasisError::Backend(
                            "HTTP/2 response body exceeds 8 MB limit".into(),
                        ));
                    }
                    body.extend_from_slice(data);

                    // Replenish the flow-control window (both connection
                    // and stream) so the server can keep sending. The whole
                    // payload counts, padding included (RFC 9113 §6.1):
                    // crediting only the data let a padding-heavy server
                    // drain the window and stall until the deadline.
                    if fh.flags & FLAG_END_STREAM != 0 {
                        self.uncredited += fh.length;
                    } else if !payload.is_empty() {
                        send_window_update(stream, 0, fh.length)?;
                        send_window_update(stream, stream_id, fh.length)?;
                    }

                    if fh.flags & FLAG_END_STREAM != 0 {
                        stream_closed = true;
                    }
                },
                FRAME_WINDOW_UPDATE if payload.len() != 4 => {
                    let _ = send_goaway(stream, 0, ERROR_CODE_FRAME_SIZE_ERROR);
                    return Err(OasisError::Backend(
                        "HTTP/2: WINDOW_UPDATE payload not 4 bytes".into(),
                    ));
                },
                FRAME_WINDOW_UPDATE => {
                    // We don't track our send window precisely — request
                    // bodies are capped at 65k above, so updates are moot.
                },
                FRAME_PING => {
                    // RFC 9113 §6.7 — PING is a connection-level frame and
                    // MUST carry stream_id == 0. Anything else is a
                    // connection error.
                    if fh.stream_id != 0 {
                        let _ = send_goaway(stream, 0, ERROR_CODE_PROTOCOL_ERROR);
                        return Err(OasisError::Backend(
                            "HTTP/2: PING on non-zero stream".into(),
                        ));
                    }
                    if payload.len() != 8 {
                        let _ = send_goaway(stream, 0, ERROR_CODE_FRAME_SIZE_ERROR);
                        return Err(OasisError::Backend("HTTP/2: malformed PING".into()));
                    }
                    if fh.flags & FLAG_ACK == 0 {
                        let mut op = [0u8; 8];
                        op.copy_from_slice(&payload);
                        send_ping_ack(stream, &op)?;
                    }
                },
                FRAME_RST_STREAM => {
                    // RFC 9113 §6.4 — RST_STREAM on stream 0 is a
                    // connection error. We cannot reply with RST_STREAM on
                    // 0 (also illegal); escalate to GOAWAY.
                    if fh.stream_id == 0 {
                        let _ = send_goaway(stream, 0, ERROR_CODE_PROTOCOL_ERROR);
                        return Err(OasisError::Backend("HTTP/2: RST_STREAM on stream 0".into()));
                    }
                    if payload.len() != 4 {
                        let _ = send_goaway(stream, 0, ERROR_CODE_FRAME_SIZE_ERROR);
                        return Err(OasisError::Backend(
                            "HTTP/2: RST_STREAM payload not 4 bytes".into(),
                        ));
                    }
                    if fh.stream_id == stream_id {
                        let code =
                            u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                        return Err(OasisError::Backend(
                            format!("HTTP/2 stream reset by peer, code={code}").into(),
                        ));
                    }
                },
                FRAME_GOAWAY => {
                    // No new streams on this connection, but the server still
                    // finishes those up to `last_stream`: nginx announces its
                    // `keepalive_requests` limit this way ahead of a normal
                    // response. Later streams were not acted upon.
                    self.closing = true;
                    let (Some(last), Some(code)) = (payload.first_chunk(), payload.get(4..8))
                    else {
                        let _ = send_goaway(stream, 0, ERROR_CODE_FRAME_SIZE_ERROR);
                        return Err(OasisError::Backend("HTTP/2: malformed GOAWAY".into()));
                    };
                    let last_stream = u32::from_be_bytes(*last) & 0x7fff_ffff;
                    if last_stream < stream_id || code != ERROR_CODE_NO_ERROR.to_be_bytes() {
                        return Err(OasisError::Backend(
                            format!("HTTP/2 GOAWAY from peer, code={code:?}").into(),
                        ));
                    }
                },
                FRAME_PUSH_PROMISE => {
                    // RFC 9113 §6.6 — we sent ENABLE_PUSH=0, so this is a
                    // protocol error. Reject cleanly. The promised stream
                    // ID lives after any PADDED byte, so strip padding
                    // before indexing.
                    let body_slice = if fh.flags & FLAG_PADDED != 0 {
                        if payload.is_empty() {
                            return Err(OasisError::Backend(
                                "HTTP/2: PUSH_PROMISE PADDED with empty frame".into(),
                            ));
                        }
                        let pad_len = payload[0] as usize;
                        if 1 + pad_len > payload.len() {
                            return Err(OasisError::Backend(
                                "HTTP/2: PUSH_PROMISE pad_len too large".into(),
                            ));
                        }
                        &payload[1..payload.len() - pad_len]
                    } else {
                        &payload[..]
                    };
                    // A PUSH_PROMISE that doesn't carry the 4-byte promised
                    // stream ID is malformed — treat as a connection-level
                    // protocol error (RFC 9113 §6.6).
                    if body_slice.len() < 4 {
                        let _ = send_goaway(stream, 0, ERROR_CODE_PROTOCOL_ERROR);
                        return Err(OasisError::Backend(
                            "HTTP/2: PUSH_PROMISE too short for promised stream ID".into(),
                        ));
                    }
                    let promised = u32::from_be_bytes([
                        body_slice[0] & 0x7f,
                        body_slice[1],
                        body_slice[2],
                        body_slice[3],
                    ]);
                    if promised == 0 {
                        send_goaway(stream, 0, ERROR_CODE_PROTOCOL_ERROR)?;
                        return Err(OasisError::Backend(
                            "HTTP/2: PUSH_PROMISE with promised stream 0".into(),
                        ));
                    }
                    send_rst_stream(stream, promised, ERROR_CODE_REFUSED_STREAM)?;
                },
                FRAME_PRIORITY => {
                    // Deprecated in RFC 9113 but still legal. Ignore.
                },
                _ => {
                    // Unknown frame types must be ignored (RFC 9113 §4.1).
                },
            }
        }

        let headers = response_headers
            .ok_or_else(|| OasisError::Backend("HTTP/2: stream ended without headers".into()))?;

        // Extract :status, strip pseudo-headers from the rest.
        let mut status_code: u16 = 0;
        let mut regular: Vec<(String, String)> = Vec::with_capacity(headers.len());
        for (name, value) in headers {
            if let Some(stripped) = name.strip_prefix(':') {
                if stripped == "status" {
                    status_code = value.parse().unwrap_or(0);
                }
                // Other pseudo-headers (RFC 9113 §8.3.1 lists none for
                // responses) are dropped.
                continue;
            }
            regular.push((name, value));
        }

        if status_code == 0 {
            return Err(OasisError::Backend(
                "HTTP/2: response missing :status".into(),
            ));
        }

        self.pending = std::mem::take(&mut stream.pending);

        let body = super::http::decode_body(&regular, body)?;

        Ok(HttpResponse {
            status_code,
            headers: regular,
            body,
        })
    }
}

/// Append a HEADERS / CONTINUATION fragment, refusing header blocks
/// larger than [`MAX_HEADER_LIST_SIZE`]. Without the cap a peer can
/// stream CONTINUATION frames without END_HEADERS until the 30 s deadline
/// (the CVE-2024-27316 class of DoS); we answer with GOAWAY
/// `ENHANCE_YOUR_CALM`.
fn extend_header_block<W: Write>(w: &mut W, header_buf: &mut Vec<u8>, frag: &[u8]) -> Result<()> {
    if header_buf.len() + frag.len() > MAX_HEADER_LIST_SIZE {
        let _ = send_goaway(w, 0, ERROR_CODE_ENHANCE_YOUR_CALM);
        return Err(OasisError::Backend(
            format!("HTTP/2: header block exceeds {MAX_HEADER_LIST_SIZE} bytes").into(),
        ));
    }
    header_buf.extend_from_slice(frag);
    Ok(())
}

/// Record a decoded HEADERS block. Interim `1xx` responses (e.g. `103
/// Early Hints`) are superseded by the final response; any block after
/// the final response is a trailer section and is ignored (it used to
/// replace the response headers, losing `:status`). The block must still
/// have been decoded, to keep the HPACK table in sync.
fn keep_final_headers(slot: &mut Option<Vec<(String, String)>>, headers: Vec<(String, String)>) {
    let interim = slot.as_ref().is_some_and(|h| {
        h.iter()
            .find(|(k, _)| k == ":status")
            .is_some_and(|(_, v)| v.starts_with('1'))
    });
    if slot.is_none() || interim {
        *slot = Some(headers);
    }
}

/// HPACK-decode a complete header block with the decoded-size cap. A
/// decoding failure is a connection-level COMPRESSION_ERROR (RFC 9113
/// §4.3).
fn decode_header_block<W: Write>(
    w: &mut W,
    block: &[u8],
    table: &mut DynamicTable,
) -> Result<Vec<(String, String)>> {
    decode_block_limited(block, table, HEADER_TABLE_SIZE, MAX_HEADER_LIST_SIZE).inspect_err(|_| {
        let _ = send_goaway(w, 0, ERROR_CODE_COMPRESSION_ERROR);
    })
}

fn strip_headers_padding_and_priority(payload: &[u8], flags: u8) -> Result<&[u8]> {
    let mut start = 0usize;
    let mut end = payload.len();
    if flags & FLAG_PADDED != 0 {
        if payload.is_empty() {
            return Err(OasisError::Backend(
                "HTTP/2: PADDED with empty frame".into(),
            ));
        }
        let pad_len = payload[0] as usize;
        start = 1;
        if pad_len >= payload.len() {
            return Err(OasisError::Backend("HTTP/2: pad_len too large".into()));
        }
        end -= pad_len;
    }
    if flags & FLAG_PRIORITY != 0 {
        // 5 bytes priority info: stream dep (4) + weight (1).
        if end < start + 5 {
            return Err(OasisError::Backend(
                "HTTP/2: truncated PRIORITY in HEADERS".into(),
            ));
        }
        start += 5;
    }
    Ok(&payload[start..end])
}

fn strip_data_padding(payload: &[u8], flags: u8) -> Result<&[u8]> {
    if flags & FLAG_PADDED == 0 {
        return Ok(payload);
    }
    if payload.is_empty() {
        return Err(OasisError::Backend(
            "HTTP/2: PADDED with empty frame".into(),
        ));
    }
    let pad_len = payload[0] as usize;
    if 1 + pad_len > payload.len() {
        return Err(OasisError::Backend("HTTP/2: pad_len too large".into()));
    }
    Ok(&payload[1..payload.len() - pad_len])
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::super::hpack::decode_block;
    use super::*;

    /// Frame types + error codes of every GOAWAY the client wrote.
    /// One request on a new connection.
    fn h2_request<S: Read + Write>(
        stream: &mut S,
        method: &str,
        url: &Url,
        body: Option<&[u8]>,
        extra_headers: &[(&str, &str)],
    ) -> Result<HttpResponse> {
        H2Session::new().request(stream, method, url, body, extra_headers)
    }

    fn goaway_codes(written: &[u8]) -> Vec<u32> {
        let mut codes = Vec::new();
        let mut i = CLIENT_PREFACE.len();
        while i + 9 <= written.len() {
            let len = ((written[i] as usize) << 16)
                | ((written[i + 1] as usize) << 8)
                | (written[i + 2] as usize);
            if written[i + 3] == FRAME_GOAWAY && i + 9 + 8 <= written.len() {
                let p = &written[i + 9..i + 17];
                codes.push(u32::from_be_bytes([p[4], p[5], p[6], p[7]]));
            }
            i += 9 + len;
        }
        codes
    }

    #[test]
    fn oversized_frame_is_refused_before_allocation() {
        // Header claims MAX_FRAME_SIZE + 1 bytes; no payload follows, so
        // the client must fail on the length alone.
        let len = MAX_FRAME_SIZE + 1;
        let mut server = vec![
            (len >> 16) as u8,
            (len >> 8) as u8,
            len as u8,
            FRAME_DATA,
            0,
            0,
            0,
            0,
            1,
        ];
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &[]));
        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let err = h2_request(&mut stream, "GET", &url, None, &[]).unwrap_err();
        assert!(err.to_string().contains("frame too large"), "{err}");
        assert_eq!(
            goaway_codes(&stream.written),
            vec![ERROR_CODE_FRAME_SIZE_ERROR]
        );
    }

    #[test]
    fn endless_continuation_is_capped() {
        let mut server = Vec::new();
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &[]));
        // HEADERS without END_HEADERS, then CONTINUATIONs that never end.
        let frag = vec![0u8; 16 * 1024];
        server.extend(build_frame(FRAME_HEADERS, FLAG_END_STREAM, 1, &frag));
        for _ in 0..8 {
            server.extend(build_frame(FRAME_CONTINUATION, 0, 1, &frag));
        }
        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let err = h2_request(&mut stream, "GET", &url, None, &[]).unwrap_err();
        assert!(err.to_string().contains("header block exceeds"), "{err}");
        assert_eq!(
            goaway_codes(&stream.written),
            vec![ERROR_CODE_ENHANCE_YOUR_CALM]
        );
    }

    #[test]
    fn hpack_amplification_is_a_compression_error() {
        // A small block whose indexed references decode past the cap.
        let mut block = Vec::new();
        block.push(0x40);
        encode_literal_for_test(&mut block, "x-big", &"v".repeat(4000));
        block.extend(std::iter::repeat_n(0x80 | 62, 40));
        let mut server = Vec::new();
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &[]));
        server.extend(build_frame(
            FRAME_HEADERS,
            FLAG_END_HEADERS | FLAG_END_STREAM,
            1,
            &block,
        ));
        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let err = h2_request(&mut stream, "GET", &url, None, &[]).unwrap_err();
        assert!(err.to_string().contains("exceeds"), "{err}");
        assert_eq!(
            goaway_codes(&stream.written),
            vec![ERROR_CODE_COMPRESSION_ERROR]
        );
    }

    /// Name + value raw string literals (the tail of a literal field).
    fn encode_literal_for_test(out: &mut Vec<u8>, name: &str, value: &str) {
        for s in [name, value] {
            super::super::hpack::encode_integer(out, 0, 7, s.len() as u64);
            out.extend_from_slice(s.as_bytes());
        }
    }

    /// A [`Read`]+[`Write`] pair of in-memory buffers that lets tests
    /// script an HTTP/2 dialog.
    struct MemStream {
        read: std::io::Cursor<Vec<u8>>,
        written: Vec<u8>,
    }

    impl MemStream {
        fn new(server_bytes: Vec<u8>) -> Self {
            Self {
                read: std::io::Cursor::new(server_bytes),
                written: Vec::new(),
            }
        }
    }

    impl Read for MemStream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.read.read(buf)
        }
    }

    impl Write for MemStream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Build a frame (header + payload) as a single byte vector.
    fn build_frame(frame_type: u8, flags: u8, stream_id: u32, payload: &[u8]) -> Vec<u8> {
        let length = payload.len() as u32;
        let mut out = Vec::with_capacity(9 + payload.len());
        out.push(((length >> 16) & 0xff) as u8);
        out.push(((length >> 8) & 0xff) as u8);
        out.push((length & 0xff) as u8);
        out.push(frame_type);
        out.push(flags);
        out.push(((stream_id >> 24) & 0x7f) as u8);
        out.push(((stream_id >> 16) & 0xff) as u8);
        out.push(((stream_id >> 8) & 0xff) as u8);
        out.push((stream_id & 0xff) as u8);
        out.extend_from_slice(payload);
        out
    }

    fn make_response_headers() -> Vec<u8> {
        // Literal-without-indexing :status 200 + content-type text/html.
        let mut out = Vec::new();
        encode_literal(&mut out, ":status", "200");
        encode_literal(&mut out, "content-type", "text/html");
        out
    }

    #[test]
    fn frame_header_roundtrip() {
        let mut buf: Vec<u8> = Vec::new();
        write_frame_header(&mut buf, 42, FRAME_HEADERS, FLAG_END_STREAM, 1).unwrap();
        let mut cursor = std::io::Cursor::new(buf);
        let fh = read_frame_header(&mut cursor).unwrap();
        assert_eq!(fh.length, 42);
        assert_eq!(fh.frame_type, FRAME_HEADERS);
        assert_eq!(fh.flags, FLAG_END_STREAM);
        assert_eq!(fh.stream_id, 1);
    }

    /// Every frame the client wrote after the preface:
    /// `(type, flags, stream, payload)`.
    fn written_frames(written: &[u8]) -> Vec<(u8, u8, u32, Vec<u8>)> {
        all_frames(&written[CLIENT_PREFACE.len()..])
    }

    fn all_frames(bytes: &[u8]) -> Vec<(u8, u8, u32, Vec<u8>)> {
        let mut frames = Vec::new();
        let mut cursor = std::io::Cursor::new(bytes);
        while let Ok(fh) = read_frame_header(&mut cursor) {
            let mut payload = vec![0; fh.length as usize];
            read_exact(&mut cursor, &mut payload).unwrap();
            frames.push((fh.frame_type, fh.flags, fh.stream_id, payload));
        }
        frames
    }

    /// A `:status 200` response closed by an empty END_STREAM DATA frame.
    fn ok_response() -> Vec<u8> {
        let mut server = build_frame(FRAME_SETTINGS, 0, 0, &[]);
        let hdr = make_response_headers();
        server.extend(build_frame(FRAME_HEADERS, FLAG_END_HEADERS, 1, &hdr));
        server.extend(build_frame(FRAME_DATA, FLAG_END_STREAM, 1, &[]));
        server
    }

    /// Regression: a request body went out as one DATA frame, which a
    /// peer on the default 16 KiB `MAX_FRAME_SIZE` must reject.
    #[test]
    fn request_body_is_split_into_default_size_frames() {
        let mut stream = MemStream::new(ok_response());
        let url = crate::Url::parse("https://example.com/").unwrap();
        let body = vec![b'x'; 40_000];
        h2_request(&mut stream, "POST", &url, Some(&body), &[]).unwrap();
        let data: Vec<_> = written_frames(&stream.written)
            .into_iter()
            .filter(|f| f.0 == FRAME_DATA)
            .collect();
        let sizes: Vec<usize> = data.iter().map(|f| f.3.len()).collect();
        assert_eq!(sizes, [16_384, 16_384, 7_232]);
        let ends: Vec<bool> = data.iter().map(|f| f.1 & FLAG_END_STREAM != 0).collect();
        assert_eq!(ends, [false, false, true]);

        let mut stream = MemStream::new(ok_response());
        h2_request(&mut stream, "POST", &url, Some(&[]), &[]).unwrap();
        let data: Vec<_> = written_frames(&stream.written)
            .into_iter()
            .filter(|f| f.0 == FRAME_DATA)
            .collect();
        assert_eq!(data.len(), 1);
        assert_eq!(data[0].1, FLAG_END_STREAM);
    }

    /// Regression: WINDOW_UPDATE credited only the unpadded data, so a
    /// padding-heavy response drained the flow-control window.
    #[test]
    fn padded_data_credits_the_whole_payload() {
        let mut server = build_frame(FRAME_SETTINGS, 0, 0, &[]);
        let hdr = make_response_headers();
        server.extend(build_frame(FRAME_HEADERS, FLAG_END_HEADERS, 1, &hdr));
        // pad_len 200, 3 data bytes, 200 padding bytes: 204 total.
        let mut padded = vec![200u8];
        padded.extend_from_slice(b"abc");
        padded.extend(std::iter::repeat_n(0, 200));
        server.extend(build_frame(FRAME_DATA, FLAG_PADDED, 1, &padded));
        server.extend(build_frame(FRAME_DATA, FLAG_END_STREAM, 1, b"d"));
        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let resp = h2_request(&mut stream, "GET", &url, None, &[]).unwrap();
        assert_eq!(resp.body, b"abcd");
        let credits: Vec<(u32, u32)> = written_frames(&stream.written)
            .into_iter()
            .filter(|f| f.0 == FRAME_WINDOW_UPDATE)
            .map(|f| (f.2, u32::from_be_bytes([f.3[0], f.3[1], f.3[2], f.3[3]])))
            .collect();
        // The connection-window bump from the initial SETTINGS, then
        // connection + stream credit for the padded frame.
        assert_eq!(credits[1..], [(0, 204), (1, 204)]);
    }

    #[test]
    fn control_frame_flood_is_cut_off() {
        let mut server = build_frame(FRAME_SETTINGS, 0, 0, &[]);
        for _ in 0..=MAX_IDLE_FRAMES {
            server.extend(build_frame(FRAME_PING, 0, 0, &[0; 8]));
        }
        server.extend(ok_response());
        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let err = h2_request(&mut stream, "GET", &url, None, &[]).unwrap_err();
        assert!(
            err.to_string().contains("without response progress"),
            "{err}"
        );
        assert_eq!(
            goaway_codes(&stream.written),
            vec![ERROR_CODE_ENHANCE_YOUR_CALM]
        );
        // An empty-DATA flood counts too.
        let mut server = build_frame(FRAME_SETTINGS, 0, 0, &[]);
        let hdr = make_response_headers();
        server.extend(build_frame(FRAME_HEADERS, FLAG_END_HEADERS, 1, &hdr));
        for _ in 0..=MAX_IDLE_FRAMES {
            server.extend(build_frame(FRAME_DATA, 0, 1, &[]));
        }
        let mut stream = MemStream::new(server);
        assert!(h2_request(&mut stream, "GET", &url, None, &[]).is_err());
    }

    #[test]
    fn end_to_end_simple_response() {
        // Server script:
        //  - SETTINGS (empty)
        //  - SETTINGS ACK (for our client SETTINGS, but our loop is
        //    tolerant of ordering)
        //  - HEADERS on stream 1 with END_HEADERS + END_STREAM, holding
        //    :status 200 and content-type text/html
        //  - DATA frame on stream 1 with END_STREAM carrying "<hi/>"
        //
        // Our driver reads frames until END_STREAM, so the DATA frame
        // alone with END_STREAM is what closes the stream; the HEADERS
        // frame should *not* carry END_STREAM in that case.
        let mut server = Vec::new();
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &[]));
        server.extend(build_frame(FRAME_SETTINGS, FLAG_ACK, 0, &[]));
        let hdr_block = make_response_headers();
        server.extend(build_frame(FRAME_HEADERS, FLAG_END_HEADERS, 1, &hdr_block));
        server.extend(build_frame(FRAME_DATA, FLAG_END_STREAM, 1, b"<hi/>"));

        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let resp = h2_request(&mut stream, "GET", &url, None, &[]).unwrap();
        assert_eq!(resp.status_code, 200);
        assert_eq!(resp.body, b"<hi/>");
        // Confirm the client wrote the preface.
        assert!(stream.written.starts_with(CLIENT_PREFACE));
    }

    #[test]
    fn early_hints_and_trailers_keep_the_final_headers() {
        // 103 Early Hints, then the real 200 headers, DATA, and a
        // trailer HEADERS block closing the stream. Trailers used to
        // replace the response headers ("missing :status").
        let mut server = Vec::new();
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &[]));
        let mut hints = Vec::new();
        encode_literal(&mut hints, ":status", "103");
        encode_literal(&mut hints, "link", "</s.css>; rel=preload");
        server.extend(build_frame(FRAME_HEADERS, FLAG_END_HEADERS, 1, &hints));
        server.extend(build_frame(
            FRAME_HEADERS,
            FLAG_END_HEADERS,
            1,
            &make_response_headers(),
        ));
        server.extend(build_frame(FRAME_DATA, 0, 1, b"body"));
        let mut trailers = Vec::new();
        encode_literal(&mut trailers, "grpc-status", "0");
        server.extend(build_frame(
            FRAME_HEADERS,
            FLAG_END_HEADERS | FLAG_END_STREAM,
            1,
            &trailers,
        ));

        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let resp = h2_request(&mut stream, "GET", &url, None, &[]).unwrap();
        assert_eq!(resp.status_code, 200);
        assert_eq!(resp.body, b"body");
        assert!(
            resp.headers
                .iter()
                .any(|(k, v)| k == "content-type" && v == "text/html")
        );
    }

    #[test]
    fn end_stream_on_headers_ok() {
        // Server closes the stream on the HEADERS frame itself (empty body).
        let mut server = Vec::new();
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &[]));
        let hdr_block = make_response_headers();
        server.extend(build_frame(
            FRAME_HEADERS,
            FLAG_END_HEADERS | FLAG_END_STREAM,
            1,
            &hdr_block,
        ));

        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let resp = h2_request(&mut stream, "GET", &url, None, &[]).unwrap();
        assert_eq!(resp.status_code, 200);
        assert!(resp.body.is_empty());
    }

    #[test]
    fn ping_is_acked() {
        let mut server = Vec::new();
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &[]));
        server.extend(build_frame(FRAME_PING, 0, 0, &[0u8; 8]));
        let hdr_block = make_response_headers();
        server.extend(build_frame(
            FRAME_HEADERS,
            FLAG_END_HEADERS | FLAG_END_STREAM,
            1,
            &hdr_block,
        ));

        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let resp = h2_request(&mut stream, "GET", &url, None, &[]).unwrap();
        assert_eq!(resp.status_code, 200);
        // Among the written bytes there should be a PING ACK frame.
        // The simplest check: look for the PING type byte with ACK flag.
        let mut found = false;
        let w = &stream.written;
        // Skip the 24-byte connection preface before walking frames.
        let mut i = CLIENT_PREFACE.len();
        while i + 9 <= w.len() {
            let length = ((w[i] as usize) << 16) | ((w[i + 1] as usize) << 8) | (w[i + 2] as usize);
            let ftype = w[i + 3];
            let flags = w[i + 4];
            if ftype == FRAME_PING && flags & FLAG_ACK != 0 {
                found = true;
                break;
            }
            i += 9 + length;
        }
        assert!(found, "client did not ACK PING");
    }

    #[test]
    fn rst_stream_is_error() {
        let mut server = Vec::new();
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &[]));
        // RST_STREAM on stream 1 with REFUSED_STREAM.
        server.extend(build_frame(FRAME_RST_STREAM, 0, 1, &[0, 0, 0, 7]));

        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let err = h2_request(&mut stream, "GET", &url, None, &[]).unwrap_err();
        assert!(err.to_string().contains("stream reset"));
    }

    #[test]
    fn continuation_frames_reassembled() {
        // Split the header block across HEADERS + CONTINUATION.
        let full = make_response_headers();
        let split = full.len() / 2;
        let (a, b) = full.split_at(split);

        let mut server = Vec::new();
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &[]));
        // END_STREAM goes on HEADERS (per RFC 9113); CONTINUATION
        // only carries END_HEADERS.
        server.extend(build_frame(FRAME_HEADERS, FLAG_END_STREAM, 1, a));
        server.extend(build_frame(FRAME_CONTINUATION, FLAG_END_HEADERS, 1, b));

        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let resp = h2_request(&mut stream, "GET", &url, None, &[]).unwrap();
        assert_eq!(resp.status_code, 200);
    }

    #[test]
    fn post_body_sent_as_data_frame() {
        let mut server = Vec::new();
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &[]));
        let hdr_block = make_response_headers();
        server.extend(build_frame(
            FRAME_HEADERS,
            FLAG_END_HEADERS | FLAG_END_STREAM,
            1,
            &hdr_block,
        ));

        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/api").unwrap();
        let body = b"key=value";
        let resp = h2_request(&mut stream, "POST", &url, Some(body), &[]).unwrap();
        assert_eq!(resp.status_code, 200);

        // The written bytes should contain a DATA frame with our body.
        let w = &stream.written;
        let mut i = CLIENT_PREFACE.len();
        let mut found_data = false;
        while i + 9 <= w.len() {
            let length = ((w[i] as usize) << 16) | ((w[i + 1] as usize) << 8) | (w[i + 2] as usize);
            let ftype = w[i + 3];
            if ftype == FRAME_DATA {
                let payload = &w[i + 9..i + 9 + length];
                assert_eq!(payload, body);
                found_data = true;
                break;
            }
            i += 9 + length;
        }
        assert!(found_data, "client did not send DATA frame for POST body");
    }

    #[test]
    fn request_headers_include_pseudo_and_defaults() {
        let url = crate::Url::parse("https://example.com/path?q=1").unwrap();
        let block = encode_request_headers("GET", &url, None, &[]);

        let mut table = DynamicTable::new(4096);
        let decoded = decode_block(&block, &mut table, 4096).unwrap();

        // Pseudo-headers must come first, in fixed order.
        assert_eq!(decoded[0], (":method".into(), "GET".into()));
        assert_eq!(decoded[1], (":scheme".into(), "https".into()));
        assert_eq!(decoded[2], (":path".into(), "/path?q=1".into()));
        assert_eq!(decoded[3], (":authority".into(), "example.com".into()));

        // Default user-agent, accept, accept-encoding were appended.
        let has = |name: &str| decoded.iter().any(|(n, _)| n == name);
        assert!(has("user-agent"));
        assert!(has("accept"));
        assert!(has("accept-encoding"));
    }

    #[test]
    fn connection_specific_headers_dropped() {
        let url = crate::Url::parse("https://example.com/").unwrap();
        let block = encode_request_headers(
            "GET",
            &url,
            None,
            &[
                ("Connection", "keep-alive"),
                ("Transfer-Encoding", "chunked"),
                ("Host", "example.com"),
                ("Cookie", "session=abc"),
            ],
        );
        let mut table = DynamicTable::new(4096);
        let decoded = decode_block(&block, &mut table, 4096).unwrap();
        assert!(!decoded.iter().any(|(n, _)| n == "connection"));
        assert!(!decoded.iter().any(|(n, _)| n == "transfer-encoding"));
        assert!(!decoded.iter().any(|(n, _)| n == "host"));
        // Non-banned extra headers are preserved.
        assert!(
            decoded
                .iter()
                .any(|(n, v)| n == "cookie" && v == "session=abc")
        );
    }

    #[test]
    fn post_request_emits_content_length() {
        let url = crate::Url::parse("https://example.com/api").unwrap();
        let block = encode_request_headers("POST", &url, Some(42), &[]);
        let mut table = DynamicTable::new(4096);
        let decoded = decode_block(&block, &mut table, 4096).unwrap();
        let cl = decoded
            .iter()
            .find(|(n, _)| n == "content-length")
            .map(|(_, v)| v.as_str());
        assert_eq!(cl, Some("42"));
    }

    #[test]
    fn explicit_content_length_header_not_duplicated() {
        let url = crate::Url::parse("https://example.com/api").unwrap();
        let block = encode_request_headers("POST", &url, Some(3), &[("Content-Length", "99")]);
        let mut table = DynamicTable::new(4096);
        let decoded = decode_block(&block, &mut table, 4096).unwrap();
        let cls: Vec<&str> = decoded
            .iter()
            .filter(|(n, _)| n == "content-length")
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(cls, vec!["99"]);
    }

    #[test]
    fn headers_on_stream_zero_is_connection_error() {
        let mut server = Vec::new();
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &[]));
        // HEADERS on stream 0 — must trigger a connection-level error,
        // not RST_STREAM on stream 0.
        server.extend(build_frame(FRAME_HEADERS, FLAG_END_HEADERS, 0, &[]));
        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let err = h2_request(&mut stream, "GET", &url, None, &[]).unwrap_err();
        assert!(err.to_string().contains("stream 0"));
        // Verify a GOAWAY was emitted on stream 0, not a RST_STREAM.
        let w = &stream.written;
        let mut i = CLIENT_PREFACE.len();
        let mut saw_goaway = false;
        let mut saw_rst_on_zero = false;
        while i + 9 <= w.len() {
            let length = ((w[i] as usize) << 16) | ((w[i + 1] as usize) << 8) | (w[i + 2] as usize);
            let ftype = w[i + 3];
            let sid = (((w[i + 5] & 0x7f) as u32) << 24)
                | ((w[i + 6] as u32) << 16)
                | ((w[i + 7] as u32) << 8)
                | (w[i + 8] as u32);
            if ftype == FRAME_GOAWAY {
                saw_goaway = true;
            }
            if ftype == FRAME_RST_STREAM && sid == 0 {
                saw_rst_on_zero = true;
            }
            i += 9 + length;
        }
        assert!(saw_goaway, "client did not send GOAWAY on stream 0 error");
        assert!(
            !saw_rst_on_zero,
            "client illegally sent RST_STREAM on stream 0"
        );
    }

    #[test]
    fn data_on_stream_zero_is_connection_error() {
        let mut server = Vec::new();
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &[]));
        server.extend(build_frame(FRAME_DATA, 0, 0, b"bad"));
        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let err = h2_request(&mut stream, "GET", &url, None, &[]).unwrap_err();
        assert!(err.to_string().contains("stream 0"));
    }

    #[test]
    fn settings_max_frame_size_out_of_range_rejected() {
        // Server advertises MAX_FRAME_SIZE = 1 (below the 16 KiB floor).
        let mut settings_payload = Vec::new();
        push_setting(&mut settings_payload, SETTINGS_MAX_FRAME_SIZE, 1);

        let mut server = Vec::new();
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &settings_payload));
        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let err = h2_request(&mut stream, "GET", &url, None, &[]).unwrap_err();
        assert!(err.to_string().contains("MAX_FRAME_SIZE"));
    }

    #[test]
    fn large_header_block_fragments_into_continuation() {
        // Build a header block larger than 16 KiB (the default HTTP/2
        // MAX_FRAME_SIZE floor) by adding a big Cookie header.
        let big_cookie = "k=".to_string() + &"x".repeat(20_000);
        let url = crate::Url::parse("https://example.com/").unwrap();

        // Script the server: reply immediately with a small response.
        let mut server = Vec::new();
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &[]));
        let hdr_block = make_response_headers();
        server.extend(build_frame(
            FRAME_HEADERS,
            FLAG_END_HEADERS | FLAG_END_STREAM,
            1,
            &hdr_block,
        ));

        let mut stream = MemStream::new(server);
        h2_request(
            &mut stream,
            "GET",
            &url,
            None,
            &[("cookie", big_cookie.as_str())],
        )
        .unwrap();

        // Walk the written frames; there should be at least one
        // HEADERS followed by one or more CONTINUATION frames.
        let w = &stream.written;
        let mut i = CLIENT_PREFACE.len();
        let mut saw_headers_without_end = false;
        let mut saw_continuation_with_end = false;
        while i + 9 <= w.len() {
            let length = ((w[i] as usize) << 16) | ((w[i + 1] as usize) << 8) | (w[i + 2] as usize);
            let ftype = w[i + 3];
            let flags = w[i + 4];
            if ftype == FRAME_HEADERS && flags & FLAG_END_HEADERS == 0 {
                saw_headers_without_end = true;
            }
            if ftype == FRAME_CONTINUATION && flags & FLAG_END_HEADERS != 0 {
                saw_continuation_with_end = true;
            }
            i += 9 + length;
        }
        assert!(
            saw_headers_without_end,
            "expected an initial HEADERS frame without END_HEADERS"
        );
        assert!(
            saw_continuation_with_end,
            "expected a terminal CONTINUATION frame with END_HEADERS"
        );
    }

    #[test]
    fn ping_on_non_zero_stream_is_connection_error() {
        let mut server = Vec::new();
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &[]));
        // PING on stream 1 — protocol error per RFC 9113 §6.7.
        server.extend(build_frame(FRAME_PING, 0, 1, &[0u8; 8]));
        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let err = h2_request(&mut stream, "GET", &url, None, &[]).unwrap_err();
        assert!(err.to_string().contains("PING on non-zero stream"));
    }

    #[test]
    fn rst_stream_on_stream_zero_is_connection_error() {
        let mut server = Vec::new();
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &[]));
        // RST_STREAM on stream 0 — protocol error per RFC 9113 §6.4.
        server.extend(build_frame(FRAME_RST_STREAM, 0, 0, &[0, 0, 0, 1]));
        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let err = h2_request(&mut stream, "GET", &url, None, &[]).unwrap_err();
        assert!(err.to_string().contains("RST_STREAM on stream 0"));
    }

    #[test]
    fn push_promise_short_payload_is_connection_error() {
        let mut server = Vec::new();
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &[]));
        // PUSH_PROMISE with only 3 payload bytes (needs 4 for stream ID).
        server.extend(build_frame(FRAME_PUSH_PROMISE, 0, 1, &[0, 0, 0]));
        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let err = h2_request(&mut stream, "GET", &url, None, &[]).unwrap_err();
        assert!(err.to_string().contains("PUSH_PROMISE too short"));
    }

    #[test]
    fn settings_ack_with_payload_is_connection_error() {
        let mut server = Vec::new();
        // SETTINGS ACK with non-empty payload — FRAME_SIZE_ERROR.
        server.extend(build_frame(FRAME_SETTINGS, FLAG_ACK, 0, &[0u8; 6]));
        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let err = h2_request(&mut stream, "GET", &url, None, &[]).unwrap_err();
        assert!(
            err.to_string()
                .contains("SETTINGS ACK with non-empty payload")
        );
    }

    #[test]
    fn settings_on_non_zero_stream_is_connection_error() {
        let mut server = Vec::new();
        // SETTINGS on stream 1 — protocol error per RFC 9113 §6.5.
        server.extend(build_frame(FRAME_SETTINGS, 0, 1, &[]));
        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let err = h2_request(&mut stream, "GET", &url, None, &[]).unwrap_err();
        assert!(err.to_string().contains("SETTINGS on non-zero stream"));
    }

    #[test]
    fn window_update_wrong_length_is_connection_error() {
        let mut server = Vec::new();
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &[]));
        // WINDOW_UPDATE with 3 bytes instead of exactly 4.
        server.extend(build_frame(FRAME_WINDOW_UPDATE, 0, 0, &[0, 0, 1]));
        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let err = h2_request(&mut stream, "GET", &url, None, &[]).unwrap_err();
        assert!(err.to_string().contains("WINDOW_UPDATE"));
    }

    #[test]
    fn ping_ack_with_wrong_length_is_connection_error() {
        let mut server = Vec::new();
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &[]));
        // PING ACK with 4 bytes instead of exactly 8.
        server.extend(build_frame(FRAME_PING, FLAG_ACK, 0, &[0u8; 4]));
        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let err = h2_request(&mut stream, "GET", &url, None, &[]).unwrap_err();
        assert!(err.to_string().contains("malformed PING"));
    }

    #[test]
    fn padded_data_frame_handled() {
        let mut server = Vec::new();
        server.extend(build_frame(FRAME_SETTINGS, 0, 0, &[]));
        let hdr_block = make_response_headers();
        server.extend(build_frame(FRAME_HEADERS, FLAG_END_HEADERS, 1, &hdr_block));
        // Padded payload: [pad_len=3] "body" [0,0,0]
        let mut padded = vec![3u8];
        padded.extend_from_slice(b"body");
        padded.extend_from_slice(&[0u8, 0, 0]);
        server.extend(build_frame(
            FRAME_DATA,
            FLAG_END_STREAM | FLAG_PADDED,
            1,
            &padded,
        ));
        let mut stream = MemStream::new(server);
        let url = crate::Url::parse("https://example.com/").unwrap();
        let resp = h2_request(&mut stream, "GET", &url, None, &[]).unwrap();
        assert_eq!(resp.body, b"body");
    }

    /// Live end-to-end probe against `www.wikipedia.org`. Hidden
    /// behind `#[ignore]` so CI doesn't flake on network failures —
    /// run with `cargo test -p oasis-http wikipedia_live_h2 -- --ignored`.
    #[test]
    #[ignore]
    fn wikipedia_live_h2() {
        use crate::http::http_get;
        use oasis_net::tls_rustls::RustlsTlsProvider;
        use oasis_types::tls::TlsProvider;

        let provider = RustlsTlsProvider::new();
        let tls: &dyn TlsProvider = &provider;
        let url = crate::Url::parse("https://www.wikipedia.org/").unwrap();
        let resp =
            http_get(&url, Some(tls)).unwrap_or_else(|e| panic!("wikipedia fetch failed: {e}"));
        let body = String::from_utf8_lossy(&resp.body);
        assert!(
            body.len() > 10_000,
            "body suspiciously small ({} bytes): {:?}",
            body.len(),
            &body[..body.len().min(400)]
        );
        assert!(
            body.contains("<html") || body.contains("<!DOCTYPE") || body.contains("<!doctype"),
            "unexpected body prefix: {:?}",
            &body[..body.len().min(400)]
        );
        // Real Wikipedia content signal.
        assert!(
            body.contains("Wikipedia"),
            "body did not contain 'Wikipedia'"
        );
    }

    /// Similar live probe against `github.com`, another major CDN that
    /// hard-requires HTTP/2.
    #[test]
    #[ignore]
    fn github_live_h2() {
        use crate::http::http_get;
        use oasis_net::tls_rustls::RustlsTlsProvider;
        use oasis_types::tls::TlsProvider;

        let provider = RustlsTlsProvider::new();
        let tls: &dyn TlsProvider = &provider;
        let url = crate::Url::parse("https://github.com/").unwrap();
        let resp = http_get(&url, Some(tls)).unwrap_or_else(|e| panic!("github fetch failed: {e}"));
        assert_eq!(resp.status, 200);
        assert!(
            resp.body.len() > 5_000,
            "body suspiciously small: {} bytes",
            resp.body.len()
        );
    }

    /// A complete response on `stream_id`.
    fn response_on(stream_id: u32, block: &[u8], body: &[u8]) -> Vec<u8> {
        let mut out = build_frame(FRAME_HEADERS, FLAG_END_HEADERS, stream_id, block);
        out.extend(build_frame(FRAME_DATA, FLAG_END_STREAM, stream_id, body));
        out
    }

    fn get(session: &mut H2Session, stream: &mut MemStream) -> Result<HttpResponse> {
        let url = crate::Url::parse("https://example.com/").unwrap();
        session.request(stream, "GET", &url, None, &[])
    }

    #[test]
    fn session_carries_requests_on_successive_streams() {
        // The first response adds `x-a: 1` to the HPACK table (literal
        // with incremental indexing); the second refers to it (index 62).
        let mut first = vec![0x88, 0x40];
        first.extend(b"\x03x-a\x011");
        let mut server = build_frame(FRAME_SETTINGS, 0, 0, &[]);
        server.extend(response_on(1, &first, b"one"));
        // A late frame for the finished stream must not disturb the next.
        server.extend(build_frame(FRAME_RST_STREAM, 0, 1, &[0; 4]));
        server.extend(response_on(3, &[0x88, 0x80 | 62], b"two"));
        let mut stream = MemStream::new(server);
        let mut session = H2Session::new();

        assert_eq!(get(&mut session, &mut stream).unwrap().body, b"one");
        assert!(session.is_reusable());
        let sent = stream.written.len();
        let resp = get(&mut session, &mut stream).unwrap();
        assert_eq!(resp.body, b"two");
        assert!(resp.headers.contains(&("x-a".into(), "1".into())));

        // No GOAWAY, no second preface or SETTINGS; the window used by the
        // first response's last frame is credited along with the request.
        assert!(goaway_codes(&stream.written).is_empty());
        let second: Vec<_> = all_frames(&stream.written[sent..])
            .into_iter()
            .map(|f| (f.0, f.2))
            .collect();
        assert_eq!(second, [(FRAME_WINDOW_UPDATE, 0), (FRAME_HEADERS, 3)]);
    }

    #[test]
    fn graceful_goaway_finishes_the_response_but_ends_the_session() {
        // last stream 1, NO_ERROR: our stream is still answered.
        let goaway = |last: u32, code: u32| {
            let mut payload = last.to_be_bytes().to_vec();
            payload.extend(code.to_be_bytes());
            build_frame(FRAME_GOAWAY, 0, 0, &payload)
        };
        let mut server = goaway(1, ERROR_CODE_NO_ERROR);
        server.extend(response_on(1, &[0x88], b"bye"));
        let mut session = H2Session::new();
        let resp = get(&mut session, &mut MemStream::new(server)).unwrap();
        assert_eq!(resp.body, b"bye");
        assert!(!session.is_reusable());

        // last stream 0: ours was not processed, so it may be retried.
        let mut session = H2Session::new();
        let mut stream = MemStream::new(goaway(0, ERROR_CODE_NO_ERROR));
        assert!(get(&mut session, &mut stream).is_err());
        assert!(!session.response_started());
        // After response headers it may not.
        let mut server = build_frame(FRAME_HEADERS, FLAG_END_HEADERS, 1, &[0x88]);
        server.extend(goaway(1, ERROR_CODE_PROTOCOL_ERROR));
        let mut session = H2Session::new();
        assert!(get(&mut session, &mut MemStream::new(server)).is_err());
        assert!(session.response_started());
    }

    #[test]
    fn server_refusing_streams_ends_the_session() {
        let mut settings = SETTINGS_MAX_CONCURRENT_STREAMS.to_be_bytes().to_vec();
        settings.extend([0; 4]);
        let mut server = build_frame(FRAME_SETTINGS, 0, 0, &settings);
        server.extend(response_on(1, &[0x88], b""));
        let mut session = H2Session::new();
        get(&mut session, &mut MemStream::new(server)).unwrap();
        assert!(!session.is_reusable());
    }

    /// An idle connection: some bytes, then `WouldBlock` (open) or EOF.
    struct IdleSocket(std::io::Cursor<Vec<u8>>, bool);

    impl Read for IdleSocket {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match self.0.read(buf)? {
                0 if self.1 => Err(std::io::ErrorKind::WouldBlock.into()),
                n => Ok(n),
            }
        }
    }

    #[test]
    fn idle_frames_are_kept_for_the_next_request() {
        let probe = |s: &mut H2Session, bytes: Vec<u8>, open: bool| {
            s.is_quiet(&mut IdleSocket(std::io::Cursor::new(bytes), open))
        };
        // Half a PING arrives while idle, the rest with the next response.
        let ping = build_frame(FRAME_PING, 0, 0, b"12345678");
        let mut session = H2Session::new();
        assert!(probe(&mut session, ping[..12].to_vec(), true));
        let mut rest = ping[12..].to_vec();
        rest.extend(response_on(1, &[0x88], b"ok"));
        let mut stream = MemStream::new(rest);
        assert_eq!(get(&mut session, &mut stream).unwrap().body, b"ok");
        let acks = written_frames(&stream.written)
            .into_iter()
            .filter(|f| f.0 == FRAME_PING && f.3 == b"12345678")
            .count();
        assert_eq!(acks, 1);

        let goaway = build_frame(FRAME_GOAWAY, 0, 0, &[0, 0, 0, 1, 0, 0, 0, 0]);
        let mut both = ping.clone();
        both.extend(goaway);
        assert!(!probe(&mut H2Session::new(), both, true));
        assert!(!probe(&mut H2Session::new(), vec![], false));
        let flood = vec![0; MAX_IDLE_BYTES + 1];
        assert!(!probe(&mut H2Session::new(), flood, true));
    }
}
