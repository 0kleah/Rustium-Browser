//! A loaded page: its DOM, stylesheets and images, and the cached results of styling and layout.
use crate::css::selector::MatchState;
use crate::css::{media_matches, parse_sheet, token::tokenize, FontFace, Media, Sheet};
use crate::dom::{Document, NodeId, ROOT};
use crate::html::{parse_document, parse_fragment};
use crate::layout::{build, layout_root, BuildInput, LBox};
use crate::paint::{paint, DisplayList, PaintInput};
use crate::style::{BgImage, ComputedStyle, Cursor, Engine, Styled};
use gfx::font::{self, WebFont};
use gfx::image::{decode_svg, Bitmap};
use gfx::Rect;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Resource { Style(String), Image(String), Font(String) }

type SvgCache = RefCell<HashMap<NodeId, (String, Option<Arc<Bitmap>>)>>;

pub struct Frame {
    pub doc: Document,
    pub url: Url,
    pub viewport: (f32, f32),
    pub state: MatchState,
    pub caret: usize,
    pub list: DisplayList,
    pub page_size: (f32, f32),
    pub styles: HashMap<NodeId, Styled>,
    pub root: Option<LBox>,
    /// External stylesheets by URL; `None` marks one that failed to load.
    css: HashMap<String, Option<Rc<Sheet>>>,
    images: HashMap<String, Option<Arc<Bitmap>>>,
    requested: HashSet<Resource>,
    inline_css: HashMap<String, Rc<Sheet>>,
    svg: SvgCache,
    engine: Option<(Engine, Vec<*const Sheet>, Media)>,
    done: Option<(u64, (f32, f32), [Option<NodeId>; 3], usize, usize)>,
    /// Bumped when a stylesheet or image arrives or an element scrolls.
    resources: usize,
    css_count: usize,
    /// Constructed stylesheets adopted by the document or a shadow root, as CSS text.
    adopted: HashMap<NodeId, Vec<String>>,
    shadow_engines: HashMap<Vec<*const Sheet>, Rc<Engine>>,
    /// Identifies this page's web fonts in the font system.
    font_scope: u32,
    faces: Vec<FontFace>,
    font_data: HashMap<String, Option<Arc<Vec<u8>>>>,
    installed: HashSet<usize>,
    styled: Option<(u64, (f32, f32), [Option<NodeId>; 3], usize)>,
    /// How long the last full update took.
    pub cost: Duration,
}

static NEXT_SCOPE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

impl Drop for Frame { fn drop(&mut self) { font::drop_scope(self.font_scope); } }

fn web_font(f: &FontFace) -> WebFont { WebFont { family: f.family.clone(), weight: f.weight, italic: f.italic, ranges: f.ranges.clone() } }

impl Frame {
    pub fn new(html: &str, url: Url, viewport: (f32, f32)) -> Self {
        Frame {
            doc: parse_document(html), url, viewport, state: MatchState::default(), caret: 0, list: DisplayList::default(), page_size: viewport, styles: HashMap::new(), root: None,
            css: HashMap::new(), images: HashMap::new(), requested: HashSet::new(), inline_css: HashMap::new(), svg: Default::default(), engine: None, done: None, resources: 0, css_count: 0, adopted: HashMap::new(), shadow_engines: HashMap::new(), font_scope: NEXT_SCOPE.fetch_add(1, std::sync::atomic::Ordering::Relaxed), faces: vec![], font_data: HashMap::new(), installed: HashSet::new(), styled: None, cost: Duration::ZERO,
        }
    }

