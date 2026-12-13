//! Connects page JavaScript (run by the Boa engine) to the DOM.
//!
//! `dom.js` implements the web-facing classes; it reaches the engine through one native function
//! that takes an operation name and arguments.
mod modules;
pub use modules::{prepare, ImportMap, ModuleSource, Prepared};

use blink::css::{self, selector, token};
use blink::dom::{NodeData, NodeId, ROOT};
use blink::frame::Frame;
use blink::html::parse_fragment;
use boa_engine::object::builtins::{JsArray, JsUint8Array};
use boa_engine::{js_string, Context, JsNativeError, JsObject, JsResult, JsValue, NativeFunction, Source};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;
use url::Url;

/// Things a script asked for that the tab has to carry out.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Navigate { url: Url, replace: bool },
    PushState { url: Url, replace: bool },
    Go(i32),
    Reload,
    Open(Url),
    Fetch { id: f64, method: String, url: Url, headers: Vec<(String, String)>, body: Option<String> },
    /// `import()` of `spec` by a script loaded from `base`.
    Import { id: f64, base: String, spec: String },
    /// Default action of a script-triggered click.
    Activate(NodeId),
    Submit { form: NodeId, submitter: Option<NodeId> },
    Focus(Option<NodeId>),
    ScrollTo(f32),
    /// A script element was inserted and may need to run.
    Script(NodeId),
    Alert(String),
    Log(String, String),
}

/// Browser services scripts can use.
pub trait Services {
    fn cookies(&self, url: &Url) -> String;
    fn set_cookie(&self, url: &Url, value: &str);
    fn storage(&self, kind: &str, origin: &str) -> String;
    fn set_storage(&self, kind: &str, origin: &str, json: String);
    fn user_agent(&self) -> String;
}

struct Host {
    frame: Rc<RefCell<Frame>>,
    services: Rc<dyn Services>,
    actions: RefCell<Vec<Action>>,
    start: Instant,
    scroll: Cell<f32>,
    script: Cell<Option<NodeId>>,
}

thread_local!(static HOST: RefCell<Option<Rc<Host>>> = const { RefCell::new(None) });

pub struct FetchResult { pub status: u16, pub headers: Vec<(String, String)>, pub text: String, pub url: String, pub raw: Vec<u8> }

pub struct Runtime { cx: Context, rt: JsObject, host: Rc<Host>, loader: Rc<modules::Loader>, /// Time spent running page code, for `--stats`. Includes layout that scripts force.
    pub busy: std::time::Duration }

/// Stops runaway `while(true)` loops so a page cannot hang the browser.
const LOOP_LIMIT: u64 = 30_000_000;

impl Runtime {
    pub fn new(frame: Rc<RefCell<Frame>>, services: Rc<dyn Services>) -> Result<Self, String> {
        let host = Rc::new(Host { frame, services, actions: Default::default(), start: Instant::now(), scroll: Cell::new(0.0), script: Cell::new(None) });
        // The default loader reads modules from disk, which would let any page run local files through import().
        let loader = Rc::new(modules::Loader::default());
        let mut cx = Context::builder().module_loader(loader.clone()).build().map_err(|e| e.to_string())?;
        // The optimiser costs more time on large bundles than it saves.
        cx.set_optimizer_options(boa_engine::optimizer::OptimizerOptions::empty());
        cx.runtime_limits_mut().set_loop_iteration_limit(LOOP_LIMIT);
        cx.runtime_limits_mut().set_recursion_limit(6000);
        // Scripts must hit the recursion limit first: the engine does not recover from a full value stack.
        cx.runtime_limits_mut().set_stack_size_limit(4 << 20);
        HOST.set(Some(host.clone()));
        let mut boot = || -> JsResult<JsObject> {
            let cx = &mut cx;
            let f = cx.eval(Source::from_bytes(include_str!("dom.js")))?;
            let h = NativeFunction::from_fn_ptr(call).to_js_function(cx.realm());
            let global = cx.global_object();
            let f = f.as_callable().ok_or_else(|| JsNativeError::typ().with_message("prelude"))?;
            let r = f.call(&JsValue::undefined(), &[h.into(), global.into()], cx)?;
            r.to_object(cx)
        };
        let rt = boot();
        let rt = rt.map_err(|e| format!("DOM library failed to start: {e}"))?;
        Ok(Runtime { cx, rt, host, loader, busy: Default::default() })
    }

    fn enter(&self) { HOST.set(Some(self.host.clone())); }
    fn log(&self, e: impl std::fmt::Display) { self.host.actions.borrow_mut().push(Action::Log("error".into(), format!("Uncaught {e}"))); }
    fn jobs(&mut self) { if let Err(e) = self.cx.run_jobs() { self.log(e); } }

    fn rt_call(&mut self, name: &str, args: &[JsValue]) -> JsValue {
        let t0 = Instant::now();
        self.enter();
        let key = js_string!(name);
        let r = self.rt.get(key, &mut self.cx).and_then(|f| match f.as_callable() { Some(f) => f.call(&JsValue::undefined(), args, &mut self.cx), None => Ok(JsValue::undefined()) });
        let v = r.unwrap_or_else(|e| { self.log(e); JsValue::undefined() });
        self.jobs();
        self.busy += t0.elapsed();
        v
    }

    pub fn eval(&mut self, src: &str, node: Option<NodeId>) {
        self.rt_call("script", &[node.map_or(-1.0, |n| n as f64).into()]);
        self.host.script.set(node);
        let t0 = Instant::now();
        if let Err(e) = self.cx.eval(Source::from_bytes(src)) { self.log(e); }
        self.jobs();
        self.busy += t0.elapsed();
        // Compiled code no longer needs the parser's table of names, which can reach many megabytes.
        if src.len() > 50_000 && self.loader.is_empty() { self.cx.reset_interner(); }
        self.host.script.set(None);
        self.rt_call("script", &[(-1.0).into()]);
    }
    /// Frees objects that scripts no longer use. Meant for idle moments, as it takes a while on large pages.
    pub fn collect_garbage(&mut self) { self.enter(); boa_engine::gc::force_collect(); }
    pub fn set_import_map(&self, m: ImportMap) { *self.loader.map.borrow_mut() = m; }
    pub fn import_map(&self) -> ImportMap { self.loader.map.borrow().clone() }
    /// Makes a fetched module available to the engine.
    pub fn add_module(&self, url: &str, src: ModuleSource) { self.loader.add(url, src); }
    /// Runs a module whose whole graph has been added.
    pub fn run_module(&mut self, url: &str) { self.rt_call("module", &[js_string!(url).into()]); }
    /// Completes an `import()` once its graph has been added, or rejects it.
    pub fn finish_import(&mut self, id: f64, r: Result<&str, &str>) {
        let (url, err) = match r { Ok(u) => (js_string!(u).into(), JsValue::null()), Err(e) => (JsValue::null(), js_string!(e).into()) };
        self.rt_call("imported", &[id.into(), url, err]);
    }

