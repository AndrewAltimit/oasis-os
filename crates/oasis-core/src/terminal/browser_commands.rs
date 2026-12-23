//! Terminal commands for the browser subsystem.
//!
//! These commands live in oasis-core (not oasis-browser) because they
//! depend on the `Command` / `CommandRegistry` types from oasis-terminal.
//! Keeping them here avoids a dependency from oasis-browser → oasis-terminal.

use oasis_terminal::cmd_helpers::{self, FlagSpec, parse_flags};
use oasis_terminal::{Command, CommandOutput, CommandRegistry, Environment, resolve_path};
use oasis_types::error::{OasisError, Result};
use oasis_types::ipc::BrowserRequest;
use oasis_vfs::EntryKind;

/// Register all browser commands into a registry.
pub fn register_browser_commands(reg: &mut CommandRegistry) {
    reg.register(Box::new(BrowseCmd));
    reg.register(Box::new(FetchCmd));
    reg.register(Box::new(GeminiCmd));
    reg.register(Box::new(CurlCmd));
    reg.register(Box::new(SandboxCmd));
}

// -------------------------------------------------------------------
// browse
// -------------------------------------------------------------------
struct BrowseCmd;

impl Command for BrowseCmd {
    fn name(&self) -> &str {
        "browse"
    }

    fn description(&self) -> &str {
        "Open URL in browser or manage browser state"
    }

    fn usage(&self) -> &str {
        "browse <url> | browse bookmarks | browse history | browse home | \
         browse back | browse forward | browse reload | browse reader | \
         browse sandbox <url>"
    }

    fn category(&self) -> &str {
        "browser"
    }

    fn execute(&self, args: &[&str], env: &mut Environment<'_>) -> Result<CommandOutput> {
        if args.is_empty() {
            return Err(usage(self));
        }

        let (request, message): (BrowserRequest, String) = match args[0] {
            "bookmarks" => (
                BrowserRequest::Bookmarks,
                "Opening bookmarks page...".into(),
            ),
            "history" => (BrowserRequest::History, "Opening history page...".into()),
            "home" => (BrowserRequest::Home, "Navigating to home page...".into()),
            "back" => (BrowserRequest::Back, "Navigating back...".into()),
            "forward" => (BrowserRequest::Forward, "Navigating forward...".into()),
            "reload" => (BrowserRequest::Reload, "Reloading...".into()),
            "reader" => (BrowserRequest::Reader, "Toggling reader mode...".into()),
            "sandbox" => {
                let Some(url) = args.get(1) else {
                    return Err(usage(self));
                };
                let url = page_url(url, env);
                let message = format!("Opening {url} in sandbox mode...");
                (BrowserRequest::Sandbox(url), message)
            },
            url => {
                let url = page_url(url, env);
                let message = format!("Opening {url}...");
                (BrowserRequest::Open(url), message)
            },
        };
        queue_browser_request(env, &request)?;
        Ok(CommandOutput::Text(format!("[browser] {message}")))
    }
}

/// The command error that shows how `cmd` is used.
fn usage(cmd: &dyn Command) -> OasisError {
    OasisError::Command(format!("usage: {}", cmd.usage()).into())
}

fn failed(message: String) -> OasisError {
    OasisError::Command(message.into())
}

/// The URL of what the user typed: a URL, a file (relative to the working
/// directory) or a bare host name.
fn page_url(address: &str, env: &Environment<'_>) -> String {
    if address.contains("://") || address.starts_with("about:") {
        return address.to_string();
    }
    let path = resolve_path(&env.cwd, address);
    if address.starts_with(['/', '.']) || env.vfs.exists(&path) {
        oasis_browser::file_url(&path)
    } else {
        format!("https://{address}")
    }
}

/// VFS file the `browse` command queues its [`BrowserRequest`] in; the
/// host opens the browser and applies it on its next frame.
pub use oasis_types::ipc::BROWSER_REQUEST_PATH;

