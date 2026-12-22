//! Content Security Policy (CSP Level 3 subset): parsing and checks.
//!
//! ## Enforced by the browser
//!
//! - `script-src-elem` → `script-src` → `default-src`: inline `<script>`
//!   (matching nonce, `'sha256-…'` / `'sha384-…'` / `'sha512-…'` hash, or
//!   `'unsafe-inline'`).
//! - `script-src` → `default-src`: string compilation (`eval`,
//!   `new Function`, `setTimeout("…")`) needs `'unsafe-eval'`.
//! - `script-src-attr` → `script-src` → `default-src`: inline event
//!   handlers (`onclick=…`), which run only under `'unsafe-inline'`.
//! - `style-src-elem` → `style-src` → `default-src`: inline `<style>`
//!   (nonce / hash / `'unsafe-inline'`), `<link rel=stylesheet>` and
//!   `@import` URLs.
//! - `style-src-attr` → `style-src` → `default-src`: `style=""`
//!   attributes from markup (parser, `innerHTML`) or `setAttribute`
//!   (`'unsafe-inline'`, or `'unsafe-hashes'` plus a hash). CSSOM writes
//!   (`el.style.color = …`) are exempt, as in browsers.
//! - `connect-src` → `default-src`: script `fetch()`.
//!
//! `img-src` is parsed but deliberately not enforced (images don't run
//! code; see `widget/images.rs`). External `<script src>` is never
//! loaded at all, so script URL checks have nothing to gate. Every
//! header (and every comma-separated policy inside one) is enforced, and
//! a load must pass all of them, including policies the browser adds from
//! `<meta http-equiv>` ([`parse_meta_csp`], [`CspPolicy::and`]).
//! `Content-Security-Policy-Report-Only` is ignored; violations are
//! logged (`log::warn!`), never reported.
//!
//! ## Source expressions
//!
//! `'self'`, `'none'`, `*`, `'unsafe-inline'`, `'unsafe-eval'`,
//! `'nonce-…'`, `'sha256-…'` / `'sha384-…'` / `'sha512-…'` (base64 or
//! base64url), `'unsafe-hashes'`, `'strict-dynamic'`, scheme sources
//! (`https:`, `data:`, `blob:`) and host sources
//! (`[scheme://]host[:port][/path]`, `*.` subdomain wildcards, `:*`
//! ports). As in CSP3, a nonce or hash in a list disables
//! `'unsafe-inline'` for that list, `'self'` and `http:` also match the
//! `https:` upgrade, and `*.example.com` does not match `example.com`.

use oasis_types::crypto::{sha256, sha384, sha512};

use super::{Url, default_port};

/// A parsed Content Security Policy: one or more policies, each of which
/// must allow a load.
#[derive(Debug, Clone, Default)]
pub struct CspPolicy {
    policies: Vec<DirectiveSet>,
}

/// The directives of a single policy. `None` = directive absent.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DirectiveSet {
    /// `default-src` (fallback for every fetch directive).
    pub default_src: Option<Vec<CspSource>>,
    /// `script-src`.
    pub script_src: Option<Vec<CspSource>>,
    /// `script-src-elem` (`<script>` elements).
    pub script_src_elem: Option<Vec<CspSource>>,
    /// `script-src-attr` (inline event handlers).
    pub script_src_attr: Option<Vec<CspSource>>,
    /// `style-src`.
    pub style_src: Option<Vec<CspSource>>,
    /// `style-src-elem` (`<style>`, `<link rel=stylesheet>`).
    pub style_src_elem: Option<Vec<CspSource>>,
    /// `style-src-attr` (`style=""` attributes).
    pub style_src_attr: Option<Vec<CspSource>>,
    /// `img-src` (parsed, not enforced).
    pub img_src: Option<Vec<CspSource>>,
    /// `connect-src` (fetch, XHR, WebSocket).
    pub connect_src: Option<Vec<CspSource>>,
}

/// Supported hash algorithms of `'<alg>-<digest>'` sources.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashAlg {
    /// `'sha256-…'`.
    Sha256,
    /// `'sha384-…'`.
    Sha384,
    /// `'sha512-…'`.
    Sha512,
}

/// Digests of one inline block, each computed at most once however many
/// policies and hash sources it is checked against.
struct ContentDigests<'a> {
    content: &'a [u8],
    sha256: Option<[u8; 32]>,
    sha384: Option<[u8; 48]>,
    sha512: Option<[u8; 64]>,
}

