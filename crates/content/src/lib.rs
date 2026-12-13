//! Tabs: navigation, resource loading, script scheduling, input handling and forms.
mod forms;
mod input;
mod modules;
pub mod pages;
mod pool;

pub use input::{Key, Popup};

use bindings::{prepare, Action, FetchResult, Runtime, Services};
use blink::dom::{NodeId, ROOT};
use blink::frame::{Frame, Resource};
use gfx::picture::Picture;
use net::{Client, Purpose, Request, Response};
use pool::Pool;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

/// State shared by all tabs.
pub struct Shared {
    client: Arc<Client>,
    pool: Pool,
    storage: RefCell<HashMap<(String, String), String>>,
    /// Wakes the UI thread when a load finishes.
    wake: Arc<dyn Fn() + Send + Sync>,
    /// Supplies the HTML of `rustium:` pages.
    internal: Box<dyn Fn(&Url) -> Option<String>>,
}

impl Shared {
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>, internal: Box<dyn Fn(&Url) -> Option<String>>) -> Rc<Self> { Self::with_client(Client::new(), wake, internal) }
    pub fn with_client(client: Client, wake: Arc<dyn Fn() + Send + Sync>, internal: Box<dyn Fn(&Url) -> Option<String>>) -> Rc<Self> {
        Rc::new(Shared { client: Arc::new(client), pool: Pool::new(12), storage: Default::default(), wake, internal })
    }
}

impl Services for Shared {
    fn cookies(&self, u: &Url) -> String { if matches!(u.scheme(), "http" | "https") { self.client.jar.lock().unwrap().for_script(u) } else { String::new() } }
    fn set_cookie(&self, u: &Url, v: &str) { if matches!(u.scheme(), "http" | "https") { self.client.jar.lock().unwrap().set(u, v, false); } }
    fn storage(&self, kind: &str, origin: &str) -> String { self.storage.borrow().get(&(kind.into(), origin.into())).cloned().unwrap_or_default() }
    fn set_storage(&self, kind: &str, origin: &str, json: String) { self.storage.borrow_mut().insert((kind.into(), origin.into()), json); }
    fn user_agent(&self) -> String { net::USER_AGENT.into() }
}

enum Msg {
    Document(Result<Response, String>),
    Style(String, Option<String>),
    Image(String, Option<Arc<Picture>>),
    /// A picture was decoded for display.
    Decoded,
    Font(String, Option<Arc<Vec<u8>>>),
    Script(NodeId, Option<String>),
    Fetch(f64, Result<Response, String>),
    Module(String, Result<(bindings::ModuleSource, Vec<String>), String>),
}

/// Things the browser window has to act on.
#[derive(Debug, Clone, PartialEq)]
pub enum Event { OpenTab(Url, Url), Alert(String), Committed, Console(String, String) }

#[derive(Clone)]
struct Entry { req: Request, title: String, scroll: f32 }

#[derive(Clone, Copy, PartialEq)]
enum Mode { Push, Replace, Traverse(usize) }

struct Script { node: NodeId, code: Option<Option<String>>, deferred: bool, module: Option<String> }

pub struct Tab {
    shared: Rc<Shared>,
    pub frame: Rc<RefCell<Frame>>,
    rt: Option<Runtime>,
    tx: Sender<(u64, Msg)>,
    rx: Receiver<(u64, Msg)>,
    /// Identifies the current page load; late results of earlier ones are dropped.
    page: u64,
    load: u64,
    pending: Option<(Request, Mode)>,
    entries: Vec<Entry>,
    index: usize,
    viewport: (f32, f32),
    pub scroll: f32,
    scripts: Vec<Script>,
    ran: HashSet<NodeId>,
    graph: modules::Graph,
    outstanding: usize,
    styles_left: usize,
    committed: Instant,
    started: Instant,
    /// Milliseconds from navigation to commit, first paint and the load event.
    pub timing: [u32; 3],
    content_loaded: bool,
    load_fired: bool,
    refresh: Option<(Instant, Url)>,
    restore: Option<f32>,
    /// When to tidy up memory after a page has loaded.
    tidy: Option<Instant>,
    next_timer: Option<Instant>,
    events: Vec<Event>,
    pub popup: Option<Popup>,
    input: input::InputState,
}

