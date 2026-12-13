//! Networking: HTTP(S), `file:` and `data:` loads, redirects, cookies, CORS and charset decoding.
pub mod cookies;

use cookies::Jar;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use url::Url;

pub const USER_AGENT: &str = concat!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Rustium/", env!("CARGO_PKG_VERSION"));
const MAX_BODY: u64 = 64 << 20;
const MAX_REDIRECTS: usize = 20;
const CACHE_LIMIT: usize = 64 << 20;

/// Why a load happens; this decides which security rules apply.
#[derive(Clone, Debug, PartialEq)]
pub enum Purpose {
    /// The user typed an address, opened a bookmark or went back.
    TopLevel,
    /// A page navigated the tab through a link, form or script.
    FromPage(Url),
    /// An image, stylesheet or script of the given page.
    Subresource(Url),
    /// `fetch()` or XMLHttpRequest by the given page.
    Fetch(Url),
}

#[derive(Clone, Debug)]
pub struct Request { pub method: String, pub url: Url, pub headers: Vec<(String, String)>, pub body: Option<Vec<u8>>, pub purpose: Purpose }

impl Request {
    pub fn get(url: Url, purpose: Purpose) -> Self { Request { method: "GET".into(), url, headers: vec![], body: None, purpose } }
}

#[derive(Clone, Debug)]
pub struct Response { pub url: Url, pub status: u16, pub headers: Vec<(String, String)>, pub body: Vec<u8> }

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> { self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()) }
    pub fn mime(&self) -> String { self.header("content-type").unwrap_or("").split(';').next().unwrap_or("").trim().to_ascii_lowercase() }
    pub fn ok(&self) -> bool { (200..300).contains(&self.status) }
    pub fn text(&self) -> String { decode(&self.body, self.header("content-type")) }
}

pub struct Client { agent: ureq::Agent, pub jar: Mutex<Jar>, cache: Mutex<HashMap<String, (Instant, Response)>>, archive: Option<std::path::PathBuf> }

impl Default for Client { fn default() -> Self { Self::new() } }

fn origin(u: &Url) -> String { u.origin().ascii_serialization() }
/// The registrable domain, e.g. `example.co.uk`.
pub fn site(u: &Url) -> String {
    let h = u.host_str().unwrap_or("");
    psl::domain_str(h).unwrap_or(h).to_string()
}

impl Client {
    pub fn new() -> Self {
        let agent = ureq::Agent::config_builder().max_redirects(0).max_redirects_will_error(false).http_status_as_error(false).user_agent(USER_AGENT).allow_non_standard_methods(true)
            .timeout_connect(Some(Duration::from_secs(15))).timeout_global(Some(Duration::from_secs(60))).build().new_agent();
        Client { agent, jar: Default::default(), cache: Default::default(), archive: None }
    }

    /// Replays responses saved in `dir`, saving any that are missing. For repeatable tests and benchmarks.
    pub fn with_archive(dir: &str) -> Self { let _ = std::fs::create_dir_all(dir); Client { archive: Some(dir.into()), ..Self::new() } }

    pub fn load(&self, req: Request) -> Result<Response, String> {
        let Some(dir) = self.archive.as_ref().filter(|_| matches!(req.url.scheme(), "http" | "https")) else { return self.fetch(req) };
        use std::hash::{Hash, Hasher};
        let mut h = std::hash::DefaultHasher::new();
        (&req.method, strip_fragment(&req.url).as_str(), &req.body).hash(&mut h);
        let path = dir.join(format!("{:016x}", h.finish()));
        // Layout: final address, status, headers, a blank line, then the body.
        if let Ok(b) = std::fs::read(&path) {
            if let Some(end) = b.windows(2).position(|w| w == b"\n\n") {
                let head = String::from_utf8_lossy(&b[..end]).into_owned();
                let mut l = head.lines();
                let (url, status) = (l.next().and_then(|u| Url::parse(u).ok()), l.next().and_then(|s| s.parse().ok()));
                if let (Some(mut url), Some(status)) = (url, status) {
                    if url.fragment().is_none() { url.set_fragment(req.url.fragment()); }
                    return Ok(Response { url, status, headers: l.filter_map(|h| h.split_once(": ")).map(|(a, b)| (a.into(), b.into())).collect(), body: b[end + 2..].to_vec() });
                }
            }
        }
        let r = self.fetch(req)?;
        let mut out = format!("{}\n{}\n{}", r.url, r.status, r.headers.iter().map(|(a, b)| format!("{a}: {}\n", b.replace('\n', " "))).collect::<String>()).into_bytes();
        out.push(b'\n');
        out.extend(&r.body);
        let _ = std::fs::write(path, out);
        Ok(r)
    }