impl<'a> ContentDigests<'a> {
    fn new(content: &'a str) -> Self {
        Self {
            content: content.as_bytes(),
            sha256: None,
            sha384: None,
            sha512: None,
        }
    }

    fn matches(&mut self, alg: HashAlg, want: &[u8]) -> bool {
        let content = self.content;
        match alg {
            HashAlg::Sha256 => want == self.sha256.get_or_insert_with(|| sha256(content)),
            HashAlg::Sha384 => want == self.sha384.get_or_insert_with(|| sha384(content)),
            HashAlg::Sha512 => want == self.sha512.get_or_insert_with(|| sha512(content)),
        }
    }
}

/// A single CSP source expression.
#[derive(Debug, Clone, PartialEq)]
pub enum CspSource {
    /// `'self'` -- same origin (or its `https:` upgrade).
    SelF,
    /// `'none'` -- matches nothing.
    None,
    /// `*` -- any network-scheme URL.
    Wildcard,
    /// `'unsafe-inline'`.
    UnsafeInline,
    /// `'unsafe-eval'` (allows `eval` / `new Function`).
    UnsafeEval,
    /// `'unsafe-hashes'` (lets hashes allow attribute handlers).
    UnsafeHashes,
    /// `'strict-dynamic'` (disables `'unsafe-inline'` for scripts).
    StrictDynamic,
    /// `'nonce-<value>'`.
    Nonce(String),
    /// `'<alg>-<base64 digest>'` with the digest decoded.
    Hash(HashAlg, Vec<u8>),
    /// A scheme source such as `https:` or `data:` (scheme lower-cased,
    /// without the colon).
    Scheme(String),
    /// A host source such as `https://cdn.example.com:8443/static/`.
    Host(HostSource),
    /// A keyword we accept but that never matches a URL
    /// (`'report-sample'`, ...), or an unparseable token.
    Other(String),
}

/// `[scheme://]host[:port][/path]`.
#[derive(Debug, Clone, PartialEq)]
pub struct HostSource {
    /// Required scheme, lower-cased.
    pub scheme: Option<String>,
    /// Lower-cased host; may start with `*.`.
    pub host: String,
    /// `None` = scheme default, `Some(None)` = `:*`, `Some(Some(p))`.
    pub port: Option<Option<u16>>,
    /// Path prefix (ends with `/`) or exact path.
    pub path: Option<String>,
}

/// Resource types for CSP URL checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CspResourceType {
    /// Image sub-resources (`<img>`).
    Image,
    /// Stylesheets (`<link rel=stylesheet>`, `@import`).
    Style,
    /// Scripts (`<script src>`).
    Script,
    /// Connections (XHR, fetch, WebSocket).
    Connect,
    /// Other or unknown resource type.
    Default,
}

/// Inline content kinds for [`CspPolicy::allows_inline`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineKind {
    /// An inline `<script>` element.
    ScriptElement,
    /// An inline event-handler attribute (`onclick="…"`).
    ScriptAttribute,
    /// An inline `<style>` element.
    StyleElement,
    /// A `style=""` attribute.
    StyleAttribute,
}

/// Parse one CSP header value. A comma separates several policies in
/// one header (CSP3 §2.2.1); each must allow a load.
pub fn parse_csp(header: &str) -> CspPolicy {
    let policies = header
        .split(',')
        .map(parse_directive_set)
        .filter(DirectiveSet::is_active)
        .collect();
    CspPolicy { policies }
}

/// Combine every `Content-Security-Policy` header of a response.
/// Returns `None` when the response has no active policy.
pub fn parse_csp_headers(headers: &[(String, String)]) -> Option<CspPolicy> {
    let policies: Vec<DirectiveSet> = headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("content-security-policy"))
        .flat_map(|(_, v)| parse_csp(v).policies)
        .collect();
    (!policies.is_empty()).then_some(CspPolicy { policies })
}

/// Parse the `content` of a `<meta http-equiv="Content-Security-Policy">`.
///
/// Unlike a header the value is a single policy: a comma does not start
/// another one (HTML §4.2.5.3 "parse a serialized CSP"). The directives
/// that have no effect in a `<meta>` (`report-uri`, `frame-ancestors`,
/// `sandbox`) are not implemented for headers either, so they are ignored
/// here like any unknown directive. Returns `None` when nothing is left
/// to enforce.
pub fn parse_meta_csp(content: &str) -> Option<CspPolicy> {
    let set = parse_directive_set(content);
    set.is_active().then(|| CspPolicy {
        policies: vec![set],
    })
}

