use super::*;
use std::io::{Read, Write};

/// A tiny site: maps request lines to responses and echoes POST bodies.
fn site() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || for s in l.incoming() {
        let mut s = s.unwrap();
        std::thread::spawn(move || {
            let mut req = String::new();
            let mut buf = [0; 8192];
            loop {
                let n = s.read(&mut buf).unwrap_or(0);
                req.push_str(&String::from_utf8_lossy(&buf[..n]));
                let Some((head, body)) = req.split_once("\r\n\r\n") else { if n == 0 { return; } continue };
                let len = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
                if body.len() >= len || n == 0 { break; }
            }
            let path = req.split(' ').nth(1).unwrap_or("/").to_string();
            let body = req.split_once("\r\n\r\n").map_or("", |b| b.1).to_string();
            let (ty, out) = match path.split('?').next().unwrap() {
                "/" => ("text/html", "<!DOCTYPE html><title>Home</title><link rel=stylesheet href=s.css><script>order='a'</script><script defer src=d.js></script><script src=e.js></script><script>order+='c'</script>\
                    <a id=l href=two#x>two</a><form action=/echo method=post><input name=q value=1><button name=b value=2>Go</button></form><form id=g action=/get><input id=t name=q></form>".into()),
                "/s.css" => ("text/css", "#l{display:block;height:40px}".into()),
                "/e.js" => ("text/javascript", "order+='b'".into()),
                "/d.js" => ("text/javascript", "order+='d'; addEventListener('load', () => order+='L'); document.addEventListener('DOMContentLoaded', () => order+='D')".into()),
                "/two" => ("text/html", "<!DOCTYPE html><title>Two</title><div style='height:3000px'></div><p id=x>here</p><div style='height:3000px'></div>".into()),
                "/api" => ("application/json", "{\"n\":42}".into()),
                "/mod" => ("text/html", "<!DOCTYPE html><title>Mod</title><script type=importmap>{\"imports\":{\"lib\":\"/m/lib.js\"}}</script><script>o='1'</script><script type=module src=/m/a.js></script>\
                    <script type=module>import {x} from 'lib'; o += 'i' + x; import('/m/late.js').then(m => o += m.default)</script><script nomodule>o += 'NO'</script><script>o += '2'</script><script type=module src=/m/broken.js onerror=\"o += 'E'\"></script><script type=module src=/m/text></script>".into()),
                "/m/a.js" => ("text/javascript", "import {x} from './lib.js'; import './cycle.js'; o += 'a' + x; export const a = 1".into()),
                "/m/lib.js" => ("text/javascript", "export const x = 5; o += 'L'".into()),
                "/m/cycle.js" => ("text/javascript", "import {a} from './a.js'; export const f = () => a".into()),
                "/m/late.js" => ("application/javascript", "import 'lib'; export default 'Z'".into()),
                "/m/broken.js" => ("text/javascript", "import './nope.js'; o += 'never'".into()),
                "/m/nope.js" => ("text/html", "<p>not a script".into()),
                "/m/text" => ("text/plain", "o += 'wrong type'".into()),
                "/echo" => ("text/html", format!("<title>Echo</title><pre id=r>{body}</pre>")),
                "/get" => ("text/html", format!("<title>Get</title><pre id=r>{path}</pre>")),
                _ => ("text/html", "<title>?</title>".into()),
            };
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: {ty}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}", out.len());
        });
    });
    base
}