    fn fetch(&self, req: Request) -> Result<Response, String> {
        let initiator = match &req.purpose { Purpose::TopLevel => None, Purpose::FromPage(u) | Purpose::Subresource(u) | Purpose::Fetch(u) => Some(u.clone()) };
        match req.url.scheme() {
            "data" => return data_url(&req.url),
            "file" => {
                // Web pages must not be able to read or open local files.
                if initiator.is_some_and(|i| i.scheme() != "file") || matches!(req.purpose, Purpose::Fetch(_)) { return Err("Web pages cannot open local files.".into()); }
                return file_url(&req.url);
            }
            "http" | "https" => {}
            s => return Err(format!("Rustium cannot open {s}: addresses.")),
        }
        let cacheable = req.method == "GET" && matches!(req.purpose, Purpose::Subresource(_));
        if cacheable {
            if let Some((until, r)) = self.cache.lock().unwrap().get(req.url.as_str()) { if *until > Instant::now() { return Ok(r.clone()); } }
        }
        let key = req.url.to_string();
        let r = self.follow(req)?;
        if cacheable && r.ok() {
            let cc = r.header("cache-control").unwrap_or("").to_ascii_lowercase();
            let age = cc.split(',').find_map(|p| p.trim().strip_prefix("max-age=")?.parse::<u64>().ok()).unwrap_or(0);
            if age > 0 && !cc.contains("no-store") && !cc.contains("no-cache") {
                let mut c = self.cache.lock().unwrap();
                if c.values().map(|e| e.1.body.len()).sum::<usize>() > CACHE_LIMIT { c.clear(); }
                c.insert(key, (Instant::now() + Duration::from_secs(age.min(86_400)), r.clone()));
            }
        }
        Ok(r)
    }

    fn follow(&self, mut req: Request) -> Result<Response, String> {
        let mut crossed = false;
        for _ in 0..MAX_REDIRECTS {
            let cors = match &req.purpose { Purpose::Fetch(i) if crossed || origin(i) != origin(&req.url) => Some(if crossed && origin(i) == origin(&req.url) { "null".to_string() } else { origin(i) }), _ => None };
            if let Some(o) = &cors { crossed = true; if needs_preflight(&req) { self.preflight(&req, o)?; } }
            let r = self.once(&req, cors.as_deref())?;
            if let Some(o) = &cors { check_cors(&r, o)?; }
            let Some(loc) = (matches!(r.status, 301 | 302 | 303 | 307 | 308)).then(|| r.header("location")).flatten() else { return Ok(r) };
            let mut next = req.url.join(loc).map_err(|_| "The site redirected to an invalid address.".to_string())?;
            if !matches!(next.scheme(), "http" | "https") { return Err("The site redirected to an unsupported address.".into()); }
            if next.fragment().is_none() { next.set_fragment(req.url.fragment()); }
            if origin(&next) != origin(&req.url) { req.headers.retain(|(n, _)| !n.eq_ignore_ascii_case("authorization")); }
            if r.status == 303 || (matches!(r.status, 301 | 302) && req.method == "POST") {
                req.method = "GET".into();
                req.body = None;
                req.headers.retain(|(n, _)| !n.eq_ignore_ascii_case("content-type"));
            }
            req.url = next;
        }
        Err("The site redirected too many times.".into())
    }

    fn cookies_allowed(&self, req: &Request) -> bool {
        match &req.purpose { Purpose::TopLevel => true, Purpose::FromPage(i) => req.method == "GET" || site(i) == site(&req.url), Purpose::Subresource(i) | Purpose::Fetch(i) => site(i) == site(&req.url) }
    }

