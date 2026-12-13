//! An in-memory cookie jar. Cookies are forgotten when the browser closes.
use std::time::{Duration, SystemTime};
use url::Url;

#[derive(Clone, Debug)]
struct Cookie { name: String, value: String, domain: String, host_only: bool, path: String, secure: bool, http_only: bool, expires: Option<SystemTime> }

#[derive(Default)]
pub struct Jar { all: Vec<Cookie> }

const MAX_COOKIES: usize = 3000;

fn domain_match(host: &str, domain: &str) -> bool { host == domain || (host.ends_with(domain) && host[..host.len() - domain.len()].ends_with('.') && host.parse::<std::net::IpAddr>().is_err()) }
fn path_match(path: &str, p: &str) -> bool { path == p || (path.starts_with(p) && (p.ends_with('/') || path[p.len()..].starts_with('/'))) }
fn is_secure(u: &Url) -> bool { u.scheme() == "https" || matches!(u.host_str(), Some("localhost" | "127.0.0.1")) }

/// Parses the HTTP date form `Wed, 21 Oct 2030 07:28:00 GMT`, with spaces or dashes.
fn parse_date(s: &str) -> Option<SystemTime> {
    let p: Vec<&str> = s.split([' ', '-', ',']).filter(|s| !s.is_empty()).collect();
    let i = p.iter().position(|x| x.parse::<u64>().is_ok())?;
    let day: i64 = p[i].parse().ok()?;
    let low = p.get(i + 1)?.to_ascii_lowercase();
    let month = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"].iter().position(|m| low.starts_with(m))? as i64 + 1;
    let mut year: i64 = p.get(i + 2)?.parse().ok()?;
    if year < 70 { year += 2000 } else if year < 100 { year += 1900 }
    let t: Vec<i64> = p.get(i + 3)?.split(':').map(|x| x.parse().unwrap_or(0)).collect();
    // Days since 1970 in the proleptic Gregorian calendar.
    let (y, m) = if month <= 2 { (year - 1, month + 9) } else { (year, month - 3) };
    let days = 365 * y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (153 * m + 2) / 5 + day - 1 - 719_468;
    let secs = days * 86_400 + t.first()? * 3600 + t.get(1)? * 60 + t.get(2).unwrap_or(&0);
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(secs.max(0) as u64))
}

impl Jar {
    /// Stores a `Set-Cookie` value. `http` is false when a script sets it.
    pub fn set(&mut self, url: &Url, line: &str, http: bool) {
        let Some(host) = url.host_str() else { return };
        let host = host.to_ascii_lowercase();
        let mut parts = line.split(';');
        let Some((name, value)) = parts.next().and_then(|p| p.split_once('=')) else { return };
        let path = url.path();
        let default_path = match path.rfind('/') { Some(0) | None => "/".to_string(), Some(i) => path[..i].to_string() };
        let mut c = Cookie { name: name.trim().into(), value: value.trim().into(), domain: host.clone(), host_only: true, path: default_path, secure: false, http_only: false, expires: None };
        if c.name.len() + c.value.len() > 4096 || line.chars().any(|c| c.is_control() && c != '\t') { return; }
        let mut max_age = None;
        for a in parts {
            let (k, v) = a.split_once('=').unwrap_or((a, ""));
            let v = v.trim();
            match k.trim().to_ascii_lowercase().as_str() {
                "domain" => {
                    let d = v.trim_start_matches('.').to_ascii_lowercase();
                    if d.is_empty() || d == host { c.host_only = d.is_empty(); continue; }
                    // Reject other sites' domains and shared suffixes such as "co.uk".
                    if !domain_match(&host, &d) || psl::domain_str(&d).is_none() { return; }
                    c.domain = d;
                    c.host_only = false;
                }
                "path" if v.starts_with('/') => c.path = v.into(),
                "secure" => c.secure = true,
                "httponly" => c.http_only = true,
                "expires" => c.expires = parse_date(v),
                "max-age" => max_age = v.parse::<i64>().ok(),
                _ => {}
            }
        }
        if let Some(a) = max_age { c.expires = if a <= 0 { Some(SystemTime::UNIX_EPOCH) } else { SystemTime::now().checked_add(Duration::from_secs(a as u64)) }; }
        if (c.secure && !is_secure(url)) || (c.http_only && !http) { return; }
        if c.name.starts_with("__Secure-") && !c.secure { return; }
        if c.name.starts_with("__Host-") && !(c.secure && c.host_only && c.path == "/") { return; }
        let same = |o: &Cookie| o.name == c.name && o.domain == c.domain && o.path == c.path;
        if !http && self.all.iter().any(|o| same(o) && o.http_only) { return; }
        self.all.retain(|o| !same(o));
        if c.expires.is_none_or(|e| e > SystemTime::now()) { self.all.push(c); }
        if self.all.len() > MAX_COOKIES { self.all.remove(0); }
    }

    fn matching(&self, url: &Url) -> Vec<&Cookie> {
        let host = url.host_str().unwrap_or("").to_ascii_lowercase();
        let now = SystemTime::now();
        let mut v: Vec<&Cookie> = self.all.iter().filter(|c| {
            (if c.host_only { host == c.domain } else { domain_match(&host, &c.domain) }) && path_match(url.path(), &c.path) && (!c.secure || is_secure(url)) && c.expires.is_none_or(|e| e > now)
        }).collect();
        v.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        v
    }
    fn join(v: Vec<&Cookie>) -> String { v.iter().map(|c| format!("{}={}", c.name, c.value)).collect::<Vec<_>>().join("; ") }
    pub fn header(&self, url: &Url) -> String { Self::join(self.matching(url)) }
    /// What `document.cookie` returns: everything except HttpOnly cookies.
    pub fn for_script(&self, url: &Url) -> String { Self::join(self.matching(url).into_iter().filter(|c| !c.http_only).collect()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn u(s: &str) -> Url { Url::parse(s).unwrap() }

    #[test] fn scoping() {
        let mut j = Jar::default();
        let a = u("https://www.example.co.uk/dir/page");
        j.set(&a, "a=1", true);
        j.set(&a, "b=2; Domain=example.co.uk; Path=/", true);
        j.set(&a, "c=3; Domain=co.uk", true);
        j.set(&a, "d=4; Domain=other.com", true);
        j.set(&a, "e=5; Path=/; HttpOnly; Secure", true);
        assert_eq!(j.header(&a), "a=1; b=2; e=5");
        assert_eq!(j.header(&u("http://example.co.uk/")), "b=2");
        assert_eq!(j.header(&u("https://notexample.co.uk/")), "");
        assert_eq!(j.for_script(&u("https://www.example.co.uk/")), "b=2");
        j.set(&a, "e=hacked; Path=/", false);
        assert!(j.header(&a).contains("e=5"));
    }
    #[test] fn expiry() {
        let mut j = Jar::default();
        let a = u("http://x.com/");
        j.set(&a, "a=1; Max-Age=100", true);
        j.set(&a, "a=; Expires=Thu, 01 Jan 1970 00:00:00 GMT", true);
        assert_eq!(j.header(&a), "");
        assert_eq!(parse_date("Wed, 21 Oct 2015 07:28:00 GMT").unwrap().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs(), 1_445_412_480);
    }
}