fn queue_browser_request(env: &mut Environment<'_>, request: &BrowserRequest) -> Result<()> {
    for dir in ["/var", "/var/browser"] {
        if !env.vfs.exists(dir) {
            env.vfs.mkdir(dir)?;
        }
    }
    env.vfs
        .write(BROWSER_REQUEST_PATH, request.to_line().as_bytes())
}

// -------------------------------------------------------------------
// fetch, curl
// -------------------------------------------------------------------

/// What a `fetch` / `curl` command line asks for.
#[derive(Default)]
#[cfg_attr(
    target_arch = "wasm32",
    allow(dead_code, reason = "no HTTP client there")
)]
struct FetchOptions<'a> {
    method: Option<&'a str>,
    headers: Vec<(&'a str, &'a str)>,
    body: Option<String>,
    /// Print the status line and headers (`-i`), and nothing else (`-I`).
    show_headers: bool,
    show_body: bool,
    /// An error status is a failure without output (`-f`).
    fail: bool,
    output: Option<&'a str>,
}

/// A response, from the VFS or the network.
struct Fetched {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// Fetch `url`: a file, a page mirrored under `/sites`, or HTTP(S).
fn load(url: &str, opts: &FetchOptions<'_>, env: &Environment<'_>) -> Result<Fetched> {
    let path = url_to_vfs_path(url);
    if opts.body.is_none() && env.vfs.stat(&path).is_ok_and(|m| m.kind == EntryKind::File) {
        let body = env.vfs.read(&path)?;
        return Ok(Fetched {
            status: 200,
            headers: vec![
                ("VFS-Path".to_string(), path.clone()),
                ("Content-Length".to_string(), body.len().to_string()),
                (
                    "Content-Type".to_string(),
                    guess_content_type(&path).to_string(),
                ),
            ],
            body,
        });
    }
    if url.starts_with("vfs://") {
        return Err(failed(format!("{path}: not found")));
    }
    load_http(url, opts, env)
}

#[cfg(not(target_arch = "wasm32"))]
fn load_http(url: &str, opts: &FetchOptions<'_>, env: &Environment<'_>) -> Result<Fetched> {
    use oasis_http::{Url, http::http_request_full};

    let url = if url.contains("://") {
        url.to_string()
    } else {
        format!("http://{url}")
    };
    let parsed = Url::parse(&url)
        .filter(|u| matches!(u.scheme.as_str(), "http" | "https"))
        .ok_or_else(|| failed(format!("{url}: not an http:// or https:// URL")))?;
    // Without this the reply is a page for people that says so.
    if parsed.scheme == "https" && env.tls.is_none() {
        return Err(failed(format!("{url}: https is not available here")));
    }
    let default = if opts.body.is_some() { "POST" } else { "GET" };
    let (resp, headers) = http_request_full(
        opts.method.unwrap_or(default),
        &parsed,
        opts.body.as_deref().map(str::as_bytes),
        &opts.headers,
        env.tls,
    )?;
    Ok(Fetched {
        status: resp.status,
        headers,
        body: resp.body,
    })
}

#[cfg(target_arch = "wasm32")]
fn load_http(url: &str, _: &FetchOptions<'_>, _: &Environment<'_>) -> Result<Fetched> {
    Err(failed(format!(
        "{url}: not in the file system, and the web page this runs in cannot fetch it"
    )))
}

fn fetch(
    name: &str,
    url: &str,
    opts: &FetchOptions<'_>,
    env: &mut Environment<'_>,
) -> Result<CommandOutput> {
    let got = load(url, opts, env)
        .map_err(|e| failed(format!("{name}: {}", cmd_helpers::error_text(&e))))?;
    if opts.fail && got.status >= 400 {
        return Err(failed(format!("{name}: {url}: HTTP status {}", got.status)));
    }
    let mut out = String::new();
    if opts.show_headers {
        out.push_str(&format!("HTTP-Status: {}", got.status));
        for (key, value) in &got.headers {
            out.push_str(&format!("\n{key}: {value}"));
        }
        if !opts.show_body {
            return Ok(CommandOutput::Text(out));
        }
        out.push_str("\n\n");
    }
    if let Some(file) = opts.output {
        let path = resolve_path(&env.cwd, file);
        env.vfs.write(&path, &got.body)?;
        return Ok(CommandOutput::Text(format!(
            "{} bytes saved to {file}",
            got.body.len()
        )));
    }
    let body = String::from_utf8(got.body).or_else(|e| {
        let data = e.into_bytes();
        if data.contains(&0) {
            return Err(failed(format!(
                "{name}: {url}: {} bytes of binary data; save them with curl -o <file>",
                data.len()
            )));
        }
        Ok(String::from_utf8_lossy(&data).into_owned())
    })?;
    out.push_str(&body);
    Ok(CommandOutput::Text(out))
}

struct FetchCmd;

impl Command for FetchCmd {
    fn name(&self) -> &str {
        "fetch"
    }