    fn once(&self, req: &Request, cors: Option<&str>) -> Result<Response, String> {
        let mut b = ureq::http::Request::builder().method(req.method.as_str()).uri(strip_fragment(&req.url).as_str());
        let has = |n: &str| req.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(n));
        for (n, v) in &req.headers { if !forbidden_header(n) { b = b.header(n, v); } }
        if !has("accept") { b = b.header("Accept", if matches!(req.purpose, Purpose::TopLevel | Purpose::FromPage(_)) { "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8" } else { "*/*" }); }
        if !has("accept-language") { b = b.header("Accept-Language", "en-US,en;q=0.9"); }
        let cookies = self.cookies_allowed(req);
        if cookies { let c = self.jar.lock().unwrap().header(&req.url); if !c.is_empty() { b = b.header("Cookie", c); } }
        match &req.purpose {
            Purpose::FromPage(i) | Purpose::Subresource(i) | Purpose::Fetch(i) if matches!(i.scheme(), "http" | "https") && !(i.scheme() == "https" && req.url.scheme() == "http") => {
                // Other sites only learn the origin, never the full address.
                let r = if origin(i) == origin(&req.url) { let mut r = strip_fragment(i); let _ = r.set_username(""); let _ = r.set_password(None); r.to_string() } else { format!("{}/", origin(i)) };
                b = b.header("Referer", r);
                if let Some(o) = cors { b = b.header("Origin", o); } else if req.method != "GET" { b = b.header("Origin", origin(i)); }
            }
            _ => if let Some(o) = cors { b = b.header("Origin", o); },
        }
        let hreq = b.body(req.body.clone().unwrap_or_default()).map_err(|e| e.to_string())?;
        let res = if req.body.is_none() { let (p, _) = hreq.into_parts(); self.agent.run(ureq::http::Request::from_parts(p, ())) } else { self.agent.run(hreq) };
        let res = res.map_err(|e| friendly(&e, &req.url))?;
        let status = res.status().as_u16();
        let headers: Vec<(String, String)> = res.headers().iter().map(|(n, v)| (n.to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned())).collect();
        if cookies { let mut j = self.jar.lock().unwrap(); for (_, v) in headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case("set-cookie")) { j.set(&req.url, v, true); } }
        let body = res.into_body().into_with_config().limit(MAX_BODY).read_to_vec().map_err(|e| friendly(&e, &req.url))?;
        Ok(Response { url: req.url.clone(), status, headers, body })
    }

    fn preflight(&self, req: &Request, o: &str) -> Result<(), String> {
        let names: Vec<String> = req.headers.iter().filter(|(n, v)| !simple_header(n, v)).map(|(n, _)| n.to_ascii_lowercase()).collect();
        let mut headers = vec![("Access-Control-Request-Method".to_string(), req.method.clone())];
        if !names.is_empty() { headers.push(("Access-Control-Request-Headers".into(), names.join(","))); }
        let r = self.once(&Request { method: "OPTIONS".into(), url: req.url.clone(), headers, body: None, purpose: req.purpose.clone() }, Some(o))?;
        check_cors(&r, o)?;
        let list = |h: &str| r.header(h).unwrap_or("").to_ascii_lowercase().split(',').map(|s| s.trim().to_string()).collect::<Vec<_>>();
        let (m, h) = (list("access-control-allow-methods"), list("access-control-allow-headers"));
        let method_ok = matches!(req.method.as_str(), "GET" | "HEAD" | "POST") || m.contains(&"*".into()) || m.contains(&req.method.to_ascii_lowercase());
        let headers_ok = names.iter().all(|n| h.contains(n) || (h.contains(&"*".into()) && n != "authorization"));
        if r.ok() && method_ok && headers_ok { Ok(()) } else { Err("Blocked by CORS policy (preflight).".into()) }
    }
}

fn strip_fragment(u: &Url) -> Url { let mut u = u.clone(); u.set_fragment(None); u }