    pub fn base_url(&self) -> Url {
        self.doc.find_tag("base").and_then(|b| self.doc.attr(b, "href")).and_then(|h| self.url.join(h).ok()).unwrap_or_else(|| self.url.clone())
    }
    pub fn resolve(&self, href: &str) -> Option<Url> { self.base_url().join(href.trim()).ok() }
    pub fn title(&self) -> Option<String> {
        let t = self.doc.descendants(ROOT).into_iter().find(|n| self.doc.tag(*n) == "title" && !self.doc.closest(*n, &["svg"]).is_some())?;
        let s = self.doc.text(t).split_whitespace().collect::<Vec<_>>().join(" ");
        (!s.is_empty()).then_some(s)
    }

    /// Stylesheet links that apply, in document order: (node, URL).
    fn sheet_links(&self, base: &Url) -> Vec<(NodeId, String)> {
        let media = self.media();
        self.doc.composed_descendants(ROOT).into_iter().filter(|n| self.doc.tag(*n) == "link").filter_map(|n| {
            let rel = self.doc.attr(n, "rel")?.to_ascii_lowercase();
            let mut rels = rel.split_ascii_whitespace();
            if !rels.clone().any(|r| r == "stylesheet") || rels.any(|r| r == "alternate") || self.doc.attr(n, "disabled").is_some() { return None; }
            if let Some(m) = self.doc.attr(n, "media") { if !m.trim().is_empty() && !media_matches(&tokenize(m), &media) { return None; } }
            Some((n, base.join(self.doc.attr(n, "href")?.trim()).ok()?.to_string()))
        }).collect()
    }
    fn media(&self) -> Media { Media { width: self.viewport.0, height: self.viewport.1, dark: false } }

    /// All active sheets in cascade order, with imports before their importer.
    fn active_sheets(&mut self, root: NodeId, links: &HashMap<NodeId, String>, base: &Url) -> Vec<Rc<Sheet>> {
        let media = self.media();
        let mut out = vec![];
        for n in self.doc.descendants(root) {
            if let Some(u) = links.get(&n) { self.add_sheet(u, &mut out, 0); }
            if self.doc.tag(n) == "style" {
                if let Some(m) = self.doc.attr(n, "media") { if !m.trim().is_empty() && !media_matches(&tokenize(m), &media) { continue; } }
                let text = self.doc.text(n);
                let s = self.inline_css.entry(text).or_insert_with_key(|t| Rc::new(parse_sheet(t))).clone();
                for i in &s.imports { if let Ok(u) = base.join(i) { self.add_sheet(u.as_str(), &mut out, 1); } }
                out.push(s);
            }
        }
        for t in self.adopted.get(&root).into_iter().flatten() {
            out.push(match self.inline_css.get(t) { Some(s) => s.clone(), None => self.inline_css.entry(t.clone()).or_insert(Rc::new(parse_sheet(t))).clone() });
        }
        out
    }
    fn add_sheet(&self, url: &str, out: &mut Vec<Rc<Sheet>>, depth: usize) {
        if depth > 8 { return; }
        let Some(Some(s)) = self.css.get(url) else { return };
        if let Ok(b) = Url::parse(url) { for i in &s.imports { if let Ok(u) = b.join(i) { self.add_sheet(u.as_str(), out, depth + 1); } } }
        out.push(s.clone());
    }

    /// Resources the page needs that were not handed out before.
    pub fn take_requests(&mut self) -> Vec<Resource> {
        let base = self.base_url();
        let mut want: Vec<Resource> = self.sheet_links(&base).into_iter().map(|l| Resource::Style(l.1)).collect();
        for s in self.inline_css.values() { want.extend(s.imports.iter().filter_map(|i| base.join(i).ok()).map(|u| Resource::Style(u.into()))); }
        for (u, s) in &self.css { if let (Some(s), Ok(b)) = (s, Url::parse(u)) { want.extend(s.imports.iter().filter_map(|i| b.join(i).ok()).map(|u| Resource::Style(u.into()))); } }
        for n in self.doc.composed_descendants(ROOT) {
            if let Some(u) = self.image_url(n, &base) { want.push(Resource::Image(u)); }
        }
        for s in self.styles.values() {
            for st in [Some(&s.own), s.before.as_ref(), s.after.as_ref()].into_iter().flatten() {
                for b in st.bg.iter().chain(&st.mask) { if let Some(BgImage::Url(u)) = &b.image { if let Ok(u) = base.join(u) { want.push(Resource::Image(u.into())); } } }
            }
        }
        want.extend(self.needed_fonts(&base));
        want.into_iter().filter(|r| self.requested.insert(r.clone())).collect()
    }