    fn description(&self) -> &str {
        "Fetch a URL and print the response"
    }

    fn usage(&self) -> &str {
        "fetch <url> | fetch headers <url>"
    }

    fn category(&self) -> &str {
        "browser"
    }

    fn execute(&self, args: &[&str], env: &mut Environment<'_>) -> Result<CommandOutput> {
        let (headers, url) = match args {
            ["headers", url] => (true, url),
            [url] if *url != "headers" => (false, url),
            _ => return Err(usage(self)),
        };
        let opts = FetchOptions {
            show_headers: headers,
            show_body: !headers,
            ..FetchOptions::default()
        };
        fetch("fetch", url, &opts, env)
    }
}

struct CurlCmd;

impl Command for CurlCmd {
    fn name(&self) -> &str {
        "curl"
    }

    fn description(&self) -> &str {
        "Fetch a URL, with curl's common options"
    }

    fn usage(&self) -> &str {
        "curl [-iIf] [-o file] [-X method] [-H 'Name: value']... [-d data] <url>"
    }

    fn category(&self) -> &str {
        "browser"
    }

    fn execute(&self, args: &[&str], env: &mut Environment<'_>) -> Result<CommandOutput> {
        // -s, -S and -L are what it does anyway.
        let spec = FlagSpec {
            switches: "iIfsSL",
            valued: "oXHd",
            long: &[
                ("include", 'i'),
                ("head", 'I'),
                ("fail", 'f'),
                ("silent", 's'),
                ("show-error", 'S'),
                ("location", 'L'),
                ("output", 'o'),
                ("request", 'X'),
                ("header", 'H'),
                ("data", 'd'),
            ],
        };
        let flags = parse_flags(args, &spec, self.usage())?;
        let [url] = flags.positional[..] else {
            return Err(usage(self));
        };
        let headers: Option<Vec<_>> = flags
            .values('H')
            .map(|h| h.split_once(':').map(|(k, v)| (k.trim(), v.trim())))
            .collect();
        let headers = headers.ok_or_else(|| failed("curl: -H takes 'Name: value'".to_string()))?;
        let data: Vec<&str> = flags.values('d').collect();
        let head = flags.has('I');
        let opts = FetchOptions {
            method: flags.value('X').or(head.then_some("HEAD")),
            headers,
            body: (!data.is_empty()).then(|| data.join("&")),
            show_headers: head || flags.has('i'),
            show_body: !head,
            fail: flags.has('f'),
            output: flags.value('o'),
        };
        fetch("curl", url, &opts, env)
    }
}

/// Convert URL to a VFS path for the fetch command.
fn url_to_vfs_path(url: &str) -> String {
    // Strip protocol.
    let path = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .or_else(|| url.strip_prefix("vfs://"))
        .unwrap_or(url);

    if url.starts_with("vfs://") {
        format!("/{}", path)
    } else {
        // Map host/path to /sites/host/path.
        let mut result = format!("/sites/{}", path);
        // Check whether the URL path (after the hostname) ends with
        // a filename.  Split host from path-portion at the first `/`.
        let url_path_part = path.find('/').map(|i| &path[i..]).unwrap_or("");
        let has_file = url_path_part.rsplit('/').next().unwrap_or("").contains('.');
        if result.ends_with('/') || !has_file {
            if !result.ends_with('/') {
                result.push('/');
            }
            result.push_str("index.html");
        }
        result
    }
}

/// Guess content type from file path.
fn guess_content_type(path: &str) -> &'static str {
    if let Some(ext) = path.rsplit('.').next() {
        match ext {
            "html" | "htm" => "text/html",
            "css" => "text/css",
            "js" => "application/javascript",
            "json" => "application/json",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "bmp" => "image/bmp",
            "txt" => "text/plain",
            "xml" => "application/xml",
            _ => "application/octet-stream",
        }
    } else {
        "application/octet-stream"
    }
}