    /// Evaluates an expression and returns it as text; used by tests and headless mode.
    pub fn eval_to_string(&mut self, src: &str) -> String {
        self.enter();
        let r = self.cx.eval(Source::from_bytes(src)).and_then(|v| v.to_string(&mut self.cx)).map(|s| s.to_std_string_escaped());
        self.jobs();
        r.unwrap_or_else(|e| format!("error: {e}"))
    }
    /// Fires an event (`None` targets the window). Returns false if the page cancelled it.
    pub fn dispatch(&mut self, node: Option<NodeId>, event: &str, init: &str) -> bool {
        let r = self.rt_call("dispatch", &[node.map_or(-1.0, |n| n as f64).into(), js_string!(event).into(), js_string!(init).into()]);
        r.as_boolean().unwrap_or(true)
    }
    pub fn set_ready(&mut self, state: &str) { self.rt_call("ready", &[js_string!(state).into()]); }
    /// Runs due timers. Returns how many milliseconds remain until the next one.
    pub fn tick(&mut self) -> Option<f64> {
        let now = self.now();
        let due = self.rt_call("nextDue", &[]).as_number().unwrap_or(-1.0);
        if due < 0.0 { return None; }
        if due > now { return Some(due - now); }
        let next = self.rt_call("tick", &[]).as_number().unwrap_or(-1.0);
        (next >= 0.0).then(|| (next - self.now()).max(0.0))
    }
    /// Runs animation frame callbacks and any due timers.
    pub fn frame(&mut self) -> Option<f64> {
        let next = self.rt_call("tick", &[]).as_number().unwrap_or(-1.0);
        (next >= 0.0).then(|| (next - self.now()).max(0.0))
    }
    fn now(&self) -> f64 { self.host.start.elapsed().as_secs_f64() * 1000.0 }
    pub fn set_scroll(&self, y: f32) { self.host.scroll.set(y); }
    pub fn take_actions(&self) -> Vec<Action> { std::mem::take(&mut self.host.actions.borrow_mut()) }

    pub fn fetch_done(&mut self, id: f64, r: Result<FetchResult, String>) {
        self.enter();
        let args: Vec<JsValue> = match r {
            Err(e) => vec![id.into(), js_string!(e.as_str()).into()],
            Ok(r) => {
                let pairs: Vec<JsValue> = r.headers.iter().filter(|(n, _)| !n.eq_ignore_ascii_case("set-cookie")).map(|(n, v)| strings(&[n, v], &mut self.cx)).collect();
                let headers = JsArray::from_iter(pairs, &mut self.cx);
                let raw = JsUint8Array::from_iter(r.raw, &mut self.cx).map(JsValue::from).unwrap_or_default();
                vec![id.into(), JsValue::null(), (r.status as f64).into(), headers.into(), js_string!(r.text.as_str()).into(), js_string!(r.url.as_str()).into(), raw]
            }
        };
        self.rt_call("fetched", &args);
    }
}

fn s(v: &str) -> JsValue { js_string!(v).into() }
fn strings(v: &[&str], cx: &mut Context) -> JsValue { JsArray::from_iter(v.iter().map(|x| s(x)).collect::<Vec<_>>(), cx).into() }
fn nodes(v: impl IntoIterator<Item = NodeId>, cx: &mut Context) -> JsValue { JsArray::from_iter(v.into_iter().map(|n| JsValue::from(n as f64)).collect::<Vec<_>>(), cx).into() }
fn numbers(v: &[f32], cx: &mut Context) -> JsValue { JsArray::from_iter(v.iter().map(|n| JsValue::from(*n as f64)).collect::<Vec<_>>(), cx).into() }
fn opt(n: Option<NodeId>) -> JsValue { n.map_or(JsValue::null(), |n| (n as f64).into()) }

fn url_parts(u: &Url, cx: &mut Context) -> JsValue {
    let port = u.port().map(|p| p.to_string()).unwrap_or_default();
    let hostname = u.host_str().unwrap_or("");
    let host = if port.is_empty() { hostname.to_string() } else { format!("{hostname}:{port}") };
    let part = |c: char, v: Option<&str>| v.filter(|v| !v.is_empty()).map(|v| format!("{c}{v}")).unwrap_or_default();
    strings(&[u.as_str(), &u.origin().ascii_serialization(), &format!("{}:", u.scheme()), u.username(), u.password().unwrap_or(""), &host, hostname, &port, u.path(), &part('?', u.query()), &part('#', u.fragment())], cx)
}

/// Name/value pairs a form would submit.
pub fn form_data(f: &Frame, form: NodeId, submitter: Option<NodeId>) -> Vec<(String, String)> {
    let d = &f.doc;
    let form_id = d.attr(form, "id");
    let mut out = vec![];
    for n in d.descendants(ROOT) {
        let Some(e) = d.el(n) else { continue };
        if !matches!(e.tag.as_str(), "input" | "select" | "textarea" | "button") || e.attr("disabled").is_some() { continue; }
        let owner = match e.attr("form") { Some(i) => form_id == Some(i), None => d.is_ancestor(form, n) };
        let Some(name) = e.attr("name").filter(|x| owner && !x.is_empty()) else { continue };
        match e.attr("type").unwrap_or("").to_ascii_lowercase().as_str() {
            "checkbox" | "radio" if e.tag == "input" && !d.is_checked(n) => continue,
            "file" | "image" | "reset" => continue,
            "submit" | "button" if submitter != Some(n) => continue,
            _ if e.tag == "button" && submitter != Some(n) => continue,
            _ => {}
        }
        if e.tag == "select" && d.options(n).is_empty() { continue; }
        out.push((name.to_string(), if e.tag == "button" { e.attr("value").unwrap_or("").to_string() } else { d.control_value(n) }));
    }
    out
}

