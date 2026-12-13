//! Fetches module graphs before they run.
use crate::{Msg, Script, Tab};
use bindings::{prepare, ImportMap, ModuleSource};
use blink::dom::NodeId;
use net::{Purpose, Request, Response};
use std::collections::{HashMap, HashSet};
use url::Url;

enum State { Loading, Ready(Vec<String>), Failed(String) }

enum Waiter { Script(NodeId), Import(f64) }

#[derive(Default)]
pub(crate) struct Graph { modules: HashMap<String, State>, waiting: Vec<(Waiter, String)>, inline: usize }

impl Graph {
    /// `None` while anything reachable from `root` is still loading, else whether `root` itself loaded.
    fn finished(&self, root: &str) -> Option<Result<(), String>> {
        let mut seen = HashSet::new();
        let mut todo = vec![root];
        while let Some(u) = todo.pop() {
            if !seen.insert(u) { continue; }
            match self.modules.get(u) { Some(State::Loading) => return None, Some(State::Ready(d)) => todo.extend(d.iter().map(String::as_str)), _ => {} }
        }
        let failed = seen.iter().find_map(|u| match self.modules.get(*u) { Some(State::Failed(e)) => Some(format!("Failed to load module {u}: {e}")), _ => None });
        Some(failed.map_or(Ok(()), Err))
    }
}

/// Checks and analyses a fetched module on the worker thread.
fn analyse(r: Result<Response, String>) -> Result<(ModuleSource, Vec<String>), String> {
    let r = r?;
    if !r.ok() { return Err(format!("status {}", r.status)); }
    let mime = r.mime();
    if mime.ends_with("json") { return Ok((ModuleSource::Json(r.text()), vec![])); }
    // Other types are refused so that a page cannot run, say, an uploaded text file.
    if !mime.contains("javascript") && !mime.contains("ecmascript") { return Err(format!("unexpected type \"{mime}\"")); }
    let p = prepare(&r.text(), r.url.as_str(), true);
    Ok((ModuleSource::Script(p.code), p.imports))
}

impl Tab {
    pub(crate) fn add_module_script(&mut self, n: NodeId, ty: &str, parsed: bool) {
        let (src, text, is_async, base) = {
            let f = self.frame.borrow();
            let e = f.doc.el(n).unwrap();
            (e.attr("src").filter(|s| !s.trim().is_empty()).map(|s| f.resolve(s)), f.doc.text(n), e.attr("async").is_some() || !parsed, f.base_url())
        };
        if ty == "importmap" {
            let r = ImportMap::parse(&text, &base);
            match (&self.rt, r) { (Some(rt), Ok(m)) => rt.set_import_map(m), (_, Err(e)) => self.error(e), _ => {} }
            return;
        }
        let url = match src {
            Some(Some(u)) => { self.need(&u); u.to_string() }
            Some(None) => return,
            None => {
                // Inline modules get a made-up address that still resolves relative imports.
                self.graph.inline += 1;
                let mut u = base.clone();
                u.set_fragment(Some(&format!("inline-module-{}", self.graph.inline)));
                let p = prepare(&text, base.as_str(), true);
                self.store(u.to_string(), ModuleSource::Script(p.code), p.imports);
                u.to_string()
            }
        };
        // A pending module holds back the load event.
        self.outstanding += 1;
        if !is_async { self.scripts.push(Script { node: n, code: None, deferred: true, module: Some(url.clone()) }); }
        self.graph.waiting.push((Waiter::Script(n), url));
        self.check_graph();
    }

    /// Starts an `import()` call.
    pub(crate) fn import(&mut self, id: f64, base: &str, spec: &str) {
        let Some(rt) = &mut self.rt else { return };
        let url = Url::parse(base).ok().and_then(|b| rt.import_map().resolve(spec, &b));
        let Some(u) = url else {
            rt.finish_import(id, Err(&format!("Failed to resolve module specifier \"{spec}\"")));
            return;
        };
        self.need(&u);
        self.graph.waiting.push((Waiter::Import(id), u.to_string()));
        self.check_graph();
    }

    fn need(&mut self, u: &Url) {
        let key = u.to_string();
        if self.graph.modules.contains_key(&key) { return; }
        self.graph.modules.insert(key.clone(), State::Loading);
        let req = Request::get(u.clone(), Purpose::Fetch(self.url()));
        self.fetch(req, self.page, move |r| Msg::Module(key, analyse(r)));
    }

    fn store(&mut self, url: String, src: ModuleSource, imports: Vec<String>) {
        let Some(rt) = &self.rt else { return };
        rt.add_module(&url, src);
        let map = rt.import_map();
        // Unresolvable names are reported by the engine when it links the module.
        let deps: Vec<Url> = Url::parse(&url).ok().map(|b| imports.iter().filter_map(|i| map.resolve(i, &b)).collect()).unwrap_or_default();
        self.graph.modules.insert(url, State::Ready(deps.iter().map(Url::to_string).collect()));
        for d in &deps { self.need(d); }
    }

    pub(crate) fn module_loaded(&mut self, url: String, r: Result<(ModuleSource, Vec<String>), String>) {
        match r { Ok((src, imports)) => self.store(url, src, imports), Err(e) => { self.graph.modules.insert(url, State::Failed(e)); } }
        self.check_graph();
    }

    /// Releases scripts and `import()` calls whose graphs have arrived.
    fn check_graph(&mut self) {
        let page = self.page;
        while let Some((i, r)) = self.graph.waiting.iter().enumerate().find_map(|(i, w)| self.graph.finished(&w.1).map(|r| (i, r))) {
            let (w, url) = self.graph.waiting.remove(i);
            match w {
                Waiter::Script(n) => {
                    self.outstanding -= 1;
                    if let Err(e) = &r { self.error(e.clone()); }
                    match self.scripts.iter_mut().find(|s| s.node == n) {
                        Some(s) => { s.code = Some(None); if r.is_err() { s.module = Some(String::new()); } }
                        None => self.execute_module(n, if r.is_ok() { &url } else { "" }, true),
                    }
                }
                Waiter::Import(id) => { if let Some(rt) = &mut self.rt { rt.finish_import(id, r.as_ref().map(|_| url.as_str()).map_err(String::as_str)); } }
            }
            if self.page != page { return; }
        }
    }

    /// Runs a module script. An empty address means that its graph failed to load.
    pub(crate) fn execute_module(&mut self, n: NodeId, url: &str, external: bool) {
        if !url.is_empty() { if let Some(rt) = &mut self.rt { rt.run_module(url); } }
        if external || url.is_empty() { self.fire(Some(n), if url.is_empty() { "error" } else { "load" }, "{}"); }
        self.run_actions();
    }

    fn error(&mut self, e: String) { self.events.push(crate::Event::Console("error".into(), e)); }
}