// -------------------------------------------------------------------
// gemini
// -------------------------------------------------------------------
struct GeminiCmd;

impl Command for GeminiCmd {
    fn name(&self) -> &str {
        "gemini"
    }

    fn description(&self) -> &str {
        "Open a Gemini URL in the browser"
    }

    fn usage(&self) -> &str {
        "gemini <url>"
    }

    fn category(&self) -> &str {
        "browser"
    }

    fn execute(&self, args: &[&str], env: &mut Environment<'_>) -> Result<CommandOutput> {
        let [url] = args else {
            return Err(usage(self));
        };
        let url = if url.starts_with("gemini://") {
            url.to_string()
        } else {
            format!("gemini://{url}")
        };
        queue_browser_request(env, &BrowserRequest::Open(url.clone()))?;
        Ok(CommandOutput::Text(format!("[browser] Opening {url}...")))
    }
}

// -------------------------------------------------------------------
// sandbox
// -------------------------------------------------------------------
struct SandboxCmd;

impl Command for SandboxCmd {
    fn name(&self) -> &str {
        "sandbox"
    }

    fn description(&self) -> &str {
        "Toggle browser sandbox mode (block/allow network requests)"
    }

    fn usage(&self) -> &str {
        "sandbox on | sandbox off"
    }

    fn category(&self) -> &str {
        "browser"
    }