fn inner_text(f: &Frame, n: NodeId, out: &mut String) {
    match &f.doc.nodes[n].data {
        NodeData::Text(t) => for w in t.split_inclusive(|c: char| c.is_ascii_whitespace()) {
            let t = w.trim_end_matches(|c: char| c.is_ascii_whitespace());
            out.push_str(t);
            if t.len() < w.len() && !out.ends_with([' ', '\n']) && !out.is_empty() { out.push(' '); }
        },
        NodeData::Element(e) => {
            if matches!(e.tag.as_str(), "script" | "style" | "template" | "noscript") || f.styles.get(&n).is_some_and(|s| s.own.display == blink::style::Display::None) { return; }
            if e.tag == "br" { out.push('\n'); return; }
            let block = f.styles.get(&n).is_some_and(|s| !s.own.display.is_inline());
            let brk = |o: &mut String| if block && !o.is_empty() && !o.ends_with('\n') { while o.ends_with(' ') { o.pop(); } o.push('\n'); };
            brk(out);
            for c in f.doc.children(n) { inner_text(f, *c, out); }
            brk(out);
        }
        _ => {}
    }
}

fn computed(f: &Frame, n: NodeId, p: &str) -> String {
    use blink::style::*;
    let Some(st) = f.styles.get(&n).map(|s| s.own.clone()) else { return if p == "display" { "none".into() } else { String::new() } };
    if p.starts_with("--") { return st.i.vars.get(p).map(|v| token::to_css(&v)).unwrap_or_default(); }
    let color = |c: gfx::Color| if c.a == 255 { format!("rgb({}, {}, {})", c.r, c.g, c.b) } else { format!("rgba({}, {}, {}, {})", c.r, c.g, c.b, (c.a as f32 / 255.0 * 100.0).round() / 100.0) };
    let px = |v: f32| format!("{}px", (v * 1000.0).round() / 1000.0);
    let found = f.root.as_ref().and_then(|r| r.find(n, 0.0, 0.0)).map(|b| b.0);
    let side = |p: &str| ["top", "right", "bottom", "left"].iter().position(|s| p.ends_with(s) || p.contains(&format!("-{s}-")));
    match p {
        "display" => match st.display {
            Display::None => "none", Display::Contents => "contents", Display::Block => "block", Display::FlowRoot => "flow-root", Display::Inline => "inline", Display::InlineBlock => "inline-block", Display::ListItem => "list-item", Display::Flex => "flex", Display::InlineFlex => "inline-flex",
            Display::Grid => "grid", Display::InlineGrid => "inline-grid", Display::Table => "table", Display::InlineTable => "inline-table", Display::RowGroup => "table-row-group", Display::Row => "table-row", Display::Cell => "table-cell", Display::Caption => "table-caption", Display::Column => "table-column",
        }.into(),
        "position" => match st.position { Position::Static => "static", Position::Relative => "relative", Position::Absolute => "absolute", Position::Fixed => "fixed", Position::Sticky => "sticky" }.into(),
        "color" => color(st.i.color),
        "background-color" => color(st.bg_color),
        "font-size" => px(st.i.font_size),
        "font-weight" => st.i.weight.to_string(),
        "font-style" => if st.i.italic { "italic" } else { "normal" }.into(),
        "font-family" => st.i.families.join(", "),
        "line-height" => px(st.line_height()),
        "opacity" => st.opacity.to_string(),
        "visibility" => if st.i.visible { "visible" } else { "hidden" }.into(),
        "z-index" => st.z.map_or("auto".into(), |z| z.to_string()),
        "float" => match st.float { Float::None => "none", Float::Left => "left", Float::Right => "right" }.into(),
        "overflow" | "overflow-y" | "overflow-x" => match if p == "overflow-x" { st.overflow.0 } else { st.overflow.1 } { Overflow::Visible => "visible", Overflow::Hidden => "hidden", Overflow::Scroll => "auto" }.into(),
        "box-sizing" => if st.border_box { "border-box" } else { "content-box" }.into(),
        "width" => found.map_or("auto".into(), |b| px(if st.border_box { b.w } else { b.content_w() })),
        "height" => found.map_or("auto".into(), |b| px(if st.border_box { b.h } else { b.inner_h() })),
        "transform" | "animation-name" | "transition-property" => "none".into(),
        "transition-duration" | "animation-duration" | "transition-delay" | "animation-delay" => "0s".into(),
        _ if p.starts_with("margin-") => side(p).map_or(String::new(), |i| px(found.map_or(0.0, |b| b.mar[i]))),
        _ if p.starts_with("padding-") => side(p).map_or(String::new(), |i| px(found.map_or(0.0, |b| b.pad[i]))),
        _ if p.starts_with("border-") && p.ends_with("-width") => side(p).map_or(String::new(), |i| px(st.border(i))),
        _ => String::new(),
    }
}