impl Tab {
    pub fn new(shared: Rc<Shared>, viewport: (f32, f32)) -> Self {
        let (tx, rx) = channel();
        let frame = Rc::new(RefCell::new(Frame::new("", Url::parse("about:blank").unwrap(), viewport)));
        Tab {
            shared, frame, rt: None, tx, rx, page: 0, load: 0, pending: None, entries: vec![], index: 0, viewport, scroll: 0.0, scripts: vec![], ran: HashSet::new(), graph: Default::default(), outstanding: 0, styles_left: 0,
            committed: Instant::now(), started: Instant::now(), timing: [0; 3], content_loaded: true, load_fired: true, refresh: None, restore: None, tidy: None, next_timer: None, events: vec![], popup: None, input: Default::default(),
        }
    }

    // ---- Navigation ----

    /// Opens an address the user chose.
    pub fn open(&mut self, url: Url) { self.navigate(Request::get(url, Purpose::TopLevel), Mode::Push); }
    /// Opens an address another page asked for.
    pub fn open_from(&mut self, url: Url, from: Url) { self.navigate(Request::get(url, Purpose::FromPage(from)), Mode::Push); }

    fn navigate(&mut self, req: Request, mode: Mode) {
        let from_web = matches!(&req.purpose, Purpose::FromPage(u) if u.scheme() != "rustium");
        // Pages may not open internal pages, and data: addresses would let them fake other sites.
        if from_web && matches!(req.url.scheme(), "rustium" | "data" | "javascript") { self.events.push(Event::Console("error".into(), format!("Blocked navigation to a {}: address", req.url.scheme()))); return; }
        self.load += 1;
        self.started = Instant::now();
        let load = self.load;
        self.refresh = None;
        if matches!(req.url.scheme(), "rustium" | "about") {
            let html = if req.url.scheme() == "about" { Some(String::new()) } else { (self.shared.internal)(&req.url) };
            let r = html.map(|h| Response { url: req.url.clone(), status: 200, headers: vec![("content-type".into(), "text/html; charset=utf-8".into())], body: h.into_bytes() }).ok_or_else(|| "There is no such Rustium page.".to_string());
            let _ = self.tx.send((load, Msg::Document(r)));
            (self.shared.wake)();
        } else { self.fetch(req.clone(), load, |r| Msg::Document(r)); }
        self.pending = Some((req, mode));
    }

    fn fetch(&self, req: Request, id: u64, f: impl FnOnce(Result<Response, String>) -> Msg + Send + 'static) {
        let (tx, client, wake) = (self.tx.clone(), self.shared.client.clone(), self.shared.wake.clone());
        self.shared.pool.run(Box::new(move || { let _ = tx.send((id, f(client.load(req)))); wake(); }));
    }

    pub fn url(&self) -> Url { self.frame.borrow().url.clone() }
    /// The address to show: the page being loaded, if the user asked for it.
    pub fn shown_url(&self) -> Url { match &self.pending { Some((r, _)) if r.purpose == Purpose::TopLevel => r.url.clone(), _ => self.url() } }
    pub fn title(&self) -> String {
        if let Some(t) = self.frame.borrow().title() { return t; }
        let u = self.shown_url();
        if u.scheme() == "about" { return "New tab".into(); }
        u.host_str().filter(|h| !h.is_empty()).map(str::to_string).unwrap_or_else(|| u.to_string())
    }
    pub fn loading(&self) -> bool { self.pending.is_some() || !self.load_fired }
    pub fn can_go(&self, d: i32) -> bool { self.index.checked_add_signed(d as isize).is_some_and(|i| i < self.entries.len()) }
    pub fn go(&mut self, d: i32) {
        if !self.can_go(d) { return; }
        let i = (self.index as i32 + d) as usize;
        self.save_scroll();
        let target = self.entries[i].clone();
        let cur = self.url();
        if strip(&target.req.url) == strip(&cur) && target.req.url != cur {
            self.index = i;
            self.frame.borrow_mut().url = target.req.url.clone();
            self.scroll_to(target.scroll);
            self.fire(None, "popstate", "{}");
            return;
        }
        // Going back must not repeat the page-supplied origin checks as a new navigation.
        self.navigate(target.req, Mode::Traverse(i));
    }
    pub fn reload(&mut self) { if let Some(e) = self.entries.get(self.index) { let r = Request { url: self.url(), ..e.req.clone() }; self.save_scroll(); self.navigate(r, Mode::Traverse(self.index)); } }
    pub fn stop(&mut self) { self.load += 1; self.pending = None; self.load_fired = true; }
    fn save_scroll(&mut self) { let (t, s) = (self.title(), self.scroll); if let Some(e) = self.entries.get_mut(self.index) { e.scroll = s; e.title = t; } }