fn parse_directive_set(policy: &str) -> DirectiveSet {
    let mut set = DirectiveSet::default();
    for directive in policy.split(';') {
        let mut parts = directive.split_ascii_whitespace();
        let Some(name) = parts.next() else {
            continue;
        };
        let slot = match name.to_ascii_lowercase().as_str() {
            "default-src" => &mut set.default_src,
            "script-src" => &mut set.script_src,
            "script-src-elem" => &mut set.script_src_elem,
            "script-src-attr" => &mut set.script_src_attr,
            "style-src" => &mut set.style_src,
            "style-src-elem" => &mut set.style_src_elem,
            "style-src-attr" => &mut set.style_src_attr,
            "img-src" => &mut set.img_src,
            "connect-src" => &mut set.connect_src,
            _ => continue,
        };
        // Duplicate directives are ignored (CSP3 §2.2.1 step 2.4).
        if slot.is_none() {
            *slot = Some(parts.map(parse_source).collect());
        }
    }
    set
}

/// Parse a single CSP source token.
fn parse_source(token: &str) -> CspSource {
    let lower = token.to_ascii_lowercase();
    match lower.as_str() {
        "'self'" => return CspSource::SelF,
        "'none'" => return CspSource::None,
        "*" => return CspSource::Wildcard,
        "'unsafe-inline'" => return CspSource::UnsafeInline,
        "'unsafe-eval'" => return CspSource::UnsafeEval,
        "'unsafe-hashes'" => return CspSource::UnsafeHashes,
        "'strict-dynamic'" => return CspSource::StrictDynamic,
        _ => {},
    }
    if let Some(inner) = token.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')) {
        // Keyword values (nonce, digest) are case-sensitive.
        let inner_lower = inner.to_ascii_lowercase();
        if inner_lower.starts_with("nonce-") && inner.len() > 6 {
            return CspSource::Nonce(inner[6..].to_string());
        }
        for (prefix, alg) in [
            ("sha256-", HashAlg::Sha256),
            ("sha384-", HashAlg::Sha384),
            ("sha512-", HashAlg::Sha512),
        ] {
            if inner_lower.starts_with(prefix)
                && let Some(digest) = base64_decode_any(&inner[prefix.len()..])
            {
                return CspSource::Hash(alg, digest);
            }
        }
        return CspSource::Other(token.to_string());
    }
    // Scheme source: `scheme:` with nothing after the colon.
    if let Some(scheme) = lower.strip_suffix(':')
        && is_scheme(scheme)
    {
        return CspSource::Scheme(scheme.to_string());
    }
    parse_host_source(&lower).map_or_else(|| CspSource::Other(token.to_string()), CspSource::Host)
}

fn is_scheme(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// `[scheme "://"] host [":" port] [path]` (input already lower-cased).
fn parse_host_source(s: &str) -> Option<HostSource> {
    let (scheme, rest) = match s.find("://") {
        Some(i) if is_scheme(&s[..i]) => (Some(s[..i].to_string()), &s[i + 3..]),
        Some(_) => return None,
        None => (None, s),
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], Some(rest[i..].to_string())),
        None => (rest, None),
    };
    let (host, port) = match authority.rfind(':') {
        Some(i) if !authority.starts_with('[') || authority[..i].ends_with(']') => {
            let p = &authority[i + 1..];
            let port = if p == "*" {
                Some(None)
            } else {
                Some(Some(p.parse::<u16>().ok()?))
            };
            (&authority[..i], port)
        },
        _ => (authority, None),
    };
    let valid_host = host == "*"
        || host
            .strip_prefix("*.")
            .unwrap_or(host)
            .split('.')
            .all(|label| {
                !label.is_empty()
                    && label
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '[' | ']' | ':'))
            });
    if host.is_empty() || !valid_host {
        return None;
    }
    Some(HostSource {
        scheme,
        host: host.to_string(),
        port,
        path: path.filter(|p| p != "/"),
    })
}

impl DirectiveSet {
    fn is_active(&self) -> bool {
        self.default_src.is_some()
            || self.script_src.is_some()
            || self.script_src_elem.is_some()
            || self.script_src_attr.is_some()
            || self.style_src.is_some()
            || self.style_src_elem.is_some()
            || self.style_src_attr.is_some()
            || self.img_src.is_some()
            || self.connect_src.is_some()
    }