/// The single entry point from `dom.js`.
fn call(_: &JsValue, args: &[JsValue], cx: &mut Context) -> JsResult<JsValue> {
    let Some(host) = HOST.with_borrow(|h| h.clone()) else { return Ok(JsValue::null()) };
    let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
    let op = arg(0).to_string(cx)?.to_std_string_escaped();
    let txt = |i: usize, cx: &mut Context| -> JsResult<String> { Ok(arg(i).to_string(cx)?.to_std_string_lossy()) };
    let num = |i: usize| arg(i).as_number().unwrap_or(0.0);
    let flag = |i: usize| arg(i).to_boolean();
    let act = |a: Action| host.actions.borrow_mut().push(a);
    let max = host.frame.borrow().doc.nodes.len();
    let node = |i: usize| -> JsResult<NodeId> {
        let n = num(i);
        if n >= 0.0 && (n as usize) < max { Ok(n as usize) } else { Err(JsNativeError::range().with_message("no such node").into()) }
    };
    // Geometry needs an up-to-date layout.
    if op == "computed" {
        // Sizes and spacing need layout; everything else only needs the cascade.
        let p = txt(2, cx)?;
        if p == "width" || p == "height" || p.starts_with("margin") || p.starts_with("padding") { host.frame.borrow_mut().update_layout(); } else { host.frame.borrow_mut().update_styles(); }
    }
    if matches!(op.as_str(), "rect" | "scrollHeight") { host.frame.borrow_mut().update_layout(); }
    if op == "innerText" { host.frame.borrow_mut().update_styles(); }
    if op == "fromPoint" { host.frame.borrow_mut().update(); }
    let f = &host.frame;

    Ok(match op.as_str() {
        "type" => match &f.borrow().doc.nodes[node(1)?].data { NodeData::Element(_) => 1, NodeData::Text(_) => 3, NodeData::Comment(_) => 8, NodeData::Document => 9, NodeData::Doctype(_) => 10, NodeData::Fragment => 11 }.into(),
        "tag" => s(f.borrow().doc.tag(node(1)?)),
        "parent" => opt(f.borrow().doc.parent(node(1)?)),
        "children" => { let c = f.borrow().doc.children(node(1)?).to_vec(); nodes(c, cx) }
        "child" => { let f = f.borrow(); let c = f.doc.children(node(1)?); opt(if num(2) < 0.0 { c.last() } else { c.first() }.copied()) }
        "sibling" => {
            let f = f.borrow();
            let n = node(1)?;
            opt(f.doc.parent(n).and_then(|p| { let c = f.doc.children(p); let i = c.iter().position(|x| *x == n)?; c.get(i.checked_add_signed(num(2) as isize)?).copied() }))
        }
        "popover" => { let n = node(1)?; f.borrow_mut().doc.set_popover(n, flag(2)).into() }
        "popoverOpen" => f.borrow().doc.el(node(1)?).is_some_and(|e| e.popover_open).into(),
        "attachShadow" => { let n = node(1)?; (f.borrow_mut().doc.attach_shadow(n) as f64).into() }
        "shadow" => opt(f.borrow().doc.el(node(1)?).and_then(|e| e.shadow)),
        "host" => opt(f.borrow().doc.hosts.get(&node(1)?).copied()),
        "assigned" => { let v = f.borrow().doc.assigned(node(1)?); nodes(v, cx) }
        "slotOf" => opt(blink::style::slot_of(&f.borrow().doc, node(1)?)),
        "sheet" => { let t = txt(1, cx)?; (f.borrow_mut().construct_sheet(&t) as f64).into() }
        "adopt" => {
            let l = JsArray::from_object(arg(2).to_object(cx)?)?;
            let mut ids = vec![];
            for i in 0..l.length(cx)? { if let Some(n) = l.get(i, cx)?.as_number() { ids.push(n as usize); } }
            f.borrow_mut().adopt_sheets(node(1)?, &ids);
            JsValue::undefined()
        }
        "composed" => { let t = txt(2, cx)?; let v: Vec<NodeId> = { let f = f.borrow(); f.doc.composed_descendants(node(1)?).into_iter().filter(|n| t == "*" || f.doc.tag(*n) == t).collect() }; nodes(v, cx) }
        "descendants" => { let c = f.borrow().doc.descendants(node(1)?); nodes(c, cx) }
        "connected" => f.borrow().doc.is_connected(node(1)?).into(),
        "before" => { let d = f.borrow().doc.descendants(ROOT); let (a, b) = (node(1)?, node(2)?); (d.iter().position(|n| *n == a) < d.iter().position(|n| *n == b)).into() }
        "text" => s(&f.borrow().doc.text(node(1)?)),
        "setText" => { let t = txt(2, cx)?; f.borrow_mut().doc.set_text(node(1)?, &t); JsValue::undefined() }
        "insert" => { let before = if num(3) < 0.0 { None } else { Some(node(3)?) }; let (p, c) = (node(1)?, node(2)?); f.borrow_mut().doc.insert(p, c, before).into() }
        "detach" => { f.borrow_mut().doc.detach(node(1)?); JsValue::undefined() }
        "clone" => { let n = node(1)?; (f.borrow_mut().doc.clone_node(n, flag(2)) as f64).into() }
        "create" => { let t = txt(1, cx)?; (f.borrow_mut().doc.create_element(&t) as f64).into() }
        "createText" => { let t = txt(1, cx)?; (f.borrow_mut().doc.create(NodeData::Text(t)) as f64).into() }
        "createComment" => { let t = txt(1, cx)?; (f.borrow_mut().doc.create(NodeData::Comment(t)) as f64).into() }
        "fragment" => { let t = txt(1, cx)?; (parse_fragment(&mut f.borrow_mut().doc, &t) as f64).into() }
        "html" => s(&f.borrow().doc.inner_html(node(1)?)),
        "setHtml" => { let t = txt(2, cx)?; f.borrow_mut().set_inner_html(node(1)?, &t); JsValue::undefined() }
        "outer" => s(&f.borrow().doc.outer_html(node(1)?)),
        "attr" => { let a = txt(2, cx)?; f.borrow().doc.attr(node(1)?, &a).map_or(JsValue::null(), s) }
        "setAttr" => { let (a, v) = (txt(2, cx)?, txt(3, cx)?); f.borrow_mut().doc.set_attr(node(1)?, &a, &v); JsValue::undefined() }
        "delAttr" => { let a = txt(2, cx)?; f.borrow_mut().doc.remove_attr(node(1)?, &a); JsValue::undefined() }
        "attrs" => { let v: Vec<String> = f.borrow().doc.el(node(1)?).map(|e| e.attrs.iter().map(|a| a.0.clone()).collect()).unwrap_or_default(); strings(&v.iter().map(String::as_str).collect::<Vec<_>>(), cx) }
        "byId" => { let i = txt(1, cx)?; opt(f.borrow().doc.by_id(&i)) }
        "byTag" => { let t = txt(2, cx)?; let v: Vec<NodeId> = { let f = f.borrow(); let root = node(1)?; f.doc.descendants(root).into_iter().filter(|n| f.doc.el(*n).is_some() && (t == "*" || f.doc.tag(*n) == t)).collect() }; nodes(v, cx) }
        "query" => {
            let sel = txt(2, cx)?;
            let Some(list) = selector::parse_list(&token::tokenize(&sel)) else { return Ok(JsValue::null()) };
            let found: Vec<NodeId> = {
                let f = f.borrow();
                let mut it = f.doc.descendants(node(1)?).into_iter().filter(|n| list.iter().any(|s| s.matches(&f.doc, *n, &f.state)));
                if flag(3) { it.collect() } else { it.next().into_iter().collect() }
            };
            nodes(found, cx)
        }
        "matches" => {
            let sel = txt(2, cx)?;
            let Some(list) = selector::parse_list(&token::tokenize(&sel)) else { return Ok(JsValue::null()) };
            let f = f.borrow();
            let n = node(1)?;
            list.iter().any(|s| s.matches(&f.doc, n, &f.state)).into()
        }
        "value" => s(&f.borrow().doc.control_value(node(1)?)),
        "setValue" => { let t = txt(2, cx)?; let n = node(1)?; let mut f = f.borrow_mut(); if f.state.focus == Some(n) { f.caret = t.chars().count(); } f.doc.set_value(n, Some(t)); JsValue::undefined() }
        "checked" => f.borrow().doc.is_checked(node(1)?).into(),
        "setChecked" => { f.borrow_mut().doc.set_checked(node(1)?, flag(2)); JsValue::undefined() }
        "selected" => { let f = f.borrow(); let n = node(1)?; let sel = f.doc.selected_option(n); f.doc.options(n).iter().position(|o| Some(*o) == sel).map_or(-1.0, |i| i as f64).into() }
        "select" => { let n = node(1)?; let mut f = f.borrow_mut(); let o = if num(2) < 0.0 { None } else { f.doc.options(n).get(num(2) as usize).copied() }; f.doc.select_option(n, o); JsValue::undefined() }
        "formData" => { let d = form_data(&f.borrow(), node(1)?, None); let v: Vec<JsValue> = d.iter().map(|(a, b)| strings(&[a, b], cx)).collect(); JsArray::from_iter(v, cx).into() }
        "reset" => { let n = node(1)?; f.borrow_mut().doc.reset_form(n); JsValue::undefined() }
        "rect" => { let r = f.borrow().rect_of(node(1)?).unwrap_or_default(); numbers(&[r.x, r.y - host.scroll.get(), r.w, r.h], cx) }
        "scrollHeight" => { let f = f.borrow(); let n = node(1)?; if matches!(f.doc.tag(n), "html" | "body") { f.page_size.1 as f64 } else { f.root.as_ref().and_then(|r| r.find(n, 0.0, 0.0)).map_or(0.0, |b| b.0.content_h.max(b.0.h) as f64) }.into() }
        "scrollTop" => f.borrow().doc.el(node(1)?).map_or(0.0, |e| e.scroll_top as f64).into(),
        "setScrollTop" => { let n = node(1)?; let mut f = f.borrow_mut(); if let Some(e) = f.doc.el_mut(n) { e.scroll_top = (num(2) as f32).max(0.0); } f.invalidate(); JsValue::undefined() }
        "imageSize" => { let f = f.borrow(); let n = node(1)?; let i = f.image_for(n); let v = i.as_ref().map_or([0.0, 0.0], |i| [i.width as f64, i.height as f64]); JsArray::from_iter([v[0].into(), v[1].into(), JsValue::from(i.is_some())], cx).into() }
        "fromPoint" => opt(f.borrow().node_at(num(1) as f32, num(2) as f32 + host.scroll.get(), (0.0, host.scroll.get()))),
        "innerText" => { let mut o = String::new(); inner_text(&f.borrow(), node(1)?, &mut o); s(o.trim()) }
        "computed" => { let p = txt(2, cx)?; s(&computed(&f.borrow(), node(1)?, &p)) }
        "decls" => {
            let d = css::parse_decls(&txt(1, cx)?);
            let v: Vec<JsValue> = d.iter().map(|d| JsArray::from_iter([s(&d.name), s(&token::to_css(&d.value)), d.important.into()], cx).into()).collect();
            JsArray::from_iter(v, cx).into()
        }
        "supported" => { let p = txt(1, cx)?; blink::style::is_supported(&p).into() }
        "cssSupports" => { let c = txt(1, cx)?; let probe = css::parse_sheet(&format!("@supports {} {{ a {{ b: c }} }}", if c.starts_with('(') || c.contains("selector(") { c } else { format!("({c})") })); (!probe.rules.is_empty()).into() }
        "media" => { let q = txt(1, cx)?; let (width, height) = f.borrow().viewport; css::media_matches(&token::tokenize(&q), &css::Media { width, height, dark: false }).into() }
        "view" => { let v = f.borrow().viewport; numbers(&[v.0, v.1, 0.0, host.scroll.get()], cx) }
        "quirks" => f.borrow().doc.quirks.into(),
        "active" => opt(f.borrow().state.focus),
        "href" => s(f.borrow().url.as_str()),
        "resolve" => { let u = txt(1, cx)?; f.borrow().resolve(&u).map_or(JsValue::null(), |u| s(u.as_str())) }
        "url" => {
            let u = txt(1, cx)?;
            let r = if arg(2).is_null() { Url::parse(&u).ok() } else { let b = txt(2, cx)?; Url::parse(&b).ok().and_then(|b| b.join(&u).ok()) };
            match r { Some(u) => url_parts(&u, cx), None => JsValue::null() }
        }
        "urlSet" => {
            let (u, k, v) = (txt(1, cx)?, txt(2, cx)?, txt(3, cx)?);
            let Ok(mut u) = Url::parse(&u) else { return Ok(JsValue::null()) };
            let strip = |c: char| v.strip_prefix(c).unwrap_or(&v).to_string();
            match k.as_str() {
                "href" => match Url::parse(&v) { Ok(n) => u = n, Err(_) => return Ok(JsValue::null()) },
                "search" => { let q = strip('?'); u.set_query((!q.is_empty()).then_some(q.as_str())); }
                "hash" => { let q = strip('#'); u.set_fragment((!q.is_empty()).then_some(q.as_str())); }
                "pathname" => u.set_path(&v),
                "protocol" => { let _ = u.set_scheme(v.trim_end_matches(':')); }
                "port" => { let _ = u.set_port(v.parse().ok()); }
                "host" | "hostname" => { let (h, p) = v.split_once(':').map_or((v.as_str(), None), |(h, p)| (h, p.parse().ok())); let _ = u.set_host(Some(h)); if p.is_some() { let _ = u.set_port(p); } }
                "username" => { let _ = u.set_username(&v); }
                "password" => { let _ = u.set_password(Some(&v)); }
                _ => {}
            }
            url_parts(&u, cx)
        }
        "navigate" => { let u = txt(1, cx)?; let t = f.borrow().resolve(&u); if let Some(url) = t { act(Action::Navigate { url, replace: flag(2) }); } JsValue::undefined() }
        "pushState" => {
            let u = txt(1, cx)?;
            let cur = f.borrow().url.clone();
            let url = if u.is_empty() { cur.clone() } else { f.borrow().resolve(&u).unwrap_or(cur.clone()) };
            // A page may only show addresses from its own origin.
            if url.origin() != cur.origin() || !matches!(cur.scheme(), "http" | "https") { return if url == cur { Ok(JsValue::undefined()) } else { Err(JsNativeError::typ().with_message("A history state object with that URL cannot be created in this document.").into()) }; }
            f.borrow_mut().url = url.clone();
            act(Action::PushState { url, replace: flag(2) });
            JsValue::undefined()
        }
        "go" => { act(Action::Go(num(1) as i32)); JsValue::undefined() }
        "reload" => { act(Action::Reload); JsValue::undefined() }
        "open" => { let u = txt(1, cx)?; let t = f.borrow().resolve(&u); if let Some(u) = t { act(Action::Open(u)); } JsValue::undefined() }
        "fetch" => {
            let (id, method, url) = (num(1), txt(2, cx)?, txt(3, cx)?);
            let list = JsArray::from_object(arg(4).to_object(cx)?)?;
            let mut flat = vec![];
            for i in 0..list.length(cx)? { flat.push(list.get(i, cx)?.to_string(cx)?.to_std_string_lossy()); }
            let headers = flat.chunks(2).filter(|c| c.len() == 2).map(|c| (c[0].clone(), c[1].clone())).collect();
            let body = if arg(5).is_null_or_undefined() { None } else { Some(txt(5, cx)?) };
            match Url::parse(&url) { Ok(url) => act(Action::Fetch { id, method, url, headers, body }), Err(_) => return Err(JsNativeError::typ().with_message("Failed to parse URL").into()) }
            JsValue::undefined()
        }
        "import" => { act(Action::Import { id: num(1), base: txt(2, cx)?, spec: txt(3, cx)? }); JsValue::undefined() }
        "activate" => { act(Action::Activate(node(1)?)); JsValue::undefined() }
        "submit" => { let b = if num(2) < 0.0 { None } else { Some(node(2)?) }; act(Action::Submit { form: node(1)?, submitter: b }); JsValue::undefined() }
        "focus" => { act(Action::Focus(Some(node(1)?))); JsValue::undefined() }
        "blur" => { if f.borrow().state.focus == Some(node(1)?) { act(Action::Focus(None)); } JsValue::undefined() }
        "scrollTo" => { act(Action::ScrollTo(num(1) as f32)); JsValue::undefined() }
        "script" => { let n = node(1)?; if f.borrow().doc.is_connected(n) { act(Action::Script(n)); } JsValue::undefined() }
        "write" => {
            let t = txt(1, cx)?;
            let mut f = f.borrow_mut();
            let frag = parse_fragment(&mut f.doc, &t);
            let scripts: Vec<NodeId> = f.doc.descendants(frag).into_iter().filter(|n| f.doc.tag(*n) == "script").collect();
            // Written content lands right after the running script.
            let at = host.script.get().and_then(|s| { let p = f.doc.parent(s)?; let i = f.doc.children(p).iter().position(|c| *c == s)?; Some((p, f.doc.children(p).get(i + 1).copied())) });
            let place = at.or_else(|| f.doc.find_tag("body").map(|b| (b, None)));
            if let Some((p, before)) = place { f.doc.insert(p, frag, before); }
            for n in scripts { act(Action::Script(n)); }
            JsValue::undefined()
        }
        "cookie" => { let u = f.borrow().url.clone(); s(&host.services.cookies(&u)) }
        "setCookie" => { let v = txt(1, cx)?; let u = f.borrow().url.clone(); host.services.set_cookie(&u, &v); JsValue::undefined() }
        "store" => { let k = txt(1, cx)?; let o = f.borrow().url.origin().ascii_serialization(); s(&host.services.storage(&k, &o)) }
        "setStore" => {
            let (k, v) = (txt(1, cx)?, txt(2, cx)?);
            if v.len() > 5 << 20 { return Err(JsNativeError::error().with_message("QuotaExceededError").into()); }
            let o = f.borrow().url.origin().ascii_serialization();
            host.services.set_storage(&k, &o, v);
            JsValue::undefined()
        }
        "now" => (host.start.elapsed().as_secs_f64() * 1000.0).into(),
        "ua" => s(&host.services.user_agent()),
        "random" => {
            let mut b = vec![0u8; (num(1) as usize).min(65_536)];
            getrandom::fill(&mut b).map_err(|_| JsNativeError::error().with_message("no randomness available"))?;
            JsArray::from_iter(b.into_iter().map(|b| JsValue::from(b as i32)).collect::<Vec<_>>(), cx).into()
        }
        "alert" => { act(Action::Alert(txt(1, cx)?)); JsValue::undefined() }
        "log" => { act(Action::Log(txt(1, cx)?, txt(2, cx)?)); JsValue::undefined() }
        _ => return Err(JsNativeError::typ().with_message(format!("unknown operation {op}")).into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoServices(RefCell<String>);
    impl Services for NoServices {
        fn cookies(&self, _: &Url) -> String { "a=1".into() }
        fn set_cookie(&self, _: &Url, _: &str) {}
        fn storage(&self, _: &str, _: &str) -> String { self.0.borrow().clone() }
        fn set_storage(&self, _: &str, _: &str, j: String) { *self.0.borrow_mut() = j; }
        fn user_agent(&self) -> String { "test".into() }
    }
    fn page(html: &str) -> Runtime {
        let f = Frame::new(html, Url::parse("https://example.com/dir/page?q=1").unwrap(), (800.0, 600.0));
        Runtime::new(Rc::new(RefCell::new(f)), Rc::new(NoServices(Default::default()))).unwrap()
    }
    fn check(html: &str, cases: &[(&str, &str)]) {
        // Script-heavy code needs more stack than test threads get.
        let (html, cases): (String, Vec<(String, String)>) = (html.into(), cases.iter().map(|c| (c.0.into(), c.1.into())).collect());
        std::thread::Builder::new().stack_size(256 << 20).spawn(move || {
            let mut r = page(&html);
            for (src, want) in cases { let got = r.eval_to_string(&src); assert_eq!(got, want, "{src}\n{:?}", r.take_actions()); }
        }).unwrap().join().unwrap();
    }

    #[test] fn dom_reading_and_writing() {
        check("<div id=a class='x y'><p>one</p><p>two</p></div>", &[
            ("document.getElementById('a').children.length", "2"),
            ("document.querySelector('#a p:last-child').textContent", "two"),
            ("[...document.querySelectorAll('p')].map(p => p.innerHTML).join()", "one,two"),
            ("var d = document.createElement('div'); d.innerHTML = '<b>x</b>y'; document.body.appendChild(d); d.outerHTML", "<div><b>x</b>y</div>"),
            ("d.firstChild.parentNode === d && d instanceof HTMLDivElement && d instanceof Node", "true"),
            ("a = document.getElementById('a'); a.classList.add('z'); a.classList.toggle('x'); a.className", "y z"),
            ("a.dataset.fooBar = 1; a.getAttribute('data-foo-bar')", "1"),
            ("a.style.backgroundColor = 'red'; a.style.setProperty('--k', '5px'); a.getAttribute('style')", "background-color: red; --k: 5px;"),
            ("getComputedStyle(a).backgroundColor", "rgb(255, 0, 0)"),
            ("a.insertAdjacentHTML('beforeend', '<i>q</i>'); a.lastChild.tagName", "I"),
            ("a.querySelector('i').remove(); a.childElementCount", "2"),
            ("a.closest('body') === document.body", "true"),
            ("try { document.querySelector('[[') } catch (e) { e.name }", "SyntaxError"),
            ("try { a.appendChild(document.body) } catch (e) { e.name }", "HierarchyRequestError"),
            ("document.title = 'Hi'; document.title", "Hi"),
            ("typeof __h + typeof h", "undefinedundefined"),
        ]);
    }
    #[test] fn events() {
        check("<div id=a><button id=b onclick='window.inline = this.id'>x</button></div>", &[
            ("log = []; b = document.getElementById('b'); a = document.getElementById('a'); a.addEventListener('click', e => log.push('cap' + e.eventPhase), true); a.addEventListener('click', e => log.push('bub')); b.addEventListener('click', e => log.push(e.target.id), {once: true}); b.click(); b.click(); log.join()", "cap1,b,bub,cap1,bub"),
            ("window.inline", "b"),
            ("b.addEventListener('x', e => e.preventDefault()); b.dispatchEvent(new CustomEvent('x', {cancelable: true, detail: 1}))", "false"),
            ("n = 0; a.addEventListener('y', () => n++); b.addEventListener('y', e => e.stopPropagation()); b.dispatchEvent(new Event('y', {bubbles: true})); n", "0"),
        ]);
    }
    #[test] fn web_apis() {
        check("<form id=f><input name=a value='1 2'><input type=checkbox name=b checked><select name=c><option value=x>X<option selected>Y</select></form>", &[
            ("new URLSearchParams(new FormData(document.getElementById('f'))).toString()", "a=1+2&b=on&c=Y"),
            ("location.pathname + location.search", "/dir/page?q=1"),
            ("new URL('../x?y=1#z', location.href).href", "https://example.com/x?y=1#z"),
            (r#"JSON.stringify(JSON.parse(' {"a":[1,-0,2.5e3,"x\\u00e9\\n\\"",{}],"b":{"a":null,"t":true},"a":7,"__proto__":1} '))"#, r#"{"a":7,"b":{"a":null,"t":true},"__proto__":1}"#),
            (r#"JSON.parse('[1,-0,25e2,"\\u00e9\\n"]').map((v, i) => i == 1 ? Object.is(v, -0) : v).join('|')"#, "1|true|2500|\u{e9}\n"),
            (r#"['{a:1}', '[1,]', '01', '"\\x"', '', '1 2', "{'a':1}", '[1', '{"a":1,}', 'nul', '"\t"', '1.'].map(s => { try { JSON.parse(s); return 'ok' } catch (e) { return e.name } }).filter(x => x != 'SyntaxError').length"#, "0"),
            ("JSON.parse('{\"a\":[1,2]}', (k, v) => typeof v == 'number' ? v * 2 : v).a.join()", "2,4"),
            ("(function f(a) { return a + 1 }).toString()", "function f(a) { return a + 1 }"),
            ("u = new URL('http://a.b/'); u.searchParams.set('k', 'v w'); u.href", "http://a.b/?k=v+w"),
            ("localStorage.setItem('k', 'v'); localStorage.k + localStorage.length + localStorage.getItem('none')", "v1null"),
            ("atob(btoa('hello')) + new TextDecoder().decode(new TextEncoder().encode('\u{e9}'))", "hello\u{e9}"),
            ("crypto.randomUUID().length + crypto.getRandomValues(new Uint8Array(4)).length", "40"),
            ("matchMedia('(min-width: 700px)').matches", "true"),
            ("CSS.supports('display', 'grid')", "true"),
            ("s = document.querySelector('select'); s.value = 'x'; s.selectedIndex", "0"),
            ("i = document.querySelector('input'); i.value = 'new'; i.getAttribute('value') + i.value", "1 2new"),
            ("class XE extends HTMLElement { connectedCallback() { this.textContent = 'up'; } } customElements.define('x-e', XE); document.body.appendChild(document.createElement('x-e')); document.querySelector('x-e').textContent", "up"),
            ("new XE() instanceof HTMLElement", "true"),
            ("try { new HTMLElement() } catch (e) { e.name }", "TypeError"),
        ]);
    }
    #[test] fn tree_walkers() {
        check("<div id=a><p>1<b>2</b></p><!--c--><i>3</i></div><u>4</u>", &[
            ("a = document.getElementById('a'); all = w => { const o = []; let n; while ((n = w.nextNode())) o.push(n.nodeName); return o.join(); }; all(document.createTreeWalker(a))", "P,#text,B,#text,#comment,I,#text"),
            ("all(document.createTreeWalker(a, NodeFilter.SHOW_ELEMENT, n => n.localName === 'p' ? NodeFilter.FILTER_REJECT : 1))", "I"),
            ("all(document.createTreeWalker(a, 1, {acceptNode: n => n.localName === 'p' ? 3 : 1}))", "B,I"),
            ("w = document.createTreeWalker(document, 129); f = document.createElement('template'); f.innerHTML = '<s></s><!--x-->'; w.currentNode = f.content; all(w)", "S,#comment"),
            ("w = document.createTreeWalker(a, 1); w.currentNode = a.querySelector('i'); [w.previousNode(), w.previousNode(), w.parentNode(), w.lastChild()].map(n => n && n.nodeName).join()", "B,P,DIV,I"),
        ]);
    }
    #[test] fn shadow_dom() {
        check("<x-c id=h><b id=l>light</b></x-c>", &[
            ("log = []; class XC extends HTMLElement { constructor() { super(); const r = this.attachShadow({mode: 'open'}); r.innerHTML = '<p id=in><slot></slot></p><x-d></x-d>'; } } class XD extends HTMLElement { connectedCallback() { log.push('d') } } customElements.define('x-d', XD); customElements.define('x-c', XC); h = document.getElementById('h'); log.join()", "d"),
            ("h.shadowRoot instanceof ShadowRoot && h.shadowRoot.host === h && h.shadowRoot.mode", "open"),
            ("document.querySelector('p') + h.shadowRoot.querySelector('p').id + h.childNodes.length", "nullin1"),
            ("l = document.getElementById('l'); l.assignedSlot.assignedNodes()[0] === l", "true"),
            ("s = new CSSStyleSheet(); s.replaceSync('p{height:33px}'); h.shadowRoot.adoptedStyleSheets = [s]; p = h.shadowRoot.getElementById('in'); p.offsetHeight", "33"),
            ("s.replaceSync('p{height:44px}'); p.offsetHeight", "44"),
            ("log = []; document.addEventListener('e', e => log.push(e.target.id)); h.shadowRoot.addEventListener('e', e => log.push(e.target.id)); p.dispatchEvent(new Event('e', {bubbles: true, composed: true})); p.dispatchEvent(new Event('e', {bubbles: true})); log.join()", "in,h,in"),
            ("log = []; h.shadowRoot.querySelector('p').addEventListener('f', () => log.push('p')); l.dispatchEvent(new Event('f', {bubbles: true})); log.join()", "p"),
            ("p.isConnected + ' ' + (p.getRootNode() === h.shadowRoot) + ' ' + (p.getRootNode({composed: true}) === document)", "true true true"),
            ("c = h.cloneNode(true); c.shadowRoot !== h.shadowRoot && h.remove() === undefined && p.isConnected", "false"),
        ]);
    }
    #[test] fn modules() {
        std::thread::Builder::new().stack_size(256 << 20).spawn(|| {
            let mut r = page("<p>");
            let add = |r: &Runtime, u: &str, s: &str| r.add_module(u, ModuleSource::Script(prepare(s, u, true).code));
            add(&r, "https://example.com/a.js", "import { n, bump } from './lib/b.js'; import data from './d.json' with { type: 'json' }; bump(); globalThis.got = n + data.k; globalThis.meta = import.meta.url; export default 7");
            add(&r, "https://example.com/lib/b.js", "export let n = 1; export const bump = () => { n++ }; globalThis.runs = (globalThis.runs || 0) + 1");
            r.add_module("https://example.com/d.json", ModuleSource::Json("{\"k\":40}".into()));
            r.run_module("https://example.com/a.js");
            assert_eq!(r.eval_to_string("got + meta"), "42https://example.com/a.js", "{:?}", r.take_actions());
            let code = prepare("import('/a.js').then(m => { def = m.default }); import('bare').catch(e => { bad = e.name })", "https://example.com/x", false).code;
            r.eval(&code, None);
            let a = r.take_actions();
            let [Action::Import { id, base, spec }, Action::Import { id: id2, .. }] = a.as_slice() else { panic!("{a:?}") };
            assert_eq!((base.as_str(), spec.as_str()), ("https://example.com/x", "/a.js"));
            r.finish_import(*id, Ok("https://example.com/a.js"));
            r.finish_import(*id2, Err("no such module"));
            assert_eq!(r.eval_to_string("[def, bad, runs].join()"), "7,TypeError,1");
            r.run_module("https://example.com/missing.js");
            assert!(matches!(&r.take_actions()[..], [Action::Log(_, m)] if m.contains("missing.js")));
        }).unwrap().join().unwrap();
    }
    #[test] fn timers_promises_and_observers() {
        std::thread::Builder::new().stack_size(256 << 20).spawn(|| {
            let mut r = page("<p>");
            r.eval("out = []; setTimeout(() => out.push('t'), 0); Promise.resolve().then(() => out.push('p')); out.push('s'); new MutationObserver(m => out.push(m[0].type)).observe(document.body, {childList: true}); mc = new MessageChannel(); mc.port1.onmessage = e => { ported = e.data.v }; mc.port2.postMessage({v: 3}); document.body.append('x')", None);
            std::thread::sleep(std::time::Duration::from_millis(5));
            r.tick();
            assert_eq!(r.eval_to_string("out.join()"), "s,p,childList,t");
            assert_eq!(r.eval_to_string("ported"), "3");
            let file = std::env::temp_dir().join("rustium-import-test.js");
            std::fs::write(&file, "globalThis.leaked = 1").unwrap();
            r.eval(&format!("import({:?}).catch(() => {{ importBlocked = 1 }})", file.to_string_lossy()), None);
            assert_eq!(r.eval_to_string("typeof leaked + importBlocked"), "undefined1", "pages must not import local files");
            std::fs::remove_file(file).unwrap();
            // Endless recursion must raise an error rather than overflow the native stack.
            for f in ["function a() { return 1 + a() } a()", "function b() { return [1].map(b) } b()", "var p = { toString() { return `${p}` } }; String(p)", "var g = { get x() { return this.x } }; g.x", "var d = []; d[0] = d; for (var i = 0; i < 20000; i++) d = [d]; JSON.stringify(d)"] { r.eval(f, None); assert_eq!(r.eval_to_string("1 + 1"), "2", "scripts must keep working after {f}"); }
            r.eval("while (true) {}", None);
            assert!(matches!(r.take_actions().last(), Some(Action::Log(l, _)) if l == "error"), "endless loops must stop");
            r.eval("fetch('/api', {method: 'POST', body: 'x'}).then(r => r.json()).then(j => { got = j.a + r; }).catch(e => { got = String(e); }); r = 1", None);
            let a = r.take_actions();
            let Some(Action::Fetch { id, method, url, body, .. }) = a.iter().find(|a| matches!(a, Action::Fetch { .. })) else { panic!("{a:?}") };
            assert_eq!((method.as_str(), url.as_str(), body.as_deref()), ("POST", "https://example.com/api", Some("x")));
            r.fetch_done(*id, Ok(FetchResult { status: 200, headers: vec![], text: "{\"a\":4}".into(), url: url.to_string(), raw: vec![] }));
            assert_eq!(r.eval_to_string("got"), "5");
            r.eval("try { history.pushState({}, '', 'https://evil.com/') } catch (e) { blocked = e.name }", None);
            assert_eq!(r.eval_to_string("blocked + location.host"), "TypeErrorexample.com");
        }).unwrap().join().unwrap();
    }
}