    fn commit(&mut self, r: Result<Response, String>) {
        let Some((mut req, mode)) = self.pending.take() else { return };
        let (url, html, image) = match r {
            Err(e) => (req.url.clone(), pages::error(&req.url, &e), None),
            Ok(r) => {
                if r.status == 204 { return; }
                let mime = r.mime();
                let url = r.url.clone();
                let sniff = mime.is_empty() && String::from_utf8_lossy(&r.body[..r.body.len().min(512)]).to_ascii_lowercase().contains("<html");
                if mime.contains("html") || sniff || mime == "application/xml" { (url, r.text(), None) }
                else if mime.starts_with("image/") { let b = Picture::open(Arc::new(r.body), &mime); (url.clone(), pages::image(&url), Some(b)) }
                else if mime.starts_with("text/") || mime.is_empty() || mime.contains("json") || mime.contains("javascript") || mime.contains("xml") { (url.clone(), pages::text(&url, &r.text()), None) }
                else { (url.clone(), pages::error(&url, &format!("Rustium cannot display this type of file ({mime}).")), None) }
            }
        };
        self.fire(None, "pagehide", "{}");
        let same_url = self.entries.get(self.index).is_some_and(|e| e.req.url == url);
        self.save_scroll();
        req.url = url.clone();
        let entry = Entry { req, title: String::new(), scroll: 0.0 };
        self.restore = None;
        match mode {
            Mode::Traverse(i) => { self.index = i; self.restore = Some(self.entries[i].scroll); }
            Mode::Push if !self.entries.is_empty() && !same_url => { self.entries.truncate(self.index + 1); self.entries.push(entry); self.index += 1; }
            _ if self.entries.is_empty() => self.entries.push(entry),
            _ => self.entries[self.index] = entry,
        }
        self.page = self.load;
        self.rt = None;
        self.popup = None;
        self.input = Default::default();
        self.scroll = 0.0;
        self.scripts.clear();
        self.ran.clear();
        self.graph = Default::default();
        self.outstanding = 0;
        self.styles_left = 0;
        self.next_timer = None;
        self.committed = Instant::now();
        self.timing = [self.started.elapsed().as_millis() as u32, 0, 0];
        self.content_loaded = false;
        self.load_fired = false;

        let mut f = Frame::new(&html, url.clone(), self.viewport);
        f.doc.attach_declarative_shadows();
        // With scripting on, <noscript> holds plain text.
        for n in f.doc.descendants(ROOT) { if f.doc.tag(n) == "noscript" { let h = f.doc.inner_html(n); f.doc.set_text(n, &h); } }
        if let Some(b) = image { f.add_image(url.as_str(), b); }
        self.refresh = meta_refresh(&f).map(|(s, u)| (Instant::now() + Duration::from_secs_f32(s), u));
        let all = f.doc.composed_descendants(ROOT);
        let scripted = all.iter().any(|n| f.doc.tag(*n) == "script" || f.doc.el(*n).is_some_and(|e| e.attrs.iter().any(|a| a.0.starts_with("on"))));
        let scripts: Vec<NodeId> = all.into_iter().filter(|n| f.doc.tag(*n) == "script").collect();
        self.frame = Rc::new(RefCell::new(f));
        if scripted && url.scheme() != "rustium" {
            match Runtime::new(self.frame.clone(), self.shared.clone()) { Ok(r) => self.rt = Some(r), Err(e) => self.events.push(Event::Console("error".into(), e)) }
            for n in scripts { self.add_script(n, true); }
        }
        self.events.push(Event::Committed);
        self.request_resources();
        self.run_scripts();
    }

    // ---- Scripts ----