/// Headers page scripts may not set.
fn forbidden_header(n: &str) -> bool {
    let n = n.to_ascii_lowercase();
    matches!(n.as_str(), "cookie" | "host" | "origin" | "referer" | "content-length" | "connection" | "transfer-encoding" | "user-agent" | "accept-encoding" | "te" | "trailer" | "upgrade" | "via" | "expect" | "date" | "keep-alive")
        || n.starts_with("sec-") || n.starts_with("proxy-")
}
fn simple_header(n: &str, v: &str) -> bool {
    match n.to_ascii_lowercase().as_str() {
        "accept" | "accept-language" | "content-language" => true,
        "content-type" => matches!(v.split(';').next().unwrap_or("").trim().to_ascii_lowercase().as_str(), "text/plain" | "multipart/form-data" | "application/x-www-form-urlencoded"),
        _ => false,
    }
}
fn needs_preflight(r: &Request) -> bool { !matches!(r.method.as_str(), "GET" | "HEAD" | "POST") || r.headers.iter().any(|(n, v)| !simple_header(n, v)) }
fn check_cors(r: &Response, o: &str) -> Result<(), String> {
    match r.header("access-control-allow-origin").map(str::trim) { Some(a) if a == "*" || a == o => Ok(()), _ => Err("Blocked by CORS policy.".into()) }
}

fn friendly(e: &ureq::Error, u: &Url) -> String {
    let host = u.host_str().unwrap_or("the site");
    match e {
        ureq::Error::HostNotFound => format!("{host} could not be found."),
        ureq::Error::ConnectionFailed => format!("{host} refused to connect."),
        ureq::Error::Timeout(_) => format!("{host} took too long to respond."),
        ureq::Error::BodyExceedsLimit(_) => "The file is too large.".into(),
        e => {
            let s = e.to_string();
            if s.contains("certificate") { format!("The connection to {host} is not private: its security certificate is not valid. ({s})") } else { format!("Could not load {host}: {s}") }
        }
    }
}

fn data_url(u: &Url) -> Result<Response, String> {
    use base64::Engine;
    let s = u.as_str().strip_prefix("data:").unwrap_or("");
    let (meta, data) = s.split_once(',').ok_or("Invalid data: address.")?;
    let bytes: Vec<u8> = percent_encoding::percent_decode_str(data).collect();
    let (meta, body) = match meta.strip_suffix(";base64") {
        Some(m) => {
            let clean: Vec<u8> = bytes.into_iter().filter(|b| !b.is_ascii_whitespace() && *b != b'=').collect();
            (m, base64::engine::general_purpose::STANDARD_NO_PAD.decode(clean).map_err(|_| "Invalid data: address.")?)
        }
        None => (meta, bytes),
    };
    let mime = if meta.is_empty() { "text/plain;charset=US-ASCII" } else { meta };
    Ok(Response { url: u.clone(), status: 200, headers: vec![("content-type".into(), mime.into())], body })
}

fn file_url(u: &Url) -> Result<Response, String> {
    // A host here would be a network share, which could leak Windows credentials.
    if u.host_str().is_some_and(|h| !h.is_empty() && h != "localhost") { return Err("Network file addresses are not supported.".into()); }
    let p = u.to_file_path().map_err(|_| "Invalid file address.".to_string())?;
    let mime = match p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "html" | "htm" | "xhtml" => "text/html", "css" => "text/css", "js" | "mjs" => "text/javascript", "svg" => "image/svg+xml", "png" => "image/png", "jpg" | "jpeg" => "image/jpeg", "gif" => "image/gif", "webp" => "image/webp", "ico" => "image/x-icon", "bmp" => "image/bmp",
        _ => "text/plain",
    };
    if p.metadata().is_ok_and(|m| m.len() > MAX_BODY) { return Err("The file is too large.".into()); }
    let body = std::fs::read(&p).map_err(|e| format!("Could not open {}: {e}", p.display()))?;
    Ok(Response { url: u.clone(), status: 200, headers: vec![("content-type".into(), mime.into())], body })
}