    fn execute(&self, args: &[&str], _env: &mut Environment<'_>) -> Result<CommandOutput> {
        match args.first().copied() {
            Some("on") => Ok(CommandOutput::browser_sandbox(true)),
            Some("off") => Ok(CommandOutput::browser_sandbox(false)),
            _ => Err(usage(self)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oasis_terminal::{CommandOutput, CommandRegistry, CommandSignal, Environment};
    use oasis_vfs::{MemoryVfs, Vfs};

    fn setup() -> (CommandRegistry, MemoryVfs) {
        let mut reg = CommandRegistry::new();
        register_browser_commands(&mut reg);
        (reg, MemoryVfs::new())
    }

    fn exec(reg: &CommandRegistry, vfs: &mut MemoryVfs, line: &str) -> Result<CommandOutput> {
        let mut env = Environment {
            cwd: "/".to_string(),
            vfs,
            power: None,
            time: None,
            usb: None,
            network: None,
            tls: None,
            stdin: None,
            stderr: String::new(),
        };
        reg.execute(line, &mut env)
    }

    #[test]
    fn missing_arguments_are_errors_with_the_usage() {
        let (reg, mut vfs) = setup();
        for line in [
            "browse",
            "browse sandbox",
            "fetch",
            "curl",
            "gemini",
            "sandbox",
        ] {
            let e = exec(&reg, &mut vfs, line).unwrap_err().to_string();
            assert!(e.contains("usage: "), "{line}: {e}");
        }
    }

    /// `gemini` used to report a page it never asked for.
    #[test]
    fn gemini_opens_the_browser() {
        let (reg, mut vfs) = setup();
        exec(&reg, &mut vfs, "gemini gem.test").unwrap();
        assert_eq!(
            vfs.read(BROWSER_REQUEST_PATH).unwrap(),
            b"open gemini://gem.test"
        );
    }

    #[test]
    fn browse_takes_files_and_bare_hosts() {
        let (reg, mut vfs) = setup();
        vfs.write("/page.html", b"x").unwrap();
        for (arg, url) in [
            ("page.html", "vfs://page.html"),
            ("/a/b.html", "vfs://a/b.html"),
            ("example.com", "https://example.com"),
            ("vfs://sites/x", "vfs://sites/x"),
        ] {
            exec(&reg, &mut vfs, &format!("browse {arg}")).unwrap();
            let request = vfs.read(BROWSER_REQUEST_PATH).unwrap();
            assert_eq!(String::from_utf8(request).unwrap(), format!("open {url}"));
        }
    }

    #[test]
    fn curl_saves_pipes_and_fails() {
        let (reg, mut vfs) = setup();
        let long = "line of text\n".repeat(1000);
        vfs.write("/big.txt", long.as_bytes()).unwrap();
        vfs.write("/bin.dat", &[0, 159, 146, 150]).unwrap();
        let CommandOutput::Text(s) = exec(&reg, &mut vfs, "curl -sSL vfs://big.txt").unwrap()
        else {
            panic!("no text")
        };
        assert_eq!(s, long, "nothing is cut off");
        exec(&reg, &mut vfs, "curl -o copy.dat vfs://bin.dat").unwrap();
        assert_eq!(vfs.read("/copy.dat").unwrap(), [0, 159, 146, 150]);
        for (line, want) in [
            ("curl vfs://bin.dat", "4 bytes of binary data"),
            ("curl vfs://none", "curl: /none: not found"),
            ("curl -H nonsense http://x.test", "-H takes"),
            ("fetch gemini://x.test", "not an http:// or https:// URL"),
            ("curl https://x.test", "https is not available here"),
        ] {
            let e = exec(&reg, &mut vfs, line).unwrap_err().to_string();
            assert!(e.contains(want), "{line}: {e}");
        }
    }

    #[test]
    fn browse_url_returns_opening_message() {
        let (reg, mut vfs) = setup();
        let __out = exec(&reg, &mut vfs, "browse https://example.com").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("Opening"));
        assert!(s.contains("https://example.com"));
    }

    #[test]
    fn browse_bookmarks() {
        let (reg, mut vfs) = setup();
        let __out = exec(&reg, &mut vfs, "browse bookmarks").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("bookmarks"));
    }

    #[test]
    fn browse_history() {
        let (reg, mut vfs) = setup();
        let __out = exec(&reg, &mut vfs, "browse history").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("history"));
    }

