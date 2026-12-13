//! A loaded page: its DOM, stylesheets and images, and the cached results of styling and layout.
//!
//! Every stage redoes only what the recorded document changes can affect.
use crate::css::selector::MatchState;
use crate::css::{media_matches, parse_sheet, token::tokenize, FontFace, Media, Sheet};
use crate::dom::{Change, Changes, Document, NodeId, ROOT};
use crate::html::{parse_document, parse_fragment};
use crate::invalidate::{self, Marks};
use crate::layout::{build, layout_root, salvage, BuildInput, LBox};
use crate::paint::{paint, DisplayList, PaintInput};
use crate::style::{BgImage, Compiled, ComputedStyle, Cursor, Engine, Styles};
use gfx::font::{self, WebFont};
use gfx::picture::Picture;
use gfx::Rect;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Resource { Style(String), Image(String), Font(String) }

/// Rasterised inline SVGs, with everything besides their markup that affects how they look.
type SvgCache = RefCell<HashMap<NodeId, (SvgKey, Option<Arc<Picture>>)>>;
type SvgKey = (u32, u32, gfx::Color, Option<Rc<str>>, Option<Rc<str>>);

/// Time spent on rendering work, for `--stats`.
#[derive(Clone, Copy, Default, Debug)]
pub struct Stats { pub style: Duration, pub styles: u32, pub layout: Duration, pub layouts: u32, pub paint: Duration, pub paints: u32 }

type Focus = [Option<NodeId>; 3];

pub struct Frame {
    pub stats: Stats,
    pub doc: Document,
    pub url: Url,
    pub viewport: (f32, f32),
    pub state: MatchState,
    pub caret: usize,
    pub list: DisplayList,
    pub page_size: (f32, f32),
    pub styles: Styles,
    pub root: Option<LBox>,
    /// External stylesheets by URL; `None` marks one that failed to load.
    css: HashMap<String, Option<Rc<Sheet>>>,
    images: HashMap<String, Option<Arc<Picture>>>,
    requested: HashSet<Resource>,
    /// Sheets written in the page, by a hash of their text.
    inline_css: HashMap<u64, Rc<Sheet>>,
    svg: SvgCache,
    engine: Option<(Engine, Vec<*const Sheet>, Media)>,
    /// Constructed stylesheets, and which of them the document and shadow roots adopted.
    constructed: Vec<Rc<Sheet>>,
    adopted: HashMap<NodeId, Vec<Rc<Sheet>>>,
    /// Prepared sheets for shadow trees, by sheet.
    compiled: HashMap<*const Sheet, Rc<Compiled>>,
    shadow_engines: HashMap<Vec<*const Sheet>, Rc<Engine>>,
    shadows: HashMap<NodeId, Rc<Engine>>,
    /// Identifies this page's web fonts in the font system.
    font_scope: u32,
    faces: Vec<FontFace>,
    font_data: HashMap<String, Option<Arc<Vec<u8>>>>,
    installed: HashSet<usize>,
    base: RefCell<Option<(u64, Url, Url)>>,

    // What the cached styles, layout and display list were made from.
    styled: Option<(u64, Focus)>,
    /// The hovered, focused and active elements with their ancestors, as last styled.
    chains: [Vec<NodeId>; 3],
    sheets_seen: Option<(u64, usize, (f32, f32))>,
    css_count: usize,
    /// Elements whose boxes must be rebuilt, unless `rebuild` asks for all of them.
    dirty: HashSet<NodeId>,
    rebuild: bool,
    laid_out: Option<(f32, f32)>,
    /// Images that arrived since the last layout.
    arrived: HashSet<String>,
    repaint: bool,
    painted: (usize, Option<NodeId>),
    /// Restyled elements whose background images have not been requested yet.
    unscanned: Vec<NodeId>,
    scan_images: bool,
    scan_fonts: bool,
}

static NEXT_SCOPE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

impl Drop for Frame { fn drop(&mut self) { font::drop_scope(self.font_scope); } }