    fn install_fonts(&mut self) {
        for (i, f) in self.faces.iter().enumerate() {
            let Some(Some(d)) = self.font_data.get(&f.url) else { continue };
            if self.installed.insert(i) { font::add_web_font(self.font_scope, web_font(f), d.clone()); }
        }
    }

    /// Addresses of declared fonts that the page's styles and characters actually call for.
    fn needed_fonts(&self, base: &Url) -> Vec<Resource> {
        if self.faces.iter().all(|f| self.font_data.contains_key(&f.url)) { return vec![]; }
        let mut seen = HashSet::new();
        let mut want: HashSet<usize> = HashSet::new();
        let declared: Vec<WebFont> = self.faces.iter().map(web_font).collect();
        for s in self.styles.values() {
            for i in [Some(&s.own), s.before.as_ref(), s.after.as_ref()].into_iter().flatten().map(|s| &s.i) {
                if !seen.insert((Rc::as_ptr(&i.families), i.weight, i.italic)) { continue; }
                for fam in i.families.iter() {
                    let Some(best) = font::best_match(declared.iter().filter(|d| d.family.eq_ignore_ascii_case(fam)), i.weight, i.italic) else { continue };
                    want.extend(declared.iter().enumerate().filter(|(_, d)| d.family.eq_ignore_ascii_case(fam) && d.weight == best.weight && d.italic == best.italic).map(|(i, _)| i));
                }
            }
        }
        want.retain(|i| !self.font_data.contains_key(&self.faces[*i].url));
        if want.is_empty() { return vec![]; }
        let mut chars: HashSet<char> = HashSet::new();
        for n in &self.doc.nodes { if let crate::dom::NodeData::Text(t) = &n.data { chars.extend(t.chars()); } }
        for s in self.styles.values() { for p in [&s.before, &s.after].into_iter().flatten() { chars.extend(p.content.iter().flat_map(|c| c.chars())); } }
        want.into_iter().filter(|i| { let r = &self.faces[*i].ranges; r.is_empty() || chars.iter().any(|c| font::in_ranges(r, *c)) })
            .filter_map(|i| base.join(&self.faces[i].url).ok()).map(|u| Resource::Font(u.into())).collect()
    }
    pub fn add_font(&mut self, url: &str, data: Option<Arc<Vec<u8>>>) {
        let base = self.base_url();
        // Faces in <style> blocks keep addresses as written, so store the data under that spelling.
        let keys: Vec<String> = self.faces.iter().filter(|f| base.join(&f.url).is_ok_and(|u| u.as_str() == url)).map(|f| f.url.clone()).collect();
        for k in keys { self.font_data.insert(k, data.clone()); }
        self.resources += 1;
        self.css_count += 1;
    }

    fn image_url(&self, n: NodeId, base: &Url) -> Option<String> {
        let e = self.doc.el(n)?;
        if e.tag != "img" && !(e.tag == "input" && e.attr("type") == Some("image")) { return None; }
        let src = e.attr("src").filter(|s| !s.trim().is_empty()).map(str::to_string).or_else(|| e.attr("srcset")?.split_whitespace().next().map(|s| s.trim_end_matches(',').to_string()))?;
        Some(base.join(src.trim()).ok()?.into())
    }

