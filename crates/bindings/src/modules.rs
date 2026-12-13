//! JavaScript modules.
//!
//! The engine asks for imported modules synchronously, but fetching takes time. So the tab first
//! fetches every module a script can reach, and only then evaluates it with everything at hand.
//! `import()` calls are rewritten to go through the same path instead of the engine's own loader.
use boa_engine::ast::expression::ImportCall;
use boa_engine::ast::scope::Scope;
use boa_engine::ast::visitor::{VisitWith, Visitor};
use boa_engine::ast::Spanned;
use boa_engine::interner::Interner;
use boa_engine::module::{Module, ModuleLoader, ModuleRequest, Referrer};
use boa_engine::parser::Parser;
use boa_engine::{js_string, Context, JsNativeError, JsObject, JsResult, JsString, Source};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::path::Path;
use std::rc::Rc;
use url::Url;

/// Source that is ready to run, and the modules it statically imports.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prepared { pub code: String, pub imports: Vec<String> }

/// The function `import()` calls are redirected to; see `dom.js`.
const IMPORT_HOOK: &str = "__rustium_import";

struct Calls(Vec<(u32, u32)>);
impl<'a> Visitor<'a> for Calls {
    type BreakTy = ();
    fn visit_import_call(&mut self, node: &'a ImportCall) -> ControlFlow<()> {
        let p = node.span().start();
        self.0.push((p.line_number(), p.column_number()));
        node.visit_with(self)
    }
}

/// Analyses a script or module loaded from `base`. Syntax errors are left for the engine to report.
/// This is slow for large files, so it runs on a worker thread.
pub fn prepare(src: &str, base: &str, module: bool) -> Prepared {
    // A parser bug must not leave the page waiting for a result forever.
    std::panic::catch_unwind(|| analyse(src, base, module)).unwrap_or_else(|_| Prepared { code: src.to_string(), imports: vec![] })
}

fn analyse(src: &str, base: &str, module: bool) -> Prepared {
    let plain = || Prepared { code: src.to_string(), imports: vec![] };
    let dynamic = src.match_indices("import").any(|(i, _)| src[i + 6..].trim_start().starts_with(['(', '/']));
    if !module && !dynamic { return plain(); }
    let mut names = Interner::default();
    let mut parser = Parser::new(Source::from_bytes(src));
    let mut calls = Calls(vec![]);
    let mut imports = vec![];
    if module {
        let Ok(m) = parser.parse_module(&Scope::new_global(), &mut names) else { return plain() };
        imports = m.items().requests().into_iter().filter_map(|s| names.resolve(s)).map(|s| s.to_string()).collect();
        let _ = m.items().visit_with(&mut calls);
    } else {
        let Ok(s) = parser.parse_script(&Scope::new_global(), &mut names) else { return plain() };
        let _ = s.statements().visit_with(&mut calls);
    }
    Prepared { code: redirect(src, base, calls.0), imports }
}

/// Replaces the `import` keyword at each (line, column) with a call that remembers the base address.
fn redirect(src: &str, base: &str, mut at: Vec<(u32, u32)>) -> String {
    if at.is_empty() { return src.to_string(); }
    at.sort_unstable();
    at.dedup();
    let hook = format!("{IMPORT_HOOK}({})", serde_json::Value::from(base));
    let mut out = String::with_capacity(src.len() + at.len() * hook.len());
    let (mut line, mut col, mut next, mut copied, mut prev) = (1u32, 1u32, 0, 0, '\0');
    for (i, c) in src.char_indices() {
        if next == at.len() { break; }
        if (line, col) == at[next] && !(c == '\n' && prev == '\r') {
            next += 1;
            if src[i..].starts_with("import") {
                out.push_str(&src[copied..i]);
                out.push_str(&hook);
                copied = i + 6;
            }
        }
        match c {
            '\n' if prev == '\r' => {}
            '\n' | '\r' | '\u{2028}' | '\u{2029}' => { line += 1; col = 1; }
            _ => col += 1,
        }
        prev = c;
    }
    out.push_str(&src[copied..]);
    out
}

/// The contents of `<script type=importmap>`.
#[derive(Clone, Debug, Default)]
pub struct ImportMap { imports: Vec<(String, Option<Url>)>, scopes: Vec<(String, Vec<(String, Option<Url>)>)> }

impl ImportMap {
    pub fn parse(json: &str, base: &Url) -> Result<Self, String> {
        let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("Invalid import map: {e}"))?;
        // Keys that look like addresses are compared in resolved form.
        let key = |k: &str| resolve_address(k, base).map(String::from).unwrap_or_else(|| k.to_string());
        let table = |v: &serde_json::Value| -> Vec<(String, Option<Url>)> {
            let mut t: Vec<_> = v.as_object().into_iter().flatten().map(|(k, v)| (key(k), v.as_str().and_then(|s| resolve_address(s, base)))).collect();
            t.sort_by_key(|e| std::cmp::Reverse(e.0.len()));
            t
        };
        let mut scopes: Vec<_> = v["scopes"].as_object().into_iter().flatten().map(|(k, v)| (base.join(k).map(String::from).unwrap_or_default(), table(v))).collect();
        scopes.sort_by_key(|e| std::cmp::Reverse(e.0.len()));
        Ok(ImportMap { imports: table(&v["imports"]), scopes })
    }

    /// Turns the text of an import into an address. `None` if it is a bare name the map lacks.
    pub fn resolve(&self, spec: &str, base: &Url) -> Option<Url> {
        let address = resolve_address(spec, base);
        let name = address.as_ref().map_or(spec, |u| u.as_str());
        let scoped = self.scopes.iter().filter(|(s, _)| base.as_str() == s || (s.ends_with('/') && base.as_str().starts_with(s.as_str()))).map(|s| &s.1);
        for table in scoped.chain([&self.imports]) {
            for (k, v) in table {
                if k == name { return v.clone(); }
                // "lib/" maps everything below it.
                if k.ends_with('/') { if let Some(rest) = name.strip_prefix(k.as_str()) { return v.as_ref()?.join(rest).ok(); } }
            }
        }
        address
    }
}

