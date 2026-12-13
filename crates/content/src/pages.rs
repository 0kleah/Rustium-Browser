//! Pages the browser generates itself.
use url::Url;

pub fn escape(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;") }

/// Styles shared by Rustium's own pages.
pub const STYLE: &str = "body{font-family:'Segoe UI',system-ui;margin:0;background:#f7f3ee;color:#2b2320}main{max-width:720px;margin:0 auto;padding:64px 24px}\
h1{font-size:30px;font-weight:600;margin:0 0 16px}a{color:#a8431a;text-decoration:none}a:hover{text-decoration:underline}p{line-height:1.5}.dim{color:#7d6f66}";

pub fn error(url: &Url, why: &str) -> String {
    format!("<!DOCTYPE html><meta charset=utf-8><title>Page not loaded</title><style>{STYLE}</style><main><h1>This page did not load</h1><p>{}</p><p class=dim style='word-break:break-all'>{}</p></main>", escape(why), escape(url.as_str()))
}
pub fn image(url: &Url) -> String {
    let name = url.path_segments().and_then(|mut s| s.next_back()).unwrap_or("Image");
    format!("<!DOCTYPE html><title>{}</title><style>html{{background:#262220;height:100%}}body{{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center}}img{{max-width:100%}}</style><img src=\"{}\">", escape(name), escape(url.as_str()))
}
pub fn text(url: &Url, t: &str) -> String {
    let name = url.path_segments().and_then(|mut s| s.next_back()).unwrap_or("Text");
    format!("<!DOCTYPE html><title>{}</title><pre style='white-space:pre-wrap;word-break:break-word'>\n{}</pre>", escape(name), escape(t))
}