    #[test]
    fn browse_home() {
        let (reg, mut vfs) = setup();
        let __out = exec(&reg, &mut vfs, "browse home").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("home"));
    }

    #[test]
    fn browse_back() {
        let (reg, mut vfs) = setup();
        let __out = exec(&reg, &mut vfs, "browse back").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("back"));
    }

    #[test]
    fn browse_forward() {
        let (reg, mut vfs) = setup();
        let __out = exec(&reg, &mut vfs, "browse forward").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("forward"));
    }

    #[test]
    fn browse_reader() {
        let (reg, mut vfs) = setup();
        let __out = exec(&reg, &mut vfs, "browse reader").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("reader"));
    }

    #[test]
    fn browse_sandbox_with_url() {
        let (reg, mut vfs) = setup();
        let __out = exec(&reg, &mut vfs, "browse sandbox https://untrusted.example").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("sandbox"));
        assert!(s.contains("https://untrusted.example"));
    }

    #[test]
    fn browse_queues_a_host_request() {
        let (reg, mut vfs) = setup();
        let request =
            |vfs: &MemoryVfs| String::from_utf8(vfs.read(BROWSER_REQUEST_PATH).unwrap()).unwrap();
        exec(&reg, &mut vfs, "browse https://example.com/a").unwrap();
        assert_eq!(request(&vfs), "open https://example.com/a");
        exec(&reg, &mut vfs, "browse reload").unwrap();
        assert_eq!(request(&vfs), "reload");
        exec(&reg, &mut vfs, "browse sandbox vfs://x").unwrap();
        assert_eq!(request(&vfs), "sandbox vfs://x");
    }

    #[test]
    fn fetch_headers_subcommand() {
        let (reg, mut vfs) = setup();
        vfs.mkdir("/sites").unwrap();
        vfs.mkdir("/sites/example.com").unwrap();
        vfs.write("/sites/example.com/index.html", b"<html>hello</html>")
            .unwrap();
        let __out = exec(&reg, &mut vfs, "fetch headers https://example.com").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("Content-Length:"));
        assert!(s.contains("Content-Type: text/html"));
        assert!(s.contains("VFS-Path:"));
    }

    #[test]
    fn url_to_vfs_path_mapping() {
        assert_eq!(
            url_to_vfs_path("https://example.com/page.html"),
            "/sites/example.com/page.html"
        );
        assert_eq!(
            url_to_vfs_path("http://example.com/"),
            "/sites/example.com/index.html"
        );
        assert_eq!(url_to_vfs_path("vfs://data/file.txt"), "/data/file.txt");
        // No protocol -- treated as host path.
        assert_eq!(
            url_to_vfs_path("example.com"),
            "/sites/example.com/index.html"
        );
    }

    #[test]
    fn gemini_url_auto_prefix() {
        let (reg, mut vfs) = setup();
        let __out = exec(&reg, &mut vfs, "gemini geminispace.info").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("gemini://geminispace.info"));
    }

    #[test]
    fn gemini_url_already_has_prefix() {
        let (reg, mut vfs) = setup();
        let __out = exec(&reg, &mut vfs, "gemini gemini://geminispace.info/").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("gemini://geminispace.info/"));
        // Should NOT double-prefix.
        assert!(!s.contains("gemini://gemini://"));
    }

    #[test]
    fn fetch_reads_from_vfs() {
        let (reg, mut vfs) = setup();
        vfs.mkdir("/sites").unwrap();
        vfs.mkdir("/sites/example.com").unwrap();
        vfs.write("/sites/example.com/page.html", b"<html>content</html>")
            .unwrap();
        let __out = exec(&reg, &mut vfs, "fetch https://example.com/page.html").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("<html>content</html>"));
    }

    #[test]
    fn guess_content_type_known_extensions() {
        assert_eq!(guess_content_type("/foo/bar.html"), "text/html");
        assert_eq!(guess_content_type("/foo/bar.css"), "text/css");
        assert_eq!(guess_content_type("/foo/bar.js"), "application/javascript");
        assert_eq!(guess_content_type("/foo/bar.json"), "application/json");
        assert_eq!(guess_content_type("/foo/bar.png"), "image/png");
        assert_eq!(guess_content_type("/foo/bar.jpg"), "image/jpeg");
        assert_eq!(guess_content_type("/foo/bar.gif"), "image/gif");
        assert_eq!(guess_content_type("/foo/bar.bmp"), "image/bmp");
        assert_eq!(guess_content_type("/foo/bar.txt"), "text/plain");
    }

    #[test]
    fn guess_content_type_unknown_extension() {
        assert_eq!(
            guess_content_type("/foo/bar.xyz"),
            "application/octet-stream"
        );
    }

    #[test]
    fn sandbox_on() {
        let (reg, mut vfs) = setup();
        let __out = exec(&reg, &mut vfs, "sandbox on").unwrap();
        assert!(
            matches!(&__out, CommandOutput::Signal(_)),
            "expected CommandOutput::Signal(CommandSignal::BrowserSandbox), got {__out:?}"
        );
        let CommandOutput::Signal(CommandSignal::BrowserSandbox { enable }) = __out else {
            unreachable!()
        };
        assert!(enable);
    }

    #[test]
    fn sandbox_off() {
        let (reg, mut vfs) = setup();
        let __out = exec(&reg, &mut vfs, "sandbox off").unwrap();
        assert!(
            matches!(&__out, CommandOutput::Signal(_)),
            "expected CommandOutput::Signal(CommandSignal::BrowserSandbox), got {__out:?}"
        );
        let CommandOutput::Signal(CommandSignal::BrowserSandbox { enable }) = __out else {
            unreachable!()
        };
        assert!(!enable);
    }
}