fn web_font(f: &FontFace) -> WebFont { WebFont { family: f.family.clone(), weight: f.weight, italic: f.italic, ranges: f.ranges.clone() } }
fn hash(s: &str) -> u64 { use std::hash::{Hash, Hasher}; let mut h = std::hash::DefaultHasher::new(); s.hash(&mut h); h.finish() }

impl Frame {
    pub fn new(html: &str, url: Url, viewport: (f32, f32)) -> Self {
        Frame {
            stats: Stats::default(), doc: parse_document(html), url, viewport, state: MatchState::default(), caret: 0, list: DisplayList::default(), page_size: viewport, styles: Styles::default(), root: None,
            css: HashMap::new(), images: HashMap::new(), requested: HashSet::new(), inline_css: HashMap::new(), svg: Default::default(), engine: None, constructed: vec![], adopted: HashMap::new(), compiled: HashMap::new(), shadow_engines: HashMap::new(), shadows: HashMap::new(),
            font_scope: NEXT_SCOPE.fetch_add(1, std::sync::atomic::Ordering::Relaxed), faces: vec![], font_data: HashMap::new(), installed: HashSet::new(), base: RefCell::new(None),
            styled: None, chains: Default::default(), sheets_seen: None, css_count: 0, dirty: HashSet::new(), rebuild: true, laid_out: None, arrived: HashSet::new(), repaint: true, painted: (0, None), unscanned: vec![], scan_images: true, scan_fonts: true,
        }
    }