/// Decodes text using, in order: a byte order mark, the HTTP charset, a `<meta>` tag, then UTF-8 or Windows-1252.
pub fn decode(b: &[u8], content_type: Option<&str>) -> String {
    use encoding_rs::{Encoding, UTF_8, WINDOWS_1252};
    let label = |s: &str| {
        let low = s.to_ascii_lowercase();
        let v = low.split("charset=").nth(1)?.trim_start_matches(['"', '\'', ' ']);
        Encoding::for_label(v.split(['"', '\'', ';', ' ', '>', '/']).next()?.as_bytes())
    };
    let enc = Encoding::for_bom(b).map(|e| e.0).or_else(|| label(content_type?)).or_else(|| label(&String::from_utf8_lossy(&b[..b.len().min(2048)])))
        .unwrap_or_else(|| if std::str::from_utf8(b).is_ok() { UTF_8 } else { WINDOWS_1252 });
    enc.decode(b).0.into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn u(s: &str) -> Url { Url::parse(s).unwrap() }

    /// Serves canned responses, one per connection, and returns the requests it saw.
    fn serve(replies: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let h = std::thread::spawn(move || replies.into_iter().map(|r| {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = vec![0; 65536];
            let n = s.read(&mut buf).unwrap();
            s.write_all(r.as_bytes()).unwrap();
            String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase()
        }).collect());
        (base, h)
    }
    fn reply(status: &str, headers: &str, body: &str) -> String { format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}", body.len()) }

    #[test] fn redirects_keep_cookies() {
        let (base, h) = serve(vec![reply("302 Found", "Location: /b\r\nSet-Cookie: s=1; Path=/\r\n", ""), reply("200 OK", "", "hi")]);
        let r = Client::new().load(Request::get(u(&format!("{base}/a#f")), Purpose::TopLevel)).unwrap();
        assert_eq!((r.text().as_str(), r.url.path(), r.url.fragment()), ("hi", "/b", Some("f")));
        assert!(h.join().unwrap()[1].contains("cookie: s=1"));
    }
    #[test] fn cors_is_enforced() {
        let page = u("https://other.example/");
        for (acao, ok) in [("", false), ("Access-Control-Allow-Origin: *\r\n", true), ("Access-Control-Allow-Origin: https://other.example\r\n", true), ("Access-Control-Allow-Origin: https://evil.example\r\n", false)] {
            let (base, h) = serve(vec![reply("200 OK", acao, "secret")]);
            assert_eq!(Client::new().load(Request::get(u(&base), Purpose::Fetch(page.clone()))).is_ok(), ok, "{acao}");
            assert!(h.join().unwrap()[0].contains("origin: https://other.example"));
        }
        let (base, h) = serve(vec![reply("200 OK", "", "")]);
        let mut r = Request::get(u(&base), Purpose::Fetch(page));
        r.method = "DELETE".into();
        assert!(Client::new().load(r).is_err());
        assert!(h.join().unwrap()[0].starts_with("options "));
    }
    #[test] fn web_pages_cannot_read_files() {
        let c = Client::new();
        let f = u("file:///C:/Windows/win.ini");
        for p in [Purpose::FromPage(u("https://a.example/")), Purpose::Subresource(u("https://a.example/")), Purpose::Fetch(u("file:///C:/x.html"))] { assert!(c.load(Request::get(f.clone(), p)).is_err()); }
        assert!(c.load(Request::get(u("file://server/share/x"), Purpose::TopLevel)).is_err());
    }
    #[test] fn data_urls() {
        let c = Client::new();
        let get = |s: &str| c.load(Request::get(u(s), Purpose::TopLevel)).unwrap();
        assert_eq!(get("data:text/html,%3Cb%3Ehi").text(), "<b>hi");
        assert_eq!(get("data:text/plain;base64,aGk=").body, b"hi");
    }
    #[test] fn charsets() {
        assert_eq!(decode(b"caf\xe9", None), "caf\u{e9}");
        assert_eq!(decode("caf\u{e9}".as_bytes(), None), "caf\u{e9}");
        assert_eq!(decode(b"\x82\xa0", Some("text/html; charset=Shift_JIS")), "\u{3042}");
        assert_eq!(decode(b"<meta charset=\"koi8-r\">\xc1", None).chars().last(), Some('\u{430}'));
    }
}