    /// Stores a stylesheet. `url(...)` references are made absolute against the sheet's own address.
    pub fn add_style(&mut self, url: &str, text: Option<&str>) {
        let sheet = text.map(|t| { let mut s = parse_sheet(t); if let Ok(b) = Url::parse(url) { absolutize(&mut s, &b); } Rc::new(s) });
        self.css.insert(url.to_string(), sheet);
        self.resources += 1;
        self.css_count += 1;
    }
    pub fn add_image(&mut self, url: &str, image: Option<Arc<Bitmap>>) { self.images.insert(url.to_string(), image); self.resources += 1; }
    pub fn image_for(&self, n: NodeId) -> Option<Arc<Bitmap>> { self.images.get(&self.image_url(n, &self.base_url())?)?.clone() }

    /// Sets the constructed stylesheets of the document or a shadow root.
    pub fn adopt_sheets(&mut self, root: NodeId, css: Vec<String>) { self.adopted.insert(root, css); self.css_count += 1; self.resources += 1; }

    /// Forces a repaint, e.g. after an element scrolled.
    pub fn invalidate(&mut self) { self.resources += 1; }

    /// Brings only computed styles up to date, which is enough for most style queries.
    pub fn update_styles(&mut self) {
        let key = (self.doc.version, self.viewport, [self.state.hover, self.state.focus, self.state.active], self.css_count);
        if self.styled.as_ref() == Some(&key) { return; }
        let base = self.base_url();
        let links: HashMap<NodeId, String> = self.sheet_links(&base).into_iter().collect();
        let sheets = self.active_sheets(ROOT, &links, &base);
        let ids: Vec<*const Sheet> = sheets.iter().map(Rc::as_ptr).collect();
        let media = self.media();
        if !self.engine.as_ref().is_some_and(|(_, i, m)| *i == ids && *m == media) { 
            self.engine = Some((Engine::new(&sheets, media), ids, media));
            let faces: Vec<FontFace> = sheets.iter().flat_map(|s| s.fonts.iter().cloned()).collect();
            if faces != self.faces { self.faces = faces; self.installed.clear(); font::drop_scope(self.font_scope); }
        }
        self.install_fonts();
        // Components of the same kind share their sheets, so they can share an engine too.
        let mut shadows = HashMap::new();
        let old = std::mem::take(&mut self.shadow_engines);
        let mut roots: Vec<NodeId> = self.doc.hosts.iter().filter(|(_, h)| self.doc.is_connected(**h)).map(|(r, _)| *r).collect();
        roots.sort_unstable();
        for r in roots {
            let sheets = self.active_sheets(r, &links, &base);
            let ids: Vec<*const Sheet> = sheets.iter().map(Rc::as_ptr).collect();
            let e = match self.shadow_engines.get(&ids).or_else(|| old.get(&ids)).filter(|e| e.media() == media) { Some(e) => e.clone(), None => Rc::new(Engine::new(&sheets, media)) };
            self.shadow_engines.insert(ids, e.clone());
            shadows.insert(r, e);
        }
        self.styles = self.engine.as_ref().unwrap().0.style_tree(&self.doc, &self.state, self.font_scope, &shadows);
        self.styled = Some(key);
    }