    pub fn base_url(&self) -> Url {
        let v = self.doc.sheets_version;
        if let Some((seen, url, base)) = &*self.base.borrow() { if *seen == v && *url == self.url { return base.clone(); } }
        let b = self.doc.find_tag("base").and_then(|b| self.doc.attr(b, "href")).and_then(|h| self.url.join(h).ok()).unwrap_or_else(|| self.url.clone());
        *self.base.borrow_mut() = Some((v, self.url.clone(), b.clone()));
        b
    }
    pub fn resolve(&self, href: &str) -> Option<Url> { self.base_url().join(href.trim()).ok() }
    pub fn title(&self) -> Option<String> {
        let t = self.doc.descendants(ROOT).into_iter().find(|n| self.doc.tag(*n) == "title" && self.doc.closest(*n, &["svg"]).is_none())?;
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

    fn parsed(&mut self, text: &str) -> Rc<Sheet> { self.inline_css.entry(hash(text)).or_insert_with(|| Rc::new(parse_sheet(text))).clone() }

    /// All active sheets in cascade order, with imports before their importer.
    fn active_sheets(&mut self, root: NodeId, links: &HashMap<NodeId, String>, base: &Url) -> Vec<Rc<Sheet>> {
        let media = self.media();
        let mut out = vec![];
        for n in self.doc.descendants(root) {
            if let Some(u) = links.get(&n) { self.add_sheet(u, &mut out, 0); }
            if self.doc.tag(n) == "style" {
                if let Some(m) = self.doc.attr(n, "media") { if !m.trim().is_empty() && !media_matches(&tokenize(m), &media) { continue; } }
                let text = self.doc.text(n);
                let s = self.parsed(&text);
                for i in &s.imports { if let Ok(u) = base.join(i) { self.add_sheet(u.as_str(), &mut out, 1); } }
                out.push(s);
            }
        }
        out.extend(self.adopted.get(&root).into_iter().flatten().cloned());
        out
    }
    fn add_sheet(&self, url: &str, out: &mut Vec<Rc<Sheet>>, depth: usize) {
        if depth > 8 { return; }
        let Some(Some(s)) = self.css.get(url) else { return };
        if let Ok(b) = Url::parse(url) { for i in &s.imports { if let Ok(u) = b.join(i) { self.add_sheet(u.as_str(), out, depth + 1); } } }
        out.push(s.clone());
    }

    /// Resources the page needs that were not handed out before. `scroll` decides which lazy images count.
    pub fn take_requests(&mut self, scroll: f32) -> Vec<Resource> {
        let base = self.base_url();
        let mut want: Vec<Resource> = self.sheet_links(&base).into_iter().map(|l| Resource::Style(l.1)).collect();
        for s in self.inline_css.values() { want.extend(s.imports.iter().filter_map(|i| base.join(i).ok()).map(|u| Resource::Style(u.into()))); }
        for (u, s) in &self.css { if let (Some(s), Ok(b)) = (s, Url::parse(u)) { want.extend(s.imports.iter().filter_map(|i| b.join(i).ok()).map(|u| Resource::Style(u.into()))); } }
        if std::mem::take(&mut self.scan_images) {
            let lazy = |n: NodeId| self.doc.attr(n, "loading").is_some_and(|l| l.eq_ignore_ascii_case("lazy"));
            want.extend(self.doc.composed_descendants(ROOT).into_iter().filter(|n| !lazy(*n)).filter_map(|n| self.image_url(n, &base)).map(Resource::Image));
        }
        want.extend(self.lazy_images(scroll, &base));
        for n in std::mem::take(&mut self.unscanned) {
            let Some(s) = self.styles.get(&n) else { continue };
            for st in [Some(&s.own), s.before(), s.after()].into_iter().flatten() {
                for b in st.bg.iter().chain(&st.mask) { if let Some(BgImage::Url(u)) = &b.image { if let Ok(u) = base.join(u) { want.push(Resource::Image(u.into())); } } }
            }
        }
        if std::mem::take(&mut self.scan_fonts) { want.extend(self.needed_fonts(&base)); }
        want.into_iter().filter(|r| self.requested.insert(r.clone())).collect()
    }
    /// `loading=lazy` images within a few screens of the visible area.
    fn lazy_images(&self, scroll: f32, base: &Url) -> Vec<Resource> {
        let end = scroll + self.viewport.1 * 3.0;
        self.list.lazy.iter().filter(|(_, y)| *y < end).filter_map(|(n, _)| self.image_url(*n, base)).map(Resource::Image).collect()
    }
    /// Lazy images that scrolling brought near.
    pub fn take_lazy(&mut self, scroll: f32) -> Vec<Resource> {
        if self.list.lazy.is_empty() { return vec![]; }
        let base = self.base_url();
        self.lazy_images(scroll, &base).into_iter().filter(|r| self.requested.insert(r.clone())).collect()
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
            for i in [Some(&s.own), s.before(), s.after()].into_iter().flatten().map(|s| &s.i) {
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
        for s in self.styles.values() { for p in [s.before(), s.after()].into_iter().flatten() { chars.extend(p.content.iter().flat_map(|c| c.chars())); } }
        want.into_iter().filter(|i| { let r = &self.faces[*i].ranges; r.is_empty() || chars.iter().any(|c| font::in_ranges(r, *c)) })
            .filter_map(|i| base.join(&self.faces[i].url).ok()).map(|u| Resource::Font(u.into())).collect()
    }
    pub fn add_font(&mut self, url: &str, data: Option<Arc<Vec<u8>>>) {
        let base = self.base_url();
        // Faces in <style> blocks keep addresses as written, so store the data under that spelling.
        let keys: Vec<String> = self.faces.iter().filter(|f| base.join(&f.url).is_ok_and(|u| u.as_str() == url)).map(|f| f.url.clone()).collect();
        for k in keys { self.font_data.insert(k, data.clone()); }
        // Text must be measured again even where no style changed.
        self.css_count += 1;
        self.rebuild = true;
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
        self.css_count += 1;
    }
    pub fn add_image(&mut self, url: &str, image: Option<Arc<Picture>>) { self.images.insert(url.to_string(), image); self.arrived.insert(url.to_string()); }
    pub fn image_for(&self, n: NodeId) -> Option<Arc<Picture>> { self.images.get(&self.image_url(n, &self.base_url())?)?.clone() }
    /// Sets the constructed stylesheets of the document or a shadow root.
    pub fn adopt_sheets(&mut self, root: NodeId, sheets: &[usize]) { self.adopted.insert(root, sheets.iter().filter_map(|i| self.constructed.get(*i).cloned()).collect()); self.css_count += 1; }
    /// Parses the text of a constructed stylesheet and returns a number for `adopt_sheets`.
    pub fn construct_sheet(&mut self, css: &str) -> usize {
        let s = self.parsed(css);
        if let Some(i) = self.constructed.iter().position(|x| Rc::ptr_eq(x, &s)) { return i; }
        self.constructed.push(s);
        self.constructed.len() - 1
    }

    /// Forces a repaint, e.g. after an element scrolled.
    pub fn invalidate(&mut self) { self.repaint = true; }

    /// Rebuilds the rule sets if any stylesheet changed. Returns true if every element must be restyled.
    fn update_sheets(&mut self) -> bool {
        let key = (self.doc.sheets_version, self.css_count, self.viewport);
        if self.sheets_seen == Some(key) { return false; }
        self.sheets_seen = Some(key);
        let base = self.base_url();
        let links: HashMap<NodeId, String> = self.sheet_links(&base).into_iter().collect();
        let sheets = self.active_sheets(ROOT, &links, &base);
        let ids: Vec<*const Sheet> = sheets.iter().map(Rc::as_ptr).collect();
        let media = self.media();
        let mut all = false;
        if !self.engine.as_ref().is_some_and(|(_, i, m)| *i == ids && *m == media) {
            if self.engine.as_ref().is_some_and(|e| e.2 != media) { self.compiled.clear(); }
            self.engine = Some((Engine::new(&[Compiled::new(&sheets, media)], media), ids, media));
            let faces: Vec<FontFace> = sheets.iter().flat_map(|s| s.fonts.iter().cloned()).collect();
            if faces != self.faces { self.faces = faces; self.installed.clear(); self.scan_fonts = true; self.rebuild = true; font::drop_scope(self.font_scope); }
            all = true;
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
            let e = match self.shadow_engines.get(&ids).or_else(|| old.get(&ids)).filter(|e| e.media() == media) { Some(e) => e.clone(), None => {
                let parts: Vec<Rc<Compiled>> = sheets.iter().map(|s| self.compiled.entry(Rc::as_ptr(s)).or_insert_with(|| Compiled::new(std::slice::from_ref(s), media)).clone()).collect();
                Rc::new(Engine::new(&parts, media))
            } };
            self.shadow_engines.insert(ids, e.clone());
            // Only a component whose own sheets changed needs a full restyle.
            if !self.doc.changes.everything && !self.shadows.get(&r).is_some_and(|o| Rc::ptr_eq(o, &e)) { let h = self.doc.hosts[&r]; self.doc.changes.list.push(Change::Children(h)); }
            shadows.insert(r, e);
        }
        self.shadows = shadows;
        all
    }

    /// Brings only computed styles up to date, which is enough for most style queries.
    pub fn update_styles(&mut self) {
        let focus = [self.state.hover, self.state.focus, self.state.active];
        let current = self.sheets_seen == Some((self.doc.sheets_version, self.css_count, self.viewport));
        if current && self.styled == Some((self.doc.version, focus)) { return; }
        let t0 = Instant::now();
        let all = self.update_sheets();
        let changes = std::mem::replace(&mut self.doc.changes, Changes { list: vec![], everything: false });
        let everything = all || changes.everything || self.styled.is_none();
        let chains = focus.map(|n| invalidate::chain(&self.doc, n));
        // Elements that are no longer displayed must not keep a style from where they were.
        for c in &changes.list {
            // Content assigned to a slot replaces the slot's own.
            let host = match c { Change::Children(p) | Change::Slots(p) => Some(*p), Change::Attr { node, name, .. } if name == "slot" => self.doc.parent(*node), Change::Attr { node, name, .. } if name == "name" => self.doc.shadow_root_of(*node).map(|r| self.doc.hosts[&r]), _ => None };
            if let Some(r) = host.and_then(|p| self.doc.el(p)).and_then(|e| e.shadow) {
                for s in self.doc.descendants(r) { if self.doc.tag(s) == "slot" && !self.doc.assigned(s).is_empty() { for c in self.doc.children(s) { self.styles.clear(&self.doc, *c); } } }
            }
            match c {
                Change::Moved(n) => self.styles.clear(&self.doc, *n),
                Change::Slots(h) => for c in self.doc.children(*h) { self.styles.clear(&self.doc, *c); },
                Change::Attr { node, name, .. } if name == "slot" && self.doc.parent(*node).and_then(|p| self.doc.el(p)).is_some_and(|e| e.shadow.is_some()) => self.styles.clear(&self.doc, *node),
                Change::Attr { node, name, .. } if name == "name" && self.doc.tag(*node) == "slot" => if let Some(r) = self.doc.shadow_root_of(*node) { for c in self.doc.children(self.doc.hosts[&r]) { self.styles.clear(&self.doc, *c); } },
                _ => {}
            }
        }
        let engine = &self.engine.as_ref().unwrap().0;
        let marks = if everything { Marks { everything: true, ..Default::default() } } else {
            // Shared sheets only need to be looked at once.
            let mut features: Vec<&invalidate::Features> = engine.features().chain(self.shadow_engines.values().flat_map(|e| e.features())).collect();
            features.sort_unstable_by_key(|f| *f as *const _ as usize);
            features.dedup_by_key(|f| *f as *const _ as usize);
            let states: Vec<_> = ["hover", "focus", "active"].into_iter().zip(self.chains.iter().zip(&chains)).filter(|(_, (a, b))| a != b).map(|(k, (a, b))| (k, &a[..], &b[..])).collect();
            invalidate::collect(&self.doc, &changes.list, &states, &features)
        };
        if !marks.is_empty() {
            let changed = engine.restyle(&self.doc, &self.state, self.font_scope, &self.shadows, &marks, &mut self.styles);
            if !changed.is_empty() { self.scan_fonts = true; }
            self.unscanned.extend(&changed);
            self.dirty.extend(changed);
        }
        if changes.everything { self.rebuild = true; self.scan_images = true; }
        // Some edits change boxes without changing any style.
        for c in &changes.list {
            // A component's own children are displayed by boxes inside its shadow tree.
            let host = match c {
                Change::Children(p) | Change::Text(p) | Change::Slots(p) => Some(*p),
                Change::Attr { node, name, .. } if name == "slot" => self.doc.parent(*node),
                Change::Attr { node, name, .. } if name == "name" && self.doc.tag(*node) == "slot" => self.doc.shadow_root_of(*node).map(|r| self.doc.hosts[&r]),
                _ => None,
            };
            if let Some(p) = &host {
                if let Some(r) = self.doc.el(*p).and_then(|e| e.shadow) { self.dirty.extend(self.doc.descendants(r).into_iter().filter(|n| self.doc.tag(*n) == "slot")); }
            }
            match c {
                Change::Children(p) => {
                    self.scan_images = true;
                    self.scan_fonts = true;
                    self.dirty.insert(*p);
                    // Inserting an item renumbers its neighbours.
                    if self.doc.children(*p).iter().any(|c| self.doc.tag(*c) == "li") { self.dirty.extend(self.doc.children(*p)); }
                }
                Change::Text(p) => { self.scan_fonts = true; self.dirty.insert(*p); }
                Change::Moved(_) => {}
                Change::Slots(h) => { self.dirty.insert(*h); }
                Change::State(p, _) => { self.dirty.insert(*p); }
                Change::Attr { node, name, .. } => if !matches!(name.as_str(), "class" | "id" | "style") && !name.starts_with("data-") && !name.starts_with("aria-") {
                    if matches!(name.as_str(), "src" | "srcset" | "loading") { self.scan_images = true; }
                    self.dirty.insert(*node);
                },
            }
        }
        self.styled = Some((self.doc.version, focus));
        self.chains = chains;
        self.stats.style += t0.elapsed();
        self.stats.styles += 1;
    }

    /// Brings styles and layout up to date, which is all that scripts measuring elements need.
    pub fn update_layout(&mut self) {
        self.update_styles();
        if !self.arrived.is_empty() {
            let arrived = std::mem::take(&mut self.arrived);
            let base = self.base_url();
            self.repaint = true;
            for n in self.doc.composed_descendants(ROOT) { if self.image_url(n, &base).is_some_and(|u| arrived.contains(&u)) { self.dirty.insert(n); } }
        }
        if self.laid_out != Some(self.viewport) { self.rebuild = true; }
        if !self.rebuild && self.dirty.is_empty() && self.root.is_some() { return; }
        let t1 = Instant::now();
        let mut dirty = std::mem::take(&mut self.dirty);
        for n in dirty.iter().copied().collect::<Vec<_>>() { if self.doc.is_connected(n) { invalidate::mark_path(&self.doc, n, &mut dirty); } }
        // An SVG is redrawn when anything inside it changed.
        let old = if std::mem::take(&mut self.rebuild) { self.svg.borrow_mut().clear(); HashMap::new() } else {
            self.svg.borrow_mut().retain(|n, _| !dirty.contains(n));
            self.root.take().map(|r| salvage(r, &dirty)).unwrap_or_default()
        };
        let base = self.base_url();
        let find = |n: NodeId| -> Option<Arc<Picture>> { self.images.get(&self.image_url(n, &base)?)?.clone() };
        let mut root = build(&BuildInput { doc: &self.doc, styles: &self.styles, image: &find, old: RefCell::new(old) });
        self.page_size = match &mut root { Some(r) => layout_root(r, self.viewport.0, self.viewport.1), None => self.viewport };
        self.root = root;
        self.laid_out = Some(self.viewport);
        self.repaint = true;
        self.stats.layout += t1.elapsed();
        self.stats.layouts += 1;
    }

    /// Brings styles, layout and the display list up to date. Returns true if anything changed.
    pub fn update(&mut self) -> bool {
        self.update_layout();
        let key = (self.caret, self.state.focus);
        if !self.repaint && self.painted == key { return false; }
        self.repaint = false;
        self.painted = key;
        let t2 = Instant::now();
        let mut list = DisplayList::default();
        if let Some(r) = &self.root {
            let base = self.base_url();
            let editable = self.state.focus.filter(|n| self.is_text_field(*n));
            list = paint(r, &PaintInput {
                doc: &self.doc, styles: &self.styles,
                bg_image: &|u| match self.images.get(u) { Some(p) => p.clone(), None => self.images.get(base.join(u).ok()?.as_str())?.clone() },
                svg: &|n, s, w, h| self.render_svg(n, s, w, h),
                caret: editable.map(|n| (n, self.caret)), focus: self.state.focus, canvas: Rect::new(0.0, 0.0, self.page_size.0, self.page_size.1),
            });
        }
        self.list = list;
        self.stats.paint += t2.elapsed();
        self.stats.paints += 1;
        true
    }

    /// Recomputes everything from scratch and reports any difference from the current state. For testing.
    pub fn verify(&mut self) -> Result<(), String> {
        self.update();
        let describe = |f: &Frame| -> Vec<String> {
            let mut v = vec![format!("page {:?}", f.page_size)];
            for n in f.doc.composed_descendants(ROOT) {
                if f.doc.el(n).is_none() { continue; }
                let name = || format!("node {n} <{} class={:?}>", f.doc.tag(n), f.doc.attr(n, "class"));
                let s = f.styles.get(&n);
                v.push(format!("{} style {:?} {:?} {:?}", name(), s.map(|s| &s.own), s.and_then(|s| s.before()), s.and_then(|s| s.after())));
                v.push(format!("{} rect {:?}", name(), f.rect_of(n)));
            }
            v.extend(f.list.items.iter().map(|i| format!("{i:?}")));
            v
        };
        let quick = describe(self);
        let boxes = self.root.clone();
        self.doc.changes = Changes { list: vec![], everything: true };
        self.styles = Styles::default();
        self.styled = None;
        self.rebuild = true;
        self.repaint = true;
        self.update();
        let full = describe(self);
        match quick.iter().zip(&full).find(|(a, b)| !alike(a, b)) {
            Some((a, b)) => {
                // Show the first place where they part.
                let at = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count().saturating_sub(60);
                let cut = |s: &str| -> String { s.chars().take(80).chain(" ... ".chars()).chain(s.chars().skip(at).take(260)).collect() };
                // The first few in document order usually show where the trouble starts.
                let rects: Vec<String> = quick.iter().zip(&full).filter(|(a, b)| !alike(a, b) && a.contains(" rect ")).map(|(a, b)| format!("{a} / {}", b.split(" rect ").last().unwrap_or(""))).collect();
                let chain = |t: &str| t.split(' ').nth(1).and_then(|n| n.parse().ok()).map(|n: NodeId| invalidate::chain(&self.doc, Some(n)).iter().map(|n| format!("{n}:{}.{}[{}]", self.doc.tag(*n), self.doc.attr(*n, "class").unwrap_or(""), self.doc.attr(*n, "style").unwrap_or(""))).collect::<Vec<_>>().join(" < "));
                Err(format!("boxes: {}\n", boxes.zip(self.root.as_ref()).and_then(|(a, b)| a.diff(b)).unwrap_or_default()) + &format!("incremental: {}\nfull:        {}\nrects: {:#?}\nchain: {:?}", cut(a), cut(b), &rects[..rects.len().min(7)], rects.get(rects.len().min(7).wrapping_sub(1)).and_then(|r| chain(r))))
            }
            None if quick.len() != full.len() => Err(format!("{} items, expected {}", quick.len(), full.len())),
            None => Ok(()),
        }
    }

    fn render_svg(&self, n: NodeId, st: &ComputedStyle, w: f32, h: f32) -> Option<Arc<Picture>> {
        if w < 1.0 || h < 1.0 { return None; }
        let key: SvgKey = (w.to_bits(), h.to_bits(), st.i.color, st.i.fill.clone(), st.i.stroke.clone());
        if let Some((k, b)) = self.svg.borrow().get(&n) { if *k == key { return b.clone(); } }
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
        let b = Some(Picture::svg(src.replace("&nbsp;", " "), w.ceil() as u32, h.ceil() as u32));
        self.svg.borrow_mut().insert(n, (key, b.clone()));
        b
    }

    /// The topmost element at a page position. `scroll` converts it for fixed content.
    pub fn node_at(&self, x: f32, y: f32, scroll: (f32, f32)) -> Option<NodeId> {
        self.list.hits.iter().rev().find(|h| if h.fixed { h.rect.contains(x - scroll.0, y - scroll.1) } else { h.rect.contains(x, y) }).map(|h| h.node)
    }
    pub fn rect_of(&self, n: NodeId) -> Option<Rect> {
        let r = self.root.as_ref()?;
        let mut path = HashSet::new();
        invalidate::mark_path(&self.doc, n, &mut path);
        r.rect_in(n, r.x, r.y, &|b| path.contains(&b))
    }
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

/// Compares two descriptions, allowing for rounding differences in their numbers.
fn alike(a: &str, b: &str) -> bool {
    if a == b { return true; }
    let part = |c: char| !(c.is_ascii_digit() || c == '.' || c == '-');
    let (x, y): (Vec<&str>, Vec<&str>) = (a.split(part).collect(), b.split(part).collect());
    x.len() == y.len() && x.iter().zip(&y).all(|(x, y)| x == y || matches!((x.parse::<f64>(), y.parse::<f64>()), (Ok(x), Ok(y)) if (x - y).abs() < 0.02)) && a.chars().filter(|c| part(*c)).eq(b.chars().filter(|c| part(*c)))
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

#[cfg(test)]
#[path = "frame_tests.rs"]
mod tests;