    fn add_script(&mut self, n: NodeId, parsed: bool) {
        if self.rt.is_none() || !self.ran.insert(n) { return; }
        let (src, code, deferred, is_async) = {
            let f = self.frame.borrow();
            let Some(e) = f.doc.el(n) else { return };
            let ty = e.attr("type").unwrap_or("").trim().to_ascii_lowercase();
            if ty == "module" || ty == "importmap" { drop(f); self.add_module_script(n, &ty, parsed); return; }
            // `nomodule` marks fallbacks for browsers without module support.
            if e.attr("nomodule").is_some() || !(ty.is_empty() || ty.contains("javascript") || ty.contains("ecmascript")) { return; }
            let src = e.attr("src").filter(|s| !s.trim().is_empty()).and_then(|s| f.resolve(s));
            (src, f.doc.text(n), e.attr("defer").is_some(), e.attr("async").is_some() || !parsed)
        };
        match src {
            Some(u) => {
                self.outstanding += 1;
                if !is_async { self.scripts.push(Script { node: n, code: None, deferred, module: None }); }
                let req = Request::get(u, Purpose::Subresource(self.url()));
                self.fetch(req, self.page, move |r| Msg::Script(n, r.ok().filter(|r| r.ok()).map(|r| prepare(&r.text(), r.url.as_str(), false).code)));
            }
            None if parsed => { let code = self.prepare_inline(&code); self.scripts.push(Script { node: n, code: Some(Some(code)), deferred: false, module: None }) }
            None => { let code = self.prepare_inline(&code); self.execute(n, Some(code), false) }
        }
    }

    fn prepare_inline(&self, code: &str) -> String { prepare(code, self.frame.borrow().base_url().as_str(), false).code }

    fn execute(&mut self, n: NodeId, code: Option<String>, external: bool) {
        let ok = code.is_some();
        if let (Some(rt), Some(c)) = (&mut self.rt, code) { rt.eval(&c, Some(n)); }
        if external { self.fire(Some(n), if ok { "load" } else { "error" }, "{}"); }
        self.run_actions();
    }

    /// Runs parser-inserted scripts in order, then deferred ones, then fires DOMContentLoaded.
    fn run_scripts(&mut self) {
        let page = self.page;
        while let Some(i) = self.scripts.iter().position(|s| !s.deferred).or(if self.scripts.is_empty() { None } else { Some(0) }) {
            if self.scripts[i].code.is_none() { return; }
            let s = self.scripts.remove(i);
            let external = self.frame.borrow().doc.attr(s.node, "src").is_some();
            if let Some(u) = s.module { self.execute_module(s.node, &u, external); if self.page != page { return; } continue; }
            self.execute(s.node, s.code.unwrap(), external);
            if self.page != page { return; }
        }
        if !self.content_loaded {
            self.content_loaded = true;
            if let Some(r) = &mut self.rt { r.set_ready("interactive"); }
            self.fire_document("DOMContentLoaded");
        }
        if !self.load_fired && self.outstanding == 0 {
            self.load_fired = true;
            self.timing[2] = self.started.elapsed().as_millis() as u32;
            self.tidy = Some(Instant::now() + Duration::from_millis(300));
            if let Some(r) = &mut self.rt { r.set_ready("complete"); }
            self.fire(None, "load", "{}");
            self.fire(None, "pageshow", "{}");
        }
    }

    fn fire_document(&mut self, ev: &str) { if let Some(r) = &mut self.rt { r.dispatch(Some(ROOT), ev, "{\"bubbles\":true}"); } self.run_actions(); }
    /// Dispatches an event. Returns false if the page cancelled it.
    fn fire(&mut self, n: Option<NodeId>, ev: &str, init: &str) -> bool {
        let Some(rt) = &mut self.rt else { return true };
        let ok = rt.dispatch(n, ev, init);
        self.run_actions();
        ok
    }