    /// Brings styles, layout and the display list up to date. Returns true if anything changed.
    pub fn update(&mut self) -> bool {
        let key = (self.doc.version, self.viewport, [self.state.hover, self.state.focus, self.state.active], self.caret, self.resources);
        if self.done.as_ref() == Some(&key) { return false; }
        if let Some(d) = &self.done {
            // Skip hover-only restyles on pages too heavy to restyle on every mouse move.
            let hover_only = (d.0, d.1, d.3, d.4) == (key.0, key.1, key.3, key.4) && d.2[1] == key.2[1];
            if hover_only && self.cost > Duration::from_millis(40) { return false; }
        }
        let t0 = Instant::now();
        self.update_styles();
        let base = self.base_url();
        let find = |n: NodeId| -> Option<Arc<Bitmap>> { self.images.get(&self.image_url(n, &base)?)?.clone() };
        let size = |n: NodeId| find(n).map(|b| (b.width as f32, b.height as f32));
        let mut root = build(&BuildInput { doc: &self.doc, styles: &self.styles, image_size: &size });
        let mut list = DisplayList::default();
        let mut page_size = self.viewport;
        if let Some(r) = &mut root {
            page_size = layout_root(r, self.viewport.0, self.viewport.1);
            let editable = self.state.focus.filter(|n| self.is_text_field(*n));
            list = paint(r, &PaintInput {
                doc: &self.doc, styles: &self.styles, image: &find,
                bg_image: &|u| self.images.get(base.join(u).ok()?.as_str())?.clone(),
                svg: &|n, s, w, h| self.render_svg(n, s, w, h),
                caret: editable.map(|n| (n, self.caret)), focus: self.state.focus, canvas: Rect::new(0.0, 0.0, page_size.0, page_size.1),
            });
        }
        self.list = list;
        self.page_size = page_size;
        self.root = root;
        self.cost = t0.elapsed();
        self.done = Some(key);
        true
    }