fn resolve_address(s: &str, base: &Url) -> Option<Url> {
    if s.starts_with('/') || s.starts_with("./") || s.starts_with("../") { base.join(s).ok() } else { Url::parse(s).ok() }
}

/// What a fetched module turned out to be.
#[derive(Clone, Debug, PartialEq)]
pub enum ModuleSource { Script(String), Json(String) }

/// Hands the engine modules that were fetched beforehand. It never touches the network or the disk.
#[derive(Default)]
pub struct Loader { sources: RefCell<HashMap<String, ModuleSource>>, modules: RefCell<HashMap<String, Module>>, pub map: RefCell<ImportMap> }

impl Loader {
    /// True if this page has not used any modules.
    pub fn is_empty(&self) -> bool { self.modules.borrow().is_empty() && self.sources.borrow().is_empty() }
    pub fn add(&self, url: &str, src: ModuleSource) { self.sources.borrow_mut().entry(url.to_string()).or_insert(src); }

    fn get(&self, spec: &str, base: &str, cx: &mut Context) -> JsResult<Module> {
        let fail = |m: String| JsNativeError::typ().with_message(m);
        let url = Url::parse(base).ok().and_then(|b| self.map.borrow().resolve(spec, &b)).ok_or_else(|| fail(format!("Failed to resolve module specifier \"{spec}\"")))?;
        if let Some(m) = self.modules.borrow().get(url.as_str()) { return Ok(m.clone()); }
        let src = self.sources.borrow_mut().remove(url.as_str()).ok_or_else(|| fail(format!("Failed to load module {url}")))?;
        let m = match src {
            ModuleSource::Script(s) => Module::parse(Source::from_bytes(&s).with_path(Path::new(url.as_str())), None, cx)?,
            ModuleSource::Json(s) => Module::parse_json(JsString::from(s.as_str()), cx)?,
        };
        self.modules.borrow_mut().insert(url.into(), m.clone());
        Ok(m)
    }
}

impl ModuleLoader for Loader {
    async fn load_imported_module(self: Rc<Self>, referrer: Referrer, request: ModuleRequest, cx: &RefCell<&mut Context>) -> JsResult<Module> {
        let spec = request.specifier().to_std_string_escaped();
        // Only the import hook imports without a referrer, and it passes full addresses.
        let base = referrer.path().and_then(|p| p.to_str()).unwrap_or("about:blank").to_string();
        self.get(&spec, &base, &mut cx.borrow_mut())
    }
    fn init_import_meta(self: Rc<Self>, meta: &JsObject, module: &Module, cx: &mut Context) {
        if let Some(p) = module.path().and_then(|p| p.to_str()) { let _ = meta.create_data_property_or_throw(js_string!("url"), js_string!(p), cx); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test] fn finds_and_redirects_imports() {
        let p = prepare("import a from './a.js'; export * from \"b\";\r\nconst s = \"import('no')\"; /* import('no') */\nlet \u{1F600}x = 1;\n\u{e9}(() => import('./c.js')); x / import(`d`) / 2", "https://h/m.js", true);
        assert!(p.imports.is_empty() && !p.code.contains("__rustium"), "invalid source is left alone");
        let p = prepare("import a from './a.js'; export * from \"b\";\r\nconst s = \"import('no') \u{1F600}\"; /* import('no') */ let r = /import('x')/;\n(() => import('./c.js')); 4 / import (`d`) / 2", "https://h/m.js", true);
        assert_eq!(p.imports, ["./a.js", "b"]);
        assert_eq!(p.code.matches("__rustium_import(\"https://h/m.js\")").count(), 2, "{}", p.code);
        assert!(p.code.contains("\"import('no') \u{1F600}\"") && p.code.contains("/import('x')/") && p.code.contains("__rustium_import(\"https://h/m.js\") (`d`)"));
        let p = prepare("f(import('x').then(y => import(y)))", "b", false);
        assert_eq!(p.code, "f(__rustium_import(\"b\")('x').then(y => __rustium_import(\"b\")(y)))");
        assert_eq!(prepare("a(", "b", false).code, "a(");
    }
    #[test] fn import_maps() {
        let base = Url::parse("https://h/dir/page").unwrap();
        let m = ImportMap::parse(r#"{"imports":{"vue":"/v.js","lib/":"./lib/","lib/x":"/special.js","/old.js":"/new.js"},"scopes":{"/admin/":{"vue":"/v2.js"}}}"#, &base).unwrap();
        let r = |s: &str, b: &Url| m.resolve(s, b).map(String::from);
        for (s, want) in [("vue", "https://h/v.js"), ("lib/a/b.js", "https://h/dir/lib/a/b.js"), ("lib/x", "https://h/special.js"), ("/old.js", "https://h/new.js"), ("./z.js", "https://h/dir/z.js"), ("https://o/p.js", "https://o/p.js")] { assert_eq!(r(s, &base).as_deref(), Some(want), "{s}"); }
        assert_eq!(r("react", &base), None);
        assert_eq!(r("vue", &Url::parse("https://h/admin/a.js").unwrap()).as_deref(), Some("https://h/v2.js"));
        assert!(ImportMap::parse("{", &base).is_err());
    }
}
