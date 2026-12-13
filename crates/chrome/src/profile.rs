//! Bookmarks and history on disk, address parsing, and the `rustium:` pages.
use content::pages::{escape, STYLE};
use std::path::PathBuf;
use url::Url;

#[derive(Clone, Debug, PartialEq)]
pub struct Item { pub url: String, pub title: String }

/// Lists are stored oldest first, one `url<TAB>title` per line.
#[derive(Default)]
pub struct Profile { dir: Option<PathBuf>, pub bookmarks: Vec<Item>, pub history: Vec<Item> }

const MAX_HISTORY: usize = 5000;

fn read(p: PathBuf) -> Vec<Item> {
    std::fs::read_to_string(p).unwrap_or_default().lines().filter_map(|l| l.split_once('\t')).map(|(u, t)| Item { url: u.into(), title: t.into() }).collect()
}

impl Profile {
    pub fn load() -> Self {
        let dir = std::env::var_os("RUSTIUM_PROFILE").map(PathBuf::from).or_else(|| std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Rustium")))
            .or_else(|| std::env::var_os("HOME").map(|d| PathBuf::from(d).join(".rustium")));
        let Some(d) = dir else { return Profile::default() };
        Profile { bookmarks: read(d.join("bookmarks.tsv")), history: read(d.join("history.tsv")), dir: Some(d) }
    }
    fn save(&self, name: &str, items: &[Item]) {
        let Some(d) = &self.dir else { return };
        let text: String = items.iter().map(|i| format!("{}\t{}\n", i.url, i.title.replace(['\t', '\n', '\r'], " "))).collect();
        // Write to a temporary file first so a crash cannot truncate the list.
        let tmp = d.join(format!("{name}.tmp"));
        let r = std::fs::create_dir_all(d).and_then(|_| std::fs::write(&tmp, text)).and_then(|_| std::fs::rename(&tmp, d.join(name)));
        if let Err(e) = r { eprintln!("could not save {name}: {e}"); }
    }
    pub fn visit(&mut self, url: &Url, title: &str) {
        if !matches!(url.scheme(), "http" | "https" | "file") { return; }
        self.history.retain(|h| h.url != url.as_str());
        self.history.push(Item { url: url.to_string(), title: title.into() });
        let extra = self.history.len().saturating_sub(MAX_HISTORY);
        self.history.drain(..extra);
        self.save("history.tsv", &self.history);
    }
    pub fn is_bookmarked(&self, u: &Url) -> bool { self.bookmarks.iter().any(|b| b.url == u.as_str()) }
    pub fn toggle_bookmark(&mut self, u: &Url, title: &str) {
        if !matches!(u.scheme(), "http" | "https" | "file") { return; }
        if self.is_bookmarked(u) { self.bookmarks.retain(|b| b.url != u.as_str()); } else { self.bookmarks.push(Item { url: u.to_string(), title: title.into() }); }
        self.save("bookmarks.tsv", &self.bookmarks);
    }
    /// Most recent history entry whose address starts with what was typed.
    pub fn suggest(&self, typed: &str) -> Option<String> {
        let t = typed.trim();
        if t.len() < 2 { return None; }
        self.history.iter().rev().chain(&self.bookmarks).find_map(|h| { let d = display(&h.url); (d.starts_with(t) && d.len() > t.len()).then_some(d) })
    }

    /// The HTML of a `rustium:` page.
    pub fn page(&self, u: &Url) -> Option<String> {
        let row = |i: &Item| format!("<li><a href=\"{}\">{}</a> <span class=dim>{}</span></li>", escape(&i.url), escape(if i.title.is_empty() { &i.url } else { &i.title }), escape(&short(&i.url)));
        let list = |items: Vec<String>, none: &str| if items.is_empty() { format!("<p class=dim>{none}</p>") } else { format!("<ul>{}</ul>", items.concat()) };
        let (title, body) = match u.host_str().unwrap_or("") {
            "newtab" => {
                let tiles: String = self.bookmarks.iter().rev().take(8).map(|b| {
                    let c = b.title.chars().find(|c| c.is_alphanumeric()).unwrap_or('\u{2022}').to_uppercase().to_string();
                    format!("<a class=tile href=\"{}\"><b>{}</b><span>{}</span></a>", escape(&b.url), escape(&c), escape(&b.title))
                }).collect();
                let recent = list(self.history.iter().rev().take(6).map(row).collect(), "Pages you visit will show up here.");
                let marks = if tiles.is_empty() { "<p class=dim>Press Ctrl+D on any page to pin it here.</p>".to_string() } else { format!("<div class=tiles>{tiles}</div>") };
                ("New tab", format!("<h1 class=logo>Rustium</h1><form action=\"https://html.duckduckgo.com/html/\"><input name=q autofocus placeholder=\"Search the web\"><button>Search</button></form><h2>Bookmarks</h2>{marks}<h2>Recent</h2>{recent}"))
            }
            "history" => ("History", format!("<h1>History</h1>{}", list(self.history.iter().rev().take(500).map(row).collect(), "Nothing here yet."))),
            "bookmarks" => ("Bookmarks", format!("<h1>Bookmarks</h1>{}", list(self.bookmarks.iter().map(row).collect(), "Press Ctrl+D on any page to add it."))),
            "version" => ("About", format!("<h1>Rustium {}</h1><p>An experimental browser with its own engine, written in Rust.</p><p class=dim>There is no sandbox: do not use Rustium for banking or other sensitive accounts.</p>", env!("CARGO_PKG_VERSION"))),
            _ => return None,
        };
        Some(format!("<!DOCTYPE html><meta charset=utf-8><title>{title}</title><style>{STYLE}{PAGE}</style><main>{body}</main>"))
    }
}

const PAGE: &str = "h2{font-size:14px;margin:36px 0 12px;color:#7d6f66;font-weight:600}.logo{font-size:44px;color:#a8431a;letter-spacing:-1px}form{display:flex;gap:8px}\
input{flex:1;font-size:16px;padding:11px 16px;border:1px solid #d9cdc2;border-radius:10px;background:#fff;font-family:inherit}button{font-size:15px;padding:0 20px;border:0;border-radius:10px;background:#a8431a;color:#fff;font-family:inherit;cursor:pointer}\
button:hover{background:#8d3614}ul{list-style:none;margin:0;padding:0}li{padding:7px 0;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}li .dim{font-size:13px;margin-left:8px}\
.tiles{display:grid;grid-template-columns:repeat(4,1fr);gap:12px}.tile{background:#fff;border:1px solid #e8ded5;border-radius:12px;padding:16px 12px;text-align:center;color:#2b2320}.tile:hover{border-color:#a8431a;text-decoration:none}\
.tile b{display:block;width:36px;height:36px;line-height:36px;margin:0 auto 8px;border-radius:18px;background:#f3e2d8;color:#a8431a}.tile span{display:block;font-size:13px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}";

fn short(u: &str) -> String { Url::parse(u).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default() }

/// The address as shown in the address bar.
pub fn display(u: &str) -> String {
    if u == "rustium://newtab" || u == "about:blank" { return String::new(); }
    // Plain http keeps its prefix so insecure pages stand out.
    let s = u.strip_prefix("https://").unwrap_or(u);
    let root = s.find('/').is_some_and(|i| i + 1 == s.len() && u.starts_with("http"));
    if root && !s.contains("://") { s.trim_end_matches('/').to_string() } else { s.to_string() }
}

/// Turns typed text into an address, or a web search when it does not look like one.
pub fn parse_address(s: &str) -> Option<Url> {
    let s = s.trim();
    if s.is_empty() { return None; }
    let b = s.as_bytes();
    if b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/') { return Url::from_file_path(s).ok(); }
    if let Ok(u) = Url::parse(s) { if matches!(u.scheme(), "http" | "https" | "file" | "data" | "rustium" | "about") { return Some(u); } }
    let host = s.split(['/', '?', '#']).next().unwrap_or("");
    let name = host.rsplit_once(':').filter(|(_, p)| p.parse::<u16>().is_ok()).map_or(host, |h| h.0);
    let local = name == "localhost" || name.parse::<std::net::Ipv4Addr>().is_ok();
    let dotted = name.contains('.') && !name.ends_with('.') && !name.starts_with('.') && name.rsplit('.').next().is_some_and(|t| t.chars().all(|c| c.is_alphabetic()) && t.len() > 1);
    if !s.contains(' ') && (local || dotted) { if let Ok(u) = Url::parse(&format!("{}://{s}", if local { "http" } else { "https" })) { return Some(u); } }
    Url::parse_with_params("https://html.duckduckgo.com/html/", [("q", s)]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn a(s: &str) -> String { parse_address(s).unwrap().to_string() }

    #[test] fn addresses() {
        assert_eq!(a("example.com"), "https://example.com/");
        assert_eq!(a("localhost:3000/x"), "http://localhost:3000/x");
        assert_eq!(a("http://a.b"), "http://a.b/");
        assert_eq!(a("C:\\a b\\c.html"), "file:///C:/a%20b/c.html");
        for q in ["rust lang", "what is 1.5", "hello", "example.com is down", "3.14", "e.g."] { assert!(a(q).starts_with("https://html.duckduckgo.com/html/?q="), "{q}"); }
        assert_eq!(parse_address("  "), None);
    }
    #[test] fn displayed_addresses() {
        assert_eq!((display("https://a.com/").as_str(), display("http://a.com/x").as_str(), display("https://a.com/x/").as_str()), ("a.com", "http://a.com/x", "a.com/x/"));
    }
    #[test] fn lists_survive_a_restart_and_escape_html() {
        let d = std::env::temp_dir().join(format!("rustium-test-{}", std::process::id()));
        let mut p = Profile { dir: Some(d.clone()), ..Default::default() };
        let u = Url::parse("https://x.com/").unwrap();
        p.toggle_bookmark(&u, "<script>\tx");
        p.visit(&u, "X");
        p.visit(&u, "Y");
        assert_eq!(read(d.join("bookmarks.tsv")), vec![Item { url: "https://x.com/".into(), title: "<script> x".into() }]);
        assert_eq!(read(d.join("history.tsv")).len(), 1);
        assert!(!p.page(&Url::parse("rustium://bookmarks").unwrap()).unwrap().contains("<script>"));
        p.toggle_bookmark(&u, "");
        assert!(p.bookmarks.is_empty());
        std::fs::remove_dir_all(d).unwrap();
    }
}