fn with_tab(f: impl FnOnce(&mut Tab, &str) + Send + 'static) {
    std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
        let base = site();
        let mut t = Tab::new(Shared::new(Arc::new(|| {}), Box::new(|_| Some("<title>Internal</title>".into()))), (800.0, 600.0));
        t.open(Url::parse(&base).unwrap());
        settle(&mut t);
        f(&mut t, &base);
    }).unwrap().join().unwrap();
}
fn settle(t: &mut Tab) {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        t.update();
        if t.settled() { break; }
        assert!(Instant::now() < end, "page did not settle");
        std::thread::sleep(Duration::from_millis(2));
    }
    t.update();
}
fn click(t: &mut Tab, sel: &str) {
    let n = { let f = t.frame.borrow(); let s = blink::css::selector::parse_list(&blink::css::token::tokenize(sel)).unwrap(); f.doc.descendants(ROOT).into_iter().find(|n| s[0].matches(&f.doc, *n, &f.state)).unwrap() };
    let r = t.frame.borrow().rect_of(n).unwrap();
    let (x, y) = (r.x + 3.0, r.y + r.h / 2.0 - t.scroll);
    t.mouse_move(x, y);
    t.mouse_down(x, y);
    t.mouse_up(x, y, false);
}

#[test] fn scripts_run_in_order_and_css_applies() {
    with_tab(|t, _| {
        assert_eq!((t.title().as_str(), t.eval("order").as_str()), ("Home", "abcdDL"));
        assert_eq!(t.eval("document.getElementById('l').offsetHeight"), "40");
    });
}
#[test] fn modules_load_their_graph_and_run_in_order() {
    with_tab(|t, base| {
        t.open(Url::parse(&format!("{base}/mod")).unwrap());
        settle(t);
        for _ in 0..500 { t.update(); if t.eval("o").contains('Z') { break; } std::thread::sleep(Duration::from_millis(2)); }
        assert_eq!(t.eval("o"), "12La5i5EZ", "{:?}", t.take_events());
    });
}
#[test] fn links_fragments_and_history() {
    with_tab(|t, base| {
        click(t, "#l");
        settle(t);
        assert_eq!((t.title().as_str(), t.url().as_str()), ("Two", format!("{base}/two#x").as_str()));
        assert!(t.scroll > 2500.0, "{}", t.scroll);
        t.go(-1);
        settle(t);
        assert_eq!((t.title().as_str(), t.can_go(1), t.can_go(-1)), ("Home", true, false));
        t.go(1);
        settle(t);
        assert!(t.title() == "Two" && t.scroll > 2500.0);
    });
}
#[test] fn forms() {
    with_tab(|t, base| {
        click(t, "button");
        settle(t);
        assert_eq!(t.eval("document.getElementById('r').textContent"), "q=1&b=2");
        t.go(-1);
        settle(t);
        click(t, "#t");
        for k in [Key::Text("a b".into()), Key::Left, Key::Backspace, Key::Text("&".into())] { t.key(k); }
        assert_eq!(t.focused_value().as_deref(), Some("a&b"));
        t.key(Key::Enter);
        settle(t);
        assert_eq!(t.url().as_str(), format!("{base}/get?q=a%26b"));
    });
}
#[test] fn fetch_and_prevented_clicks() {
    with_tab(|t, _| {
        t.eval("fetch('/api').then(r => r.json()).then(j => document.title = j.n); document.getElementById('l').onclick = () => false");
        for _ in 0..500 { t.update(); if t.title() == "42" { break; } std::thread::sleep(Duration::from_millis(2)); }
        assert_eq!(t.title(), "42");
        click(t, "#l");
        settle(t);
        assert_eq!(t.title(), "42");
    });
}
#[test] fn pages_cannot_open_privileged_addresses() {
    with_tab(|t, _| {
        for u in ["rustium://history", "data:text/html,x", "file:///C:/Windows/win.ini"] {
            t.eval(&format!("location.href = '{u}'"));
            settle(t);
            assert_ne!(t.title(), "Internal");
            assert!(t.frame.borrow().doc.text(ROOT).to_lowercase().find("[fonts]").is_none());
        }
        t.open(Url::parse("rustium://history").unwrap());
        settle(t);
        assert_eq!(t.title(), "Internal");
    });
}
#[test] fn failed_loads_show_an_error_page() {
    with_tab(|t, _| {
        t.open(Url::parse("http://127.0.0.1:1/").unwrap());
        settle(t);
        assert_eq!(t.title(), "Page not loaded");
    });
}