    fn render_svg(&self, n: NodeId, st: &ComputedStyle, w: f32, h: f32) -> Option<Arc<Bitmap>> {
        if w < 1.0 || h < 1.0 { return None; }
        let mut src = self.doc.outer_html(n);
        // Pull in symbols that live in another <svg> on the page.
        let mut extra = String::new();
        for d in self.doc.descendants(n).into_iter().filter(|d| self.doc.tag(*d) == "use") {
            let href = self.doc.attr(d, "href").or_else(|| self.doc.attr(d, "xlink:href")).and_then(|h| h.strip_prefix('#'));
            if let Some(t) = href.and_then(|h| self.doc.by_id(h)).filter(|t| !self.doc.is_ancestor(n, *t)) { extra.push_str(&self.doc.outer_html(t)); }
        }
        let hex = |c: gfx::Color| format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b);
        let mut attrs = format!(" color=\"{}\"", hex(st.i.color));
        for (k, v) in [("fill", &st.i.fill), ("stroke", &st.i.stroke)] {
            if let Some(v) = v { if self.doc.attr(n, k).is_none() && !v.contains(['"', '<', '&']) { attrs.push_str(&format!(" {k}=\"{v}\"")); } }
        }
        if self.doc.attr(n, "xmlns").is_none() { attrs.push_str(" xmlns=\"http://www.w3.org/2000/svg\""); }
        if self.doc.attr(n, "xmlns:xlink").is_none() { attrs.push_str(" xmlns:xlink=\"http://www.w3.org/1999/xlink\""); }
        for a in ["width", "height"] { if self.doc.attr(n, a).is_none() { attrs.push_str(&format!(" {a}=\"{}\"", if a == "width" { w } else { h })); } }
        // The HTML parser lowercases names, but SVG is case sensitive.
        for name in ["viewBox", "preserveAspectRatio", "linearGradient", "radialGradient", "gradientUnits", "gradientTransform", "clipPath", "clipPathUnits", "patternUnits", "patternTransform", "maskUnits",
            "stdDeviation", "feGaussianBlur", "feOffset", "feColorMatrix", "feBlend", "feFlood", "feComposite", "filterUnits", "textPath", "foreignObject", "patternContentUnits", "markerWidth", "markerHeight", "refX", "refY"] {
            let low = name.to_ascii_lowercase();
            for (a, b) in [(" ", "="), ("<", ""), ("</", "")] { src = src.replace(&format!("{a}{low}{b}"), &format!("{a}{name}{b}")); extra = extra.replace(&format!("{a}{low}{b}"), &format!("{a}{name}{b}")); }
        }
        let open = src.find('>')?;
        src = format!("<svg{attrs}{}><defs>{extra}</defs>{}", &src[4..open], &src[open + 1..]);
        let key = format!("{w}x{h}{src}");
        if let Some((k, b)) = self.svg.borrow().get(&n) { if *k == key { return b.clone(); } }
        let b = decode_svg(src.replace("&nbsp;", " ").as_bytes(), Some((w * 2.0, h * 2.0)));
        self.svg.borrow_mut().insert(n, (key, b.clone()));
        b
    }

    /// The topmost element at a page position. `scroll` converts it for fixed content.
    pub fn node_at(&self, x: f32, y: f32, scroll: (f32, f32)) -> Option<NodeId> {
        self.list.hits.iter().rev().find(|h| if h.fixed { h.rect.contains(x - scroll.0, y - scroll.1) } else { h.rect.contains(x, y) }).map(|h| h.node)
    }
    pub fn rect_of(&self, n: NodeId) -> Option<Rect> { let r = self.root.as_ref()?; r.rect_of(n, r.x, r.y) }
    pub fn link_at(&self, n: NodeId) -> Option<(NodeId, Url)> {
        let a = self.doc.closest(n, &["a", "area"])?;
        Some((a, self.resolve(self.doc.attr(a, "href")?)?))
    }
    pub fn cursor(&self, n: NodeId) -> Cursor { self.styles.get(&n).map_or(Cursor::Auto, |s| s.own.i.cursor) }
    pub fn is_text_field(&self, n: NodeId) -> bool {
        let Some(e) = self.doc.el(n) else { return false };
        if e.attr("disabled").is_some() || e.attr("readonly").is_some() { return false; }
        e.tag == "textarea" || (e.tag == "input" && !matches!(e.attr("type").unwrap_or("text").to_ascii_lowercase().as_str(), "submit" | "button" | "reset" | "checkbox" | "radio" | "file" | "image" | "hidden" | "range" | "color"))
    }

    /// Scrolls the innermost scrollable ancestor of `n`. Returns false if none can move.
    pub fn scroll_element(&mut self, n: NodeId, dy: f32) -> bool {
        let Some(root) = &self.root else { return false };
        let mut cur = Some(n);
        while let Some(c) = cur {
            let max = root.find(c, 0.0, 0.0).map_or(0.0, |(b, _, _)| b.max_scroll());
            if max > 0.0 && !matches!(self.doc.tag(c), "html" | "body") {
                let e = self.doc.el_mut(c).unwrap();
                let new = (e.scroll_top.min(max) + dy).clamp(0.0, max);
                if new != e.scroll_top { e.scroll_top = new; self.invalidate(); return true; }
            }
            cur = self.doc.parent(c);
        }
        false
    }

    pub fn set_inner_html(&mut self, n: NodeId, html: &str) {
        self.doc.set_text(n, "");
        let f = parse_fragment(&mut self.doc, html);
        self.doc.append(n, f);
    }
}

fn absolutize(s: &mut Sheet, base: &Url) {
    use crate::css::token::Tok;
    fn fix(t: &[Tok], base: &Url) -> Vec<Tok> {
        t.iter().map(|t| match t {
            Tok::Url(u) if !u.starts_with('#') => Tok::Url(base.join(u).map(String::from).unwrap_or_else(|_| u.to_string()).into()),
            Tok::Func(n, a) => Tok::Func(n.clone(), Rc::new(fix(a, base))),
            t => t.clone(),
        }).collect()
    }
    fn has(t: &[Tok]) -> bool { t.iter().any(|t| match t { Tok::Url(_) => true, Tok::Func(_, a) => has(a), _ => false }) }
    for f in &mut s.fonts { if let Ok(u) = base.join(&f.url) { f.url = u.into(); } }
    for r in &mut s.rules {
        if !r.decls.iter().any(|d| has(&d.value)) { continue; }
        let mut d = (*r.decls).clone();
        for d in &mut d { if has(&d.value) { d.value = Rc::new(fix(&d.value, base)); } }
        r.decls = Rc::new(d);
    }
}