    fn run_actions(&mut self) {
        // Actions can trigger more scripts; the cap stops two handlers from ping-ponging forever.
        for _ in 0..50 {
            let Some(rt) = &self.rt else { return };
            let acts = rt.take_actions();
            if acts.is_empty() { break; }
            for a in acts {
                match a {
                    Action::Navigate { url, replace } => self.follow(url, replace),
                    Action::PushState { url, replace } => {
                        let req = Request::get(url, Purpose::TopLevel);
                        if replace || self.entries.is_empty() { if let Some(e) = self.entries.get_mut(self.index) { e.req = req; } }
                        else { self.save_scroll(); self.entries.truncate(self.index + 1); self.entries.push(Entry { req, title: String::new(), scroll: 0.0 }); self.index += 1; }
                        self.events.push(Event::Committed);
                    }
                    Action::Go(d) => self.go(d),
                    Action::Reload => self.reload(),
                    Action::Open(u) => { let from = self.url(); self.events.push(Event::OpenTab(u, from)); }
                    Action::Fetch { id, method, url, headers, body } => {
                        let req = Request { method, url, headers, body: body.map(String::into_bytes), purpose: Purpose::Fetch(self.url()) };
                        self.fetch(req, self.page, move |r| Msg::Fetch(id, r));
                    }
                    Action::Import { id, base, spec } => self.import(id, &base, &spec),
                    Action::Activate(n) => self.activate(n, false),
                    Action::Submit { form, submitter } => self.submit(form, submitter, false),
                    Action::Focus(n) => self.set_focus(n),
                    Action::ScrollTo(y) => self.scroll_to(y),
                    Action::Script(n) => self.add_script(n, false),
                    Action::Alert(m) => self.events.push(Event::Alert(m)),
                    Action::Log(l, m) => self.events.push(Event::Console(l, m)),
                }
            }
        }
    }

    /// Follows an address chosen by the page: a link, script or form.
    fn follow(&mut self, url: Url, replace: bool) {
        if url.scheme() == "javascript" {
            let code = percent_encoding::percent_decode_str(url.as_str().trim_start_matches("javascript:")).decode_utf8_lossy().into_owned();
            if let Some(r) = &mut self.rt { r.eval(&code, None); }
            self.run_actions();
            return;
        }
        let cur = self.url();
        if url.fragment().is_some() && strip(&url) == strip(&cur) {
            if url != cur && !replace {
                self.save_scroll();
                self.entries.truncate(self.index + 1);
                self.entries.push(Entry { req: Request::get(url.clone(), Purpose::TopLevel), title: String::new(), scroll: 0.0 });
                self.index = self.entries.len() - 1;
            }
            self.frame.borrow_mut().url = url.clone();
            self.scroll_to_fragment();
            if url != cur { self.fire(None, "hashchange", &format!("{{\"oldURL\":{},\"newURL\":{}}}", quote(cur.as_str()), quote(url.as_str()))); }
            return;
        }
        self.navigate(Request::get(url, Purpose::FromPage(cur)), if replace { Mode::Replace } else { Mode::Push });
    }

    fn scroll_to_fragment(&mut self) -> bool {
        let y = {
            let mut f = self.frame.borrow_mut();
            f.update();
            let Some(frag) = f.url.fragment().map(|s| percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned()) else { return false };
            if frag.is_empty() || frag == "top" { Some(0.0) } else {
                let n = f.doc.by_id(&frag).or_else(|| f.doc.descendants(ROOT).into_iter().find(|n| f.doc.tag(*n) == "a" && f.doc.attr(*n, "name") == Some(&frag)));
                n.and_then(|n| f.rect_of(n)).map(|r| r.y)
            }
        };
        if let Some(y) = y { self.scroll_to(y); }
        y.is_some()
    }

    pub fn max_scroll(&self) -> f32 { (self.frame.borrow().page_size.1 - self.viewport.1).max(0.0) }
    pub fn scroll_to(&mut self, y: f32) {
        self.frame.borrow_mut().update();
        let y = y.clamp(0.0, self.max_scroll()).round();
        if y == self.scroll { return; }
        self.scroll = y;
        if let Some(r) = &self.rt { r.set_scroll(y); }
        self.input.scrolled = true;
    }

    // ---- Loading ----

    fn request_resources(&mut self) {
        let want = self.frame.borrow_mut().take_requests(self.scroll);
        self.load_resources(want);
    }

    /// Decodes pictures that the last drawing lacked. They appear once a worker is done.
    pub fn decode(&self, missing: Vec<(Arc<Picture>, u32, u32)>) {
        for (p, w, h) in missing {
            if !p.claim() { continue; }
            let (tx, wake, page) = (self.tx.clone(), self.shared.wake.clone(), self.page);
            self.shared.pool.run(Box::new(move || { p.decode_for(w, h); let _ = tx.send((page, Msg::Decoded)); wake(); }));
        }
    }