    fn for_resource(&self, kind: CspResourceType) -> Option<&Vec<CspSource>> {
        match kind {
            CspResourceType::Script => self
                .script_src_elem
                .as_ref()
                .or(self.script_src.as_ref())
                .or(self.default_src.as_ref()),
            CspResourceType::Style => self
                .style_src_elem
                .as_ref()
                .or(self.style_src.as_ref())
                .or(self.default_src.as_ref()),
            CspResourceType::Image => self.img_src.as_ref().or(self.default_src.as_ref()),
            CspResourceType::Connect => self.connect_src.as_ref().or(self.default_src.as_ref()),
            CspResourceType::Default => self.default_src.as_ref(),
        }
    }

    fn for_inline(&self, kind: InlineKind) -> Option<&Vec<CspSource>> {
        let (specific, general) = match kind {
            InlineKind::ScriptElement => (&self.script_src_elem, &self.script_src),
            InlineKind::ScriptAttribute => (&self.script_src_attr, &self.script_src),
            InlineKind::StyleElement => (&self.style_src_elem, &self.style_src),
            InlineKind::StyleAttribute => (&self.style_src_attr, &self.style_src),
        };
        specific
            .as_ref()
            .or(general.as_ref())
            .or(self.default_src.as_ref())
    }
}

impl CspPolicy {
    /// Check whether a resource URL is allowed for a given resource type.
    ///
    /// `page_url` is the URL of the page that declared the policy (for
    /// `'self'` and scheme-less host sources). Returns `true` if the load
    /// is permitted by every policy.
    pub fn allows(
        &self,
        resource_url: &str,
        page_url: &str,
        resource_type: CspResourceType,
    ) -> bool {
        let page = Url::parse(page_url);
        let Some(resource) = Url::parse(resource_url) else {
            // Unparseable URLs (`data:`, `blob:`) only pass scheme sources.
            return self.policies.iter().all(|p| {
                p.for_resource(resource_type).is_none_or(|list| {
                    let scheme = resource_url
                        .split_once(':')
                        .map(|(s, _)| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    list.iter()
                        .any(|s| matches!(s, CspSource::Scheme(x) if *x == scheme))
                })
            });
        };
        self.policies.iter().all(|p| {
            p.for_resource(resource_type)
                .is_none_or(|list| url_matches_list(&resource, page.as_ref(), list))
        })
    }

    /// Whether inline content of `kind` may run / apply.
    ///
    /// `nonce` is the element's `nonce` attribute (ignored for attribute
    /// kinds), `content` its text (for hash sources).
    pub fn allows_inline(&self, kind: InlineKind, nonce: Option<&str>, content: &str) -> bool {
        let mut digests = ContentDigests::new(content);
        self.policies.iter().all(|p| {
            p.for_inline(kind)
                .is_none_or(|list| inline_matches_list(kind, nonce, list, &mut digests))
        })
    }

    /// Whether scripts may compile strings to code (`eval`,
    /// `new Function`, string timers): every policy's `script-src`
    /// (falling back to `default-src`) must contain `'unsafe-eval'`
    /// (CSP3 §4.4, "EnsureCSPDoesNotBlockStringCompilation").
    pub fn allows_eval(&self) -> bool {
        self.policies.iter().all(|p| {
            p.script_src
                .as_ref()
                .or(p.default_src.as_ref())
                .is_none_or(|list| list.contains(&CspSource::UnsafeEval))
        })
    }

    /// This policy and `other` together: a load must pass both.
    pub fn and(mut self, other: CspPolicy) -> CspPolicy {
        self.policies.extend(other.policies);
        self
    }

    /// Returns `true` if this policy has any directives set.
    pub fn is_active(&self) -> bool {
        !self.policies.is_empty()
    }

    /// The individual policies (one per header / comma-separated part).
    pub fn policies(&self) -> &[DirectiveSet] {
        &self.policies
    }
}

/// CSP3 §6.7.3.3 "does element match source list for type and source".
fn inline_matches_list(
    kind: InlineKind,
    nonce: Option<&str>,
    list: &[CspSource],
    digests: &mut ContentDigests<'_>,
) -> bool {
    let is_script = matches!(
        kind,
        InlineKind::ScriptElement | InlineKind::ScriptAttribute
    );
    let is_attr = matches!(
        kind,
        InlineKind::ScriptAttribute | InlineKind::StyleAttribute
    );
    let has_nonce_or_hash = list
        .iter()
        .any(|s| matches!(s, CspSource::Nonce(_) | CspSource::Hash(..)));
    let strict_dynamic = is_script && list.contains(&CspSource::StrictDynamic);
    if list.contains(&CspSource::UnsafeInline) && !has_nonce_or_hash && !strict_dynamic {
        return true;
    }
    if !is_attr
        && let Some(n) = nonce.filter(|n| !n.is_empty())
        && list
            .iter()
            .any(|s| matches!(s, CspSource::Nonce(v) if v == n))
    {
        return true;
    }
    if is_attr && !list.contains(&CspSource::UnsafeHashes) {
        return false;
    }
    list.iter()
        .any(|s| matches!(s, CspSource::Hash(alg, want) if digests.matches(*alg, want)))
}

/// CSP3 §6.7.2.5 "does url match source list".
fn url_matches_list(url: &Url, page: Option<&Url>, list: &[CspSource]) -> bool {
    list.iter().any(|source| match source {
        CspSource::Wildcard => {
            matches!(url.scheme.as_str(), "http" | "https" | "ws" | "wss" | "ftp")
                || page.is_some_and(|p| p.scheme == url.scheme)
        },
        CspSource::SelF => page.is_some_and(|p| {
            p.same_origin(url)
                // http://host -> https://host on default ports.
                || (p.scheme == "http"
                    && url.scheme == "https"
                    && p.host.eq_ignore_ascii_case(&url.host)
                    && p.port.is_none_or(|port| port == 80)
                    && url.port.is_none_or(|port| port == 443))
        }),
        CspSource::Scheme(s) => scheme_matches(s, &url.scheme),
        CspSource::Host(h) => host_source_matches(h, url, page),
        _ => false,
    })
}

/// `http:` also allows `https:`, `ws:` also `wss:` (CSP3 §6.7.2.8).
fn scheme_matches(expr: &str, scheme: &str) -> bool {
    expr == scheme || (expr == "http" && scheme == "https") || (expr == "ws" && scheme == "wss")
}

fn host_source_matches(h: &HostSource, url: &Url, page: Option<&Url>) -> bool {
    let scheme_ok = match &h.scheme {
        Some(s) => scheme_matches(s, &url.scheme),
        // Scheme-less sources inherit the page's scheme (with upgrade).
        None => match page.map(|p| p.scheme.as_str()) {
            Some(ps) if !ps.is_empty() => scheme_matches(ps, &url.scheme),
            _ => matches!(url.scheme.as_str(), "http" | "https"),
        },
    };
    if !scheme_ok || url.host.is_empty() {
        return false;
    }
    let host = url.host.to_ascii_lowercase();
    let host_ok = match h.host.strip_prefix("*.") {
        Some(suffix) => host.len() > suffix.len() + 1 && host.ends_with(&format!(".{suffix}")),
        None => h.host == "*" || h.host == host,
    };
    if !host_ok {
        return false;
    }
    let effective = url.port.or_else(|| default_port(&url.scheme));
    let port_ok = match h.port {
        Some(None) => true,
        Some(Some(p)) => {
            Some(p) == effective
                // `http://host:80` also matches the upgraded `https://host`.
                || (p == 80 && url.scheme == "https" && effective == Some(443))
        },
        // No port in the source: the URL must use its scheme's default
        // (which also covers the `http:80` -> `https:443` upgrade).
        None => effective == default_port(&url.scheme),
    };
    if !port_ok {
        return false;
    }
    match &h.path {
        None => true,
        Some(p) if p.ends_with('/') => url.path.starts_with(p.as_str()),
        Some(p) => url.path == *p,
    }
}

// -------------------------------------------------------------------
// Base64 (for hash sources)
// -------------------------------------------------------------------

/// Decode standard or URL-safe base64, padding optional.
fn base64_decode_any(input: &str) -> Option<Vec<u8>> {
    if input.is_empty() || input.bytes().any(|b| b.is_ascii_whitespace()) {
        return None;
    }
    let standard = input.replace('-', "+").replace('_', "/");
    oasis_types::util::base64::decode(&standard).ok()
}

// -------------------------------------------------------------------
// Tests
// -------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn first(policy: &CspPolicy) -> &DirectiveSet {
        &policy.policies()[0]
    }

    fn allows(csp: &str, resource: &str, page: &str, kind: CspResourceType) -> bool {
        parse_csp(csp).allows(resource, page, kind)
    }

    #[test]
    fn parse_empty_header() {
        assert!(!parse_csp("").is_active());
        assert!(!parse_csp("unknown-directive x").is_active());
    }

    #[test]
    fn parse_default_src_none() {
        let policy = parse_csp("default-src 'none'");
        assert!(policy.is_active());
        assert_eq!(first(&policy).default_src, Some(vec![CspSource::None]));
    }

    #[test]
    fn parse_source_kinds() {
        let policy = parse_csp(
            "script-src 'self' 'nonce-AbC=' 'sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=' \
             https: data: *.cdn.test:* https://x.test/static/ 'unsafe-eval'",
        );
        let list = first(&policy).script_src.clone().unwrap();
        assert_eq!(list[0], CspSource::SelF);
        // Nonce values keep their case.
        assert_eq!(list[1], CspSource::Nonce("AbC=".into()));
        assert!(matches!(&list[2], CspSource::Hash(HashAlg::Sha256, d) if d.len() == 32));
        assert_eq!(list[3], CspSource::Scheme("https".into()));
        assert_eq!(list[4], CspSource::Scheme("data".into()));
        assert!(
            matches!(&list[5], CspSource::Host(h) if h.host == "*.cdn.test"
            && h.port == Some(None))
        );
        assert!(
            matches!(&list[6], CspSource::Host(h) if h.scheme.as_deref() == Some("https")
            && h.path.as_deref() == Some("/static/"))
        );
        assert_eq!(list[7], CspSource::UnsafeEval);
    }

    #[test]
    fn duplicate_directives_are_ignored() {
        let policy = parse_csp("default-src 'self'; default-src *");
        assert_eq!(first(&policy).default_src, Some(vec![CspSource::SelF]));
    }

    #[test]
    fn allows_wildcard() {
        assert!(allows(
            "default-src *",
            "http://evil.com/script.js",
            "http://example.com/page",
            CspResourceType::Default,
        ));
        // `*` does not cover data: URLs.
        assert!(!allows(
            "style-src *",
            "data:text/css,a{}",
            "http://example.com/",
            CspResourceType::Style
        ));
    }

    #[test]
    fn blocks_none() {
        assert!(!allows(
            "default-src 'none'",
            "http://example.com/image.png",
            "http://example.com/page",
            CspResourceType::Image,
        ));
    }

    #[test]
    fn self_matches_normalized_origin_and_upgrade() {
        let csp = "default-src 'self'";
        let kind = CspResourceType::Style;
        assert!(allows(
            csp,
            "http://example.com/s.css",
            "http://example.com/p",
            kind
        ));
        // Case and default port don't create a new origin (F15).
        assert!(allows(
            csp,
            "https://EXAMPLE.com:443/s.css",
            "https://example.com/p",
            kind
        ));
        // http page, https resource on the same host: allowed upgrade.
        assert!(allows(
            csp,
            "https://example.com/s.css",
            "http://example.com/p",
            kind
        ));
        assert!(!allows(
            csp,
            "http://example.com/s.css",
            "https://example.com/p",
            kind
        ));
        assert!(!allows(
            csp,
            "http://other.com/style.css",
            "http://example.com/page",
            kind
        ));
    }

    #[test]
    fn host_sources() {
        let kind = CspResourceType::Image;
        let page = "https://example.com/page";
        assert!(allows(
            "img-src https://cdn.example.com",
            "https://cdn.example.com/a",
            page,
            kind
        ));
        assert!(!allows(
            "img-src https://cdn.example.com",
            "https://evil.com/a",
            page,
            kind
        ));
        // Scheme-less source inherits the page scheme.
        assert!(allows("img-src cdn.test", "https://cdn.test/a", page, kind));
        assert!(!allows("img-src cdn.test", "http://cdn.test/a", page, kind));
        // `*.` matches subdomains only.
        assert!(allows(
            "img-src *.example.com",
            "https://a.b.example.com/x",
            page,
            kind
        ));
        assert!(!allows(
            "img-src *.example.com",
            "https://example.com/x",
            page,
            kind
        ));
        // Ports.
        assert!(!allows(
            "img-src https://cdn.test",
            "https://cdn.test:8443/a",
            page,
            kind
        ));
        assert!(allows(
            "img-src https://cdn.test:*",
            "https://cdn.test:8443/a",
            page,
            kind
        ));
        assert!(allows(
            "img-src https://cdn.test:8443",
            "https://cdn.test:8443/a",
            page,
            kind
        ));
        // Paths.
        let csp = "img-src https://cdn.test/static/";
        assert!(allows(csp, "https://cdn.test/static/a.png", page, kind));
        assert!(!allows(csp, "https://cdn.test/other/a.png", page, kind));
        let csp = "img-src https://cdn.test/logo.png";
        assert!(allows(csp, "https://cdn.test/logo.png", page, kind));
        assert!(!allows(csp, "https://cdn.test/logo.png2", page, kind));
    }

    #[test]
    fn scheme_sources() {
        let kind = CspResourceType::Style;
        let page = "https://example.com/";
        assert!(allows(
            "style-src https:",
            "https://any.test/a.css",
            page,
            kind
        ));
        assert!(!allows(
            "style-src https:",
            "http://any.test/a.css",
            page,
            kind
        ));
        assert!(allows(
            "style-src http:",
            "https://any.test/a.css",
            page,
            kind
        ));
        assert!(allows("style-src data:", "data:text/css,a{}", page, kind));
    }

    #[test]
    fn directive_fallbacks() {
        let csp = "default-src 'self'; script-src 'none'; style-src-elem https://cdn.test";
        let page = "http://example.com/page";
        assert!(allows(
            csp,
            "http://example.com/img.png",
            page,
            CspResourceType::Image
        ));
        assert!(!allows(
            csp,
            "http://example.com/app.js",
            page,
            CspResourceType::Script
        ));
        assert!(allows(
            csp,
            "https://cdn.test/a.css",
            page,
            CspResourceType::Style
        ));
        assert!(!allows(
            csp,
            "http://example.com/a.css",
            page,
            CspResourceType::Style
        ));
        assert!(allows(
            "",
            "http://any.com/x",
            page,
            CspResourceType::Default
        ));
    }

    #[test]
    fn every_policy_must_allow() {
        // Two policies in one header (comma) and across headers.
        let policy = parse_csp("default-src *, connect-src 'self'");
        assert_eq!(policy.policies().len(), 2);
        assert!(!policy.allows(
            "http://evil.test/",
            "http://a.test/",
            CspResourceType::Connect
        ));
        assert!(policy.allows(
            "http://a.test/x",
            "http://a.test/",
            CspResourceType::Connect
        ));

        let headers = vec![
            (
                "content-security-policy".to_string(),
                "connect-src *".to_string(),
            ),
            (
                "Content-Security-Policy".to_string(),
                "connect-src 'none'".to_string(),
            ),
            (
                "content-security-policy-report-only".to_string(),
                "default-src *".to_string(),
            ),
        ];
        let policy = parse_csp_headers(&headers).unwrap();
        assert_eq!(policy.policies().len(), 2);
        assert!(!policy.allows("http://a.test/", "http://a.test/", CspResourceType::Connect));
        assert!(parse_csp_headers(&[]).is_none());
    }

    #[test]
    fn inline_scripts_need_unsafe_inline_nonce_or_hash() {
        let k = InlineKind::ScriptElement;
        assert!(parse_csp("img-src *").allows_inline(k, None, "x()"));
        assert!(!parse_csp("script-src 'self'").allows_inline(k, None, "x()"));
        assert!(!parse_csp("default-src 'self'").allows_inline(k, None, "x()"));
        assert!(parse_csp("script-src 'unsafe-inline'").allows_inline(k, None, "x()"));

        let csp = parse_csp("script-src 'nonce-r4nd0m' 'unsafe-inline'");
        assert!(csp.allows_inline(k, Some("r4nd0m"), "x()"));
        // A nonce in the list disables 'unsafe-inline'.
        assert!(!csp.allows_inline(k, None, "x()"));
        assert!(!csp.allows_inline(k, Some("wrong"), "x()"));
        assert!(!csp.allows_inline(k, Some("R4ND0M"), "x()"));
        // Nonces never apply to attributes.
        assert!(!csp.allows_inline(InlineKind::ScriptAttribute, Some("r4nd0m"), "x()"));
    }

    #[test]
    fn hash_sources_match_sha256() {
        // echo -n "alert('Hello, world.');" | openssl dgst -sha256 -binary | base64
        let csp = parse_csp("script-src 'sha256-qznLcsROx4GACP2dm0UCKCzCG+HiZ1guq6ZZDob/Tng='");
        let k = InlineKind::ScriptElement;
        assert!(csp.allows_inline(k, None, "alert('Hello, world.');"));
        assert!(!csp.allows_inline(k, None, "alert('Hello, world!');"));
        // base64url spelling of the same digest.
        let csp = parse_csp("script-src 'sha256-qznLcsROx4GACP2dm0UCKCzCG-HiZ1guq6ZZDob_Tng'");
        assert!(csp.allows_inline(k, None, "alert('Hello, world.');"));
        // Attributes only match hashes with 'unsafe-hashes'.
        let h = "'sha256-qznLcsROx4GACP2dm0UCKCzCG+HiZ1guq6ZZDob/Tng='";
        let a = InlineKind::ScriptAttribute;
        let content = "alert('Hello, world.');";
        assert!(!parse_csp(&format!("script-src {h}")).allows_inline(a, None, content));
        let csp = parse_csp(&format!("script-src 'unsafe-hashes' {h}"));
        assert!(csp.allows_inline(a, None, content));
    }

    #[test]
    fn strict_dynamic_disables_unsafe_inline_for_scripts_only() {
        let csp =
            parse_csp("script-src 'strict-dynamic' 'unsafe-inline'; style-src 'unsafe-inline'");
        assert!(!csp.allows_inline(InlineKind::ScriptElement, None, "x"));
        assert!(csp.allows_inline(InlineKind::StyleElement, None, "a{}"));
    }

    #[test]
    fn style_attr_and_elem_directives() {
        let csp = parse_csp("style-src 'self'; style-src-attr 'unsafe-inline'");
        assert!(csp.allows_inline(InlineKind::StyleAttribute, None, "color:red"));
        assert!(!csp.allows_inline(InlineKind::StyleElement, None, "a{}"));
    }

    #[test]
    fn hash_sources_match_sha384_and_sha512() {
        // Digests of `alert('Hello, world.');` (Python hashlib).
        const SHA384: &str =
            "sha384-H8BRh8j48O9oYatfu5AZzq6A9RINhZO5H16dQZngK7T62em8MUt1FLm52t+eX6xO";
        const SHA512: &str = "sha512-\
            Q2bFTOhEALkN8hOms2FKTDLy7eugP2zFZ1T8LCvX42Fp3WoNr3bjZSAHeOsHrbV1Fu9/A0EzCinRE7Af1ofPrw==";
        let k = InlineKind::ScriptElement;
        let (good, bad) = ("alert('Hello, world.');", "alert('Hello, world!');");
        for hash in [SHA384, SHA512] {
            let csp = parse_csp(&format!("script-src 'self' '{hash}'"));
            assert!(csp.allows_inline(k, None, good), "{hash}");
            assert!(!csp.allows_inline(k, None, bad), "{hash}");
            // Two policies: both hashes are checked.
            let both = parse_csp(&format!("script-src '{hash}', script-src 'self'"));
            assert!(!both.allows_inline(k, None, good));
        }
        // A digest under the wrong algorithm label never matches.
        let mislabeled = SHA384.replace("sha384", "sha512");
        assert!(!parse_csp(&format!("script-src '{mislabeled}'")).allows_inline(k, None, good));
    }

    #[test]
    fn eval_needs_unsafe_eval() {
        assert!(parse_csp("img-src 'none'").allows_eval());
        assert!(!parse_csp("script-src 'self' 'unsafe-inline'").allows_eval());
        assert!(!parse_csp("default-src *").allows_eval());
        assert!(parse_csp("script-src 'self' 'unsafe-eval'").allows_eval());
        assert!(parse_csp("default-src 'none'; script-src 'UNSAFE-EVAL'").allows_eval());
        // `script-src-elem` does not govern string compilation.
        assert!(parse_csp("script-src-elem 'none'").allows_eval());
        // Every policy must allow it.
        assert!(!parse_csp("script-src 'unsafe-eval', script-src 'self'").allows_eval());
    }

    #[test]
    fn meta_policies() {
        // A comma does not split a meta policy into two.
        let one = parse_meta_csp("connect-src http://a.test, script-src 'none'").unwrap();
        assert_eq!(one.policies().len(), 1);
        assert!(one.policies()[0].script_src.is_none());
        // Only directives without effect in a meta: nothing to enforce.
        assert!(parse_meta_csp("sandbox; report-uri /r; frame-ancestors 'none'").is_none());
        assert!(parse_meta_csp("").is_none());
        // Combined with the header policy, both must pass.
        let both = parse_csp("connect-src http://a.test http://b.test")
            .and(parse_meta_csp("connect-src http://b.test http://c.test").unwrap());
        let ok = |u| both.allows(u, "http://p.test/", CspResourceType::Connect);
        assert!(!ok("http://a.test/"));
        assert!(ok("http://b.test/"));
        assert!(!ok("http://c.test/"));
    }
}