    fn load_resources(&mut self, want: Vec<Resource>) {
        let page = self.url();
        for r in want {
            let (s, style) = match &r { Resource::Style(u) => (u.clone(), true), Resource::Image(u) | Resource::Font(u) => (u.clone(), false) };
            let Ok(u) = Url::parse(&s) else { continue };
            if matches!(r, Resource::Font(_)) {
                self.outstanding += 1;
                // Fonts follow CORS rules on the web; local pages may use local fonts.
                let purpose = if page.scheme() == "file" { Purpose::Subresource(page.clone()) } else { Purpose::Fetch(page.clone()) };
                self.fetch(Request::get(u, purpose), self.page, move |r| Msg::Font(s, r.ok().filter(|r| r.ok()).and_then(|r| std::panic::catch_unwind(|| gfx::font::decode_web_font(&r.body)).ok().flatten())));
                continue;
            }
            self.outstanding += 1;
            if style { self.styles_left += 1; }
            let req = Request::get(u, Purpose::Subresource(page.clone()));
            self.fetch(req, self.page, move |r| {
                let r = r.ok().filter(|r| r.ok());
                if style { Msg::Style(s, r.map(|r| r.text())) } else { Msg::Image(s, r.and_then(|r| { let m = r.mime(); Picture::open(Arc::new(r.body), &m) })) }
            });
        }
    }

    /// Handles finished loads and due timers, then refreshes layout. Returns true if the page needs repainting.
    pub fn update(&mut self) -> bool {
        let mut changed = false;
        while let Ok((id, m)) = self.rx.try_recv() {
            if let Msg::Document(r) = m { if id == self.load { self.commit(r); changed = true; } continue; }
            if id != self.page { continue; }
            changed = true;
            match m {
                Msg::Style(u, t) => { self.outstanding -= 1; self.styles_left -= 1; self.frame.borrow_mut().add_style(&u, t.as_deref()); }
                Msg::Font(u, d) => { self.outstanding -= 1; self.frame.borrow_mut().add_font(&u, d); }
                Msg::Image(u, b) => {
                    self.outstanding -= 1;
                    let ok = b.is_some();
                    self.frame.borrow_mut().add_image(&u, b);
                    if self.rt.is_some() {
                        let nodes: Vec<NodeId> = { let f = self.frame.borrow(); f.doc.descendants(ROOT).into_iter().filter(|n| f.doc.tag(*n) == "img" && f.doc.attr(*n, "src").and_then(|s| f.resolve(s)).is_some_and(|x| x.as_str() == u)).collect() };
                        for n in nodes { self.fire(Some(n), if ok { "load" } else { "error" }, "{}"); }
                    }
                }
                Msg::Script(n, code) => {
                    self.outstanding -= 1;
                    match self.scripts.iter_mut().find(|s| s.node == n) { Some(s) => s.code = Some(code), None => self.execute(n, code, true) }
                }
                Msg::Fetch(i, r) => {
                    let r = r.map(|r| FetchResult { status: r.status, text: r.text(), url: r.url.to_string(), headers: r.headers, raw: r.body });
                    if let Some(rt) = &mut self.rt { rt.fetch_done(i, r); }
                    self.run_actions();
                }
                Msg::Module(u, r) => self.module_loaded(u, r),
                Msg::Decoded => continue,
                Msg::Document(_) => {}
            }
            self.run_scripts();
        }
        if self.refresh.as_ref().is_some_and(|r| r.0 <= Instant::now()) { let (_, u) = self.refresh.take().unwrap(); self.follow(u, true); }
        if self.input.scrolled { let want = self.frame.borrow_mut().take_lazy(self.scroll); self.load_resources(want); }
        if std::mem::take(&mut self.input.scrolled) { changed = true; self.fire(None, "scroll", "{}"); self.input.scrolled = false; }
        if self.tidy.is_some_and(|t| t <= Instant::now()) { self.tidy = None; if let Some(r) = &mut self.rt { r.collect_garbage(); } }
        let next = self.rt.as_mut().and_then(|r| r.tick());
        self.run_actions();
        self.next_timer = next.map(|ms| Instant::now() + Duration::from_secs_f64((ms / 1000.0).clamp(0.004, 3600.0)));
        // Hold the first paint briefly so pages do not flash unstyled.
        if self.styles_left > 0 && self.committed.elapsed() < Duration::from_millis(1500) { return changed; }
        let painted = self.frame.borrow_mut().update();
        if painted && self.timing[1] == 0 { self.timing[1] = self.started.elapsed().as_millis() as u32; }
        if painted { changed = true; self.request_resources(); }
        if let Some(y) = self.restore { if self.max_scroll() >= y || self.load_fired { self.restore = None; self.scroll_to(y); } }
        else if self.load_fired && !self.input.jumped { self.input.jumped = true; if self.scroll == 0.0 && self.scroll_to_fragment() { changed = true; } }
        let m = self.max_scroll();
        if self.scroll > m { self.scroll = m; if let Some(r) = &self.rt { r.set_scroll(m); } changed = true; }
        changed
    }

    /// When `update` should run next even without new events.
    pub fn wake_at(&self) -> Option<Instant> {
        let paint = (self.styles_left > 0).then(|| self.committed + Duration::from_millis(1500)).filter(|t| *t > Instant::now());
        [self.next_timer, self.tidy, self.refresh.as_ref().map(|r| r.0), paint].into_iter().flatten().min()
    }
    /// True once everything the page asked for has arrived.
    pub fn settled(&self) -> bool { self.pending.is_none() && self.load_fired && self.outstanding == 0 }
    /// One line of timing figures for `--stats`.
    pub fn stats(&self) -> String {
        let f = self.frame.borrow();
        let s = f.stats;
        let ms = |d: Duration| d.as_millis();
        format!("commit {} paint {} load {} | style {}ms/{} layout {}ms/{} list {}ms/{} script {}ms | {} nodes", self.timing[0], self.timing[1], self.timing[2], ms(s.style), s.styles, ms(s.layout), s.layouts, ms(s.paint), s.paints, self.rt.as_ref().map_or(0, |r| ms(r.busy)), f.doc.nodes.len())
    }
    /// A short progress summary for diagnostics.
    pub fn describe(&self) -> String { format!("{} requests left, {} scripts waiting, {} nodes", self.outstanding, self.scripts.len(), self.frame.borrow().doc.nodes.len()) }
    pub fn take_events(&mut self) -> Vec<Event> { std::mem::take(&mut self.events) }
    pub fn resize(&mut self, v: (f32, f32)) {
        if self.viewport == v { return; }
        self.viewport = v;
        self.frame.borrow_mut().viewport = v;
        self.fire(None, "resize", "{}");
    }
    /// Evaluates script in the page; used by tests and headless mode.
    pub fn eval(&mut self, code: &str) -> String {
        if self.rt.is_none() { self.rt = Runtime::new(self.frame.clone(), self.shared.clone()).ok(); }
        let r = self.rt.as_mut().map(|r| r.eval_to_string(code)).unwrap_or_default();
        self.run_actions();
        r
    }
}

fn strip(u: &Url) -> Url { let mut u = u.clone(); u.set_fragment(None); u }
/// Quotes a string as JSON.
pub(crate) fn quote(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() { match c { '"' => o.push_str("\\\""), '\\' => o.push_str("\\\\"), c if (c as u32) < 32 => o.push_str(&format!("\\u{:04x}", c as u32)), c => o.push(c) } }
    o.push('"');
    o
}

fn meta_refresh(f: &Frame) -> Option<(f32, Url)> {
    let n = f.doc.descendants(ROOT).into_iter().find(|n| f.doc.tag(*n) == "meta" && f.doc.attr(*n, "http-equiv").is_some_and(|v| v.eq_ignore_ascii_case("refresh")))?;
    let c = f.doc.attr(n, "content")?;
    let (secs, rest) = c.split_once([';', ',']).unwrap_or((c, ""));
    let secs: f32 = secs.trim().parse().ok()?;
    let rest = rest.trim();
    let target = if rest.len() >= 3 && rest.is_char_boundary(3) && rest[..3].eq_ignore_ascii_case("url") { rest[3..].trim_start().strip_prefix('=')?.trim().trim_matches(['"', '\'']) } else { rest };
    if target.is_empty() { return None; } // A plain timed reload would surprise people mid-read.
    Some((secs.clamp(0.0, 3600.0), f.resolve(target)?))
}

#[cfg(test)]
mod tests;
