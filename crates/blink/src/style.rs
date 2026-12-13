//! The cascade: matches rules to elements and computes final property values.
use crate::css::selector::{Comb, MatchState, Pseudo, Selector, Simple};
use crate::css::token::{intern, split, to_css, tokenize, trim, Tok};
use crate::css::values::{attr_color, color, number, Len, Units};
use crate::css::{media_matches, parse_decls, parse_sheet, Decl, Media, Sheet};
use crate::dom::{Document, NodeId, ROOT};
use crate::invalidate::{overlap, own_bits, Features, Marks};
use gfx::font::FontKey;
use gfx::Color;
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display { None, Contents, Block, FlowRoot, Inline, InlineBlock, ListItem, Flex, InlineFlex, Grid, InlineGrid, Table, InlineTable, RowGroup, Row, Cell, Caption, Column }
impl Display {
    pub fn is_inline(self) -> bool { matches!(self, Display::Inline | Display::InlineBlock | Display::InlineFlex | Display::InlineGrid | Display::InlineTable) }
    fn blockify(self) -> Display {
        match self {
            Display::Inline | Display::InlineBlock | Display::RowGroup | Display::Row | Display::Cell | Display::Caption | Display::Column => Display::Block,
            Display::InlineFlex => Display::Flex, Display::InlineGrid => Display::Grid, Display::InlineTable => Display::Table,
            d => d,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Position { Static, Relative, Absolute, Fixed, Sticky }
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Float { None, Left, Right }
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum BorderStyle { None, Solid, Dashed, Dotted, Double, Inset, Outset }
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Overflow { Visible, Hidden, Scroll }
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum TextAlign { Start, Left, Center, Right, End, Justify, BlockCenter }
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Transform { None, Upper, Lower, Capitalize }
#[derive(Clone, Copy, Debug, PartialEq)] pub enum LineHeight { Normal, Num(f32), Px(f32) }
#[derive(Clone, Copy, Debug, PartialEq)] pub enum VAlign { Baseline, Sub, Super, Top, Middle, Bottom, TextTop, TextBottom, Px(f32) }
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Align { Auto, Normal, Start, End, Center, Stretch, Baseline, Between, Around, Evenly }
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum ObjectFit { Fill, Contain, Cover, None, ScaleDown }
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Cursor { Auto, Default, Pointer, Text }
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct WhiteSpace { pub collapse: bool, pub newlines: bool, pub wrap: bool }

#[derive(Clone, Debug, PartialEq)]
pub enum Track { Len(Len), Fr(f32), Auto, MinMax(Box<Track>, Box<Track>) }
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Template { pub tracks: Vec<Track>, pub auto_repeat: Option<(usize, Vec<Track>)>, pub names: Vec<(String, usize)> }
#[derive(Clone, Debug, PartialEq)]
pub enum GridLine { Auto, Line(i32), Span(u32), Name(String) }

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient { pub radial: bool, pub angle: f32, pub corner: Option<(f32, f32)>, pub stops: Vec<(Color, Option<Len>)>, pub repeating: bool }
#[derive(Clone, Debug, PartialEq)]
pub enum BgImage { Url(String), Gradient(Rc<Gradient>) }
#[derive(Clone, Debug, PartialEq)]
pub enum BgSize { Auto, Cover, Contain, Size(Len, Len) }
#[derive(Clone, Debug, PartialEq)]
pub struct Background { pub image: Option<BgImage>, pub pos: (Len, Len), pub size: BgSize, pub repeat: (bool, bool) }
impl Default for Background { fn default() -> Self { Background { image: None, pos: (Len::ZERO, Len::ZERO), size: BgSize::Auto, repeat: (true, true) } } }
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow { pub x: f32, pub y: f32, pub blur: f32, pub spread: f32, pub color: Color, pub inset: bool }

/// Custom properties, stored as a chain of layers so that an element only holds what it changes.
#[derive(Clone, Default)]
pub struct Vars(Option<Rc<VarLayer>>);
impl std::fmt::Debug for Vars { fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("Vars") } }
struct VarLayer { own: HashMap<Rc<str>, Option<Rc<Vec<Tok>>>>, parent: Vars, depth: u32 }

impl Vars {
    pub fn get(&self, name: &str) -> Option<Rc<Vec<Tok>>> {
        let mut cur = self;
        while let Some(l) = &cur.0 { if let Some(v) = l.own.get(name) { return v.clone(); } cur = &l.parent; }
        None
    }
    fn with(&self, mut own: HashMap<Rc<str>, Option<Rc<Vec<Tok>>>>) -> Vars {
        own.retain(|k, v| self.get(k) != *v);
        if own.is_empty() { return self.clone(); }
        let depth = self.0.as_ref().map_or(0, |l| l.depth);
        if depth < 6 { return Vars(Some(Rc::new(VarLayer { own, parent: self.clone(), depth: depth + 1 }))); }
        // Flatten long chains so that lookups stay quick.
        let mut cur = self;
        while let Some(l) = &cur.0 { for (k, v) in &l.own { if !own.contains_key(k) { own.insert(k.clone(), v.clone()); } } cur = &l.parent; }
        Vars(Some(Rc::new(VarLayer { own, parent: Vars(None), depth: 1 })))
    }
}
impl PartialEq for Vars {
    fn eq(&self, o: &Self) -> bool { match (&self.0, &o.0) { (None, None) => true, (Some(a), Some(b)) => Rc::ptr_eq(a, b) || (a.own == b.own && a.parent == b.parent), _ => false } }
}

/// Properties that children inherit. Elements that change none of them share their parent's.
#[derive(Clone, Debug, PartialEq)]
pub struct Inherited {
    pub color: Color, pub families: Rc<Vec<String>>, pub font_size: f32, pub weight: u16, pub italic: bool, pub font_scope: u32, pub line_height: LineHeight,
    pub text_align: TextAlign, pub transform: Transform, pub indent: Len, pub letter_spacing: f32, pub word_spacing: f32, pub white_space: WhiteSpace, pub break_word: bool,
    pub list_type: Rc<str>, pub list_inside: bool, pub visible: bool, pub cursor: Cursor, pub pointer_events: bool, pub border_collapse: bool, pub border_spacing: (f32, f32),
    pub fill: Option<Rc<str>>, pub stroke: Option<Rc<str>>, pub vars: Vars,
}

/// Properties few elements set. Reads go through `ComputedStyle` directly.
#[derive(Clone, Debug, PartialEq)]
pub struct Rare {
    pub aspect: Option<f32>, pub mask: Option<Background>, pub bg_clip_text: bool, pub shadows: Vec<Shadow>, pub outline: Option<(f32, Color)>, pub deco_color: Option<Color>, pub line_clamp: Option<usize>, pub translate: (Len, Len), pub transformed: bool, pub object_fit: ObjectFit, pub content: Option<String>, pub order: i32, pub align_content: Align, pub justify_items: Align, pub justify_self: Align, pub grid_cols: Template, pub grid_rows: Template, pub auto_rows: Vec<Track>, pub auto_cols: Vec<Track>, pub areas: Vec<Vec<String>>, pub auto_flow_col: bool, pub grid_col: (GridLine, GridLine), pub grid_row: (GridLine, GridLine),
}
impl std::ops::Deref for ComputedStyle { type Target = Rare; fn deref(&self) -> &Rare { &self.r } }

#[derive(Clone, Debug, PartialEq)]
pub struct ComputedStyle {
    pub i: Rc<Inherited>,
    pub r: Rc<Rare>,
   pub display: Display, pub position: Position, pub float: Float, pub clear: (bool, bool),
    pub margin: [Len; 4], pub padding: [Len; 4], pub inset: [Len; 4],
    pub border_width: [f32; 4], pub border_style: [BorderStyle; 4], pub border_color: [Option<Color>; 4], pub radius: [Len; 4],
    pub width: Len, pub height: Len, pub min_width: Len, pub min_height: Len, pub max_width: Len, pub max_height: Len, pub border_box: bool,
    pub bg_color: Color, pub bg: Vec<Background>, pub opacity: f32,
    pub underline: bool, pub line_through: bool, pub overline: bool, pub ellipsis: bool,
    pub valign: VAlign, pub overflow: (Overflow, Overflow), pub z: Option<i32>,
    pub column: bool, pub reverse: bool, pub wrap: bool, pub wrap_reverse: bool, pub grow: f32, pub shrink: f32, pub basis: Len,
    pub justify_content: Align, pub align_items: Align, pub align_self: Align, pub gap: (Len, Len),
}

impl Default for ComputedStyle {
    fn default() -> Self {
        const Z: Len = Len::ZERO;
        const A: Len = Len::Auto;
        // Every default style shares the same two allocations.
        thread_local!(static BASE: (Rc<Inherited>, Rc<Rare>) = (Rc::new(Inherited {
                color: Color::BLACK, families: Rc::new(vec!["serif".into()]), font_size: 16.0, weight: 400, italic: false, font_scope: 0, line_height: LineHeight::Normal, text_align: TextAlign::Start,
                transform: Transform::None, indent: Z, letter_spacing: 0.0, word_spacing: 0.0, white_space: WhiteSpace { collapse: true, newlines: false, wrap: true }, break_word: false,
                list_type: "disc".into(), list_inside: false, visible: true, cursor: Cursor::Auto, pointer_events: true, border_collapse: false, border_spacing: (0.0, 0.0),
                fill: None, stroke: None, vars: Default::default(),
            }), Rc::new(Rare { aspect: None, mask: None, bg_clip_text: false, shadows: vec![], outline: None, deco_color: None, line_clamp: None, translate: (Z, Z), transformed: false, object_fit: ObjectFit::Fill, content: None, order: 0, align_content: Align::Normal, justify_items: Align::Normal, justify_self: Align::Auto, grid_cols: Default::default(), grid_rows: Default::default(), auto_rows: vec![], auto_cols: vec![], areas: vec![], auto_flow_col: false, grid_col: (GridLine::Auto, GridLine::Auto), grid_row: (GridLine::Auto, GridLine::Auto), })));
        let (i, r) = BASE.with(|b| b.clone());
        ComputedStyle {
            i, r,
            display: Display::Inline, position: Position::Static, float: Float::None, clear: (false, false), margin: [Z; 4], padding: [Z; 4], inset: [A; 4], border_width: [3.0; 4], border_style: [BorderStyle::None; 4], border_color: [None; 4], radius: [Z; 4], width: A, height: A, min_width: A, min_height: A, max_width: A, max_height: A, border_box: false, bg_color: Color::TRANSPARENT, bg: vec![], opacity: 1.0, underline: false, line_through: false, overline: false, ellipsis: false, valign: VAlign::Baseline, overflow: (Overflow::Visible, Overflow::Visible), z: None, column: false, reverse: false, wrap: false, wrap_reverse: false, grow: 0.0, shrink: 1.0, basis: A, justify_content: Align::Normal, align_items: Align::Normal, align_self: Align::Auto, gap: (Z, Z),
        }
    }
}

impl ComputedStyle {
    pub fn child_of(parent: &ComputedStyle) -> Self { ComputedStyle { i: parent.i.clone(), ..Default::default() } }
    pub fn font(&self) -> FontKey { FontKey { families: self.i.families.clone(), weight: self.i.weight, italic: self.i.italic, scope: self.i.font_scope } }
    pub fn border(&self, side: usize) -> f32 { if self.border_style[side] == BorderStyle::None { 0.0 } else { self.border_width[side] } }
    pub fn line_height(&self) -> f32 {
        match self.i.line_height {
            LineHeight::Normal => gfx::font::metrics(&self.font(), self.i.font_size).line_height(),
            LineHeight::Num(n) => n * self.i.font_size,
            LineHeight::Px(p) => p,
        }
    }
    pub fn is_positioned(&self) -> bool { self.position != Position::Static }
    pub fn out_of_flow(&self) -> bool { matches!(self.position, Position::Absolute | Position::Fixed) }
    pub fn clips(&self) -> bool { self.overflow.0 != Overflow::Visible || self.overflow.1 != Overflow::Visible }
}

struct Entry { sel: Rc<Selector>, decls: Rc<Vec<Decl>>, /// Filter bits that must occur among the ancestors; unused slots repeat the first.
    needs: [u8; 4], bare: bool, layer: u32, order: u32 }

/// A rule that applies to an element, with its place in the cascade.
#[derive(Clone, Copy)]
struct Hit<'e> { e: &'e Entry, origin: u8, /// False for rules from inside the element's own component.
    outer: bool, part: u32 }
impl Hit<'_> {
    fn rank(&self) -> (u8, bool, u32, u32, u32, u32) { (self.origin, self.outer, self.layer(), self.e.sel.specificity, self.part, self.e.order) }
    /// Unlayered rules beat layered ones.
    fn layer(&self) -> u32 { if self.e.layer == u32::MAX { u32::MAX } else { (self.part << 16) | self.e.layer } }
}

/// A 256-bit Bloom filter of the tags, ids and classes found among an element's ancestors.
pub type Filter = [u64; 4];

pub fn bit(kind: u8, s: &str) -> u8 {
    let h = s.bytes().fold(0xcbf2_9ce4_8422_2325u64 ^ kind as u64, |h, b| (h ^ b.to_ascii_lowercase() as u64).wrapping_mul(0x100_0000_01b3));
    (h ^ (h >> 32)) as u8
}
fn has(f: &Filter, b: u8) -> bool { f[(b >> 6) as usize] & (1 << (b & 63)) != 0 }

/// Filter bits that must be present among the ancestors for the selector to have any chance.
fn ancestor_needs(s: &Selector) -> Vec<u8> {
    let mut out = vec![];
    for i in 1..s.parts.len() {
        // Compounds reached through a sibling combinator are not ancestors.
        if !matches!(s.parts[i - 1].1, Comb::Descendant | Comb::Child) { continue; }
        for x in &s.parts[i].0 { match x { Simple::Tag(t) => out.push(bit(0, t)), Simple::Id(t) => out.push(bit(1, t)), Simple::Class(t) => out.push(bit(2, t)), _ => {} } }
    }
    out
}

#[derive(Default)]
struct Index { id: HashMap<Rc<str>, Vec<Entry>>, class: HashMap<Rc<str>, Vec<Entry>>, tag: HashMap<Rc<str>, Vec<Entry>>, other: Vec<Entry>, host: Vec<Entry>, slotted: Vec<Entry> }

/// Stylesheets prepared for matching. Shadow trees with the same sheet share one of these.
pub struct Compiled { index: Index, features: Features }

/// All rules of one tree: the built-in sheet, then the tree's own in cascade order.
pub struct Engine { parts: Vec<Rc<Compiled>>, media: Media }

/// Computed styles of an element and its generated boxes.
#[derive(Clone, PartialEq)]
pub struct Styled { pub own: Rc<ComputedStyle>, generated: Option<Box<Generated>> }
#[derive(Clone, PartialEq, Default)]
struct Generated { before: Option<Rc<ComputedStyle>>, after: Option<Rc<ComputedStyle>>, placeholder: Option<Rc<ComputedStyle>> }

impl Styled {
    pub fn before(&self) -> Option<&Rc<ComputedStyle>> { self.generated.as_ref()?.before.as_ref() }
    pub fn after(&self) -> Option<&Rc<ComputedStyle>> { self.generated.as_ref()?.after.as_ref() }
    pub fn placeholder(&self) -> Option<&Rc<ComputedStyle>> { self.generated.as_ref()?.placeholder.as_ref() }
}

/// The style of every displayed element, indexed by node.
#[derive(Default)]
pub struct Styles(Vec<Option<Styled>>);

impl Styles {
    pub fn get(&self, n: &NodeId) -> Option<&Styled> { self.0.get(*n)?.as_ref() }
    /// Forgets the styles of `n` and everything below it.
    pub fn clear(&mut self, doc: &Document, n: NodeId) {
        for d in doc.composed_descendants(n).into_iter().chain([n]) { if let Some(s) = self.0.get_mut(d) { *s = None; } }
    }
    pub fn values(&self) -> impl Iterator<Item = &Styled> { self.0.iter().flatten() }
}
impl std::ops::Index<&NodeId> for Styles { type Output = Styled; fn index(&self, n: &NodeId) -> &Styled { self.get(n).expect("element has no style") } }

/// Computed styles by (parent style, matched declaration blocks).
type Shared = HashMap<(usize, Vec<usize>), Rc<ComputedStyle>>;

thread_local!(static UA: Rc<Sheet> = Rc::new(parse_sheet(include_str!("ua.css"))));

impl Compiled {
    pub fn new(sheets: &[Rc<Sheet>], media: Media) -> Rc<Self> {
        let mut ix = Index::default();
        let mut features = Features::default();
        let mut order = 0;
        let mut layers: Vec<String> = vec![];
        for sheet in sheets {
            let map: Vec<u32> = sheet.layers.iter().map(|l| match layers.iter().position(|x| x == l) { Some(i) => i, None => { layers.push(l.clone()); layers.len() - 1 } } as u32).collect();
            for r in &sheet.rules {
                if !r.media.iter().all(|m| media_matches(m, &media)) { continue; }
                for s in &r.selectors {
                    order += 1;
                    features.add(s);
                    let n = ancestor_needs(s);
                    let mut needs = [n.first().copied().unwrap_or(0); 4];
                    for (a, b) in needs.iter_mut().zip(&n) { *a = *b; }
                    let e = Entry { needs, bare: n.is_empty(), sel: s.clone(), decls: r.decls.clone(), layer: r.layer.map_or(u32::MAX, |l| map[l as usize]), order };
                    // File the rule under its most selective key so most elements never test it.
                    let last = &s.parts[0].0;
                    let find = |f: &dyn Fn(&Simple) -> Option<Rc<str>>| last.iter().find_map(f);
                    if s.slotted.is_some() { ix.slotted.push(e); }
                    else if s.targets_host() { ix.host.push(e); }
                    else if let Some(k) = find(&|s| if let Simple::Id(i) = s { Some(i.clone()) } else { None }) { ix.id.entry(k).or_default().push(e); }
                    else if let Some(k) = find(&|s| if let Simple::Class(i) = s { Some(intern(&i.to_ascii_lowercase())) } else { None }) { ix.class.entry(k).or_default().push(e); }
                    else if let Some(k) = find(&|s| if let Simple::Tag(i) = s { Some(i.clone()) } else { None }) { ix.tag.entry(k).or_default().push(e); }
                    else { ix.other.push(e); }
                }
            }
        }
        for v in ix.id.values_mut().chain(ix.class.values_mut()).chain(ix.tag.values_mut()).chain([&mut ix.other, &mut ix.host, &mut ix.slotted]) { v.shrink_to_fit(); }
        Rc::new(Compiled { index: ix, features })
    }
}

impl Engine {
    /// Combines compiled sheets. The built-in stylesheet is added in front.
    pub fn new(parts: &[Rc<Compiled>], media: Media) -> Self {
        // The built-in sheet has no media queries, so one copy serves every page.
        thread_local!(static BUILT_IN: Rc<Compiled> = Compiled::new(&[UA.with(|u| u.clone())], Media { width: 0.0, height: 0.0, dark: false }));
        Engine { parts: std::iter::once(BUILT_IN.with(|b| b.clone())).chain(parts.iter().cloned()).collect(), media }
    }
    fn hits<'e>(&'e self, outer: bool) -> impl Fn(&'e Entry, usize) -> Hit<'e> { move |e, part| Hit { e, origin: (part > 0) as u8, outer, part: part as u32 } }

    pub fn media(&self) -> Media { self.media }

    pub fn features(&self) -> impl Iterator<Item = &Features> { self.parts.iter().map(|p| &p.features) }

    /// Computes every style from scratch. `fonts` selects which page's web fonts apply.
    pub fn style_tree(&self, doc: &Document, st: &MatchState, fonts: u32, shadows: &HashMap<NodeId, Rc<Engine>>) -> Styles {
        let mut out = Styles::default();
        self.restyle(doc, st, fonts, shadows, &Marks { everything: true, ..Default::default() }, &mut out);
        out
    }

    /// Updates the styles of marked elements and whatever inherits from them. Returns the elements whose style changed.
    pub fn restyle(&self, doc: &Document, st: &MatchState, fonts: u32, shadows: &HashMap<NodeId, Rc<Engine>>, marks: &Marks, styles: &mut Styles) -> Vec<NodeId> {
        struct Step { n: NodeId, parent: Rc<ComputedStyle>, rem: f32, above: Filter, /// Descendants with one of these bits must be rechecked.
            active: Filter, force: bool }
        let mut changed = vec![];
        styles.0.resize(doc.nodes.len(), None);
        let mut root = ComputedStyle::default();
        if fonts != 0 { Rc::make_mut(&mut root.i).font_scope = fonts; }
        let root = Rc::new(root);
        let mut shared = Shared::new();
        let mut stack: Vec<Step> = doc.children(ROOT).iter().map(|c| Step { n: *c, parent: root.clone(), rem: 16.0, above: [0; 4], active: [0; 4], force: marks.everything }).collect();
        while let Some(Step { n, parent, rem, above, mut active, mut force }) = stack.pop() {
            let Some(e) = doc.el(n) else { continue };
            let bits = own_bits(doc, n).unwrap_or_default();
            let need = force || styles.0[n].is_none() || marks.own.contains(&n) || overlap(&active, &bits);
            if let Some(f) = marks.below.get(&n) { for i in 0..4 { active[i] |= f[i]; } }
            let mut redo_children = false;
            if need {
                // Each shadow tree is styled by its own sheets.
                let root = if shadows.is_empty() { None } else { doc.shadow_root_of(n) };
                let own = root.and_then(|r| shadows.get(&r)).map_or(self, |e| e);
                let st = MatchState { host: root.map(|r| doc.hosts[&r]), ..*st };
                let inner = e.shadow.and_then(|r| shadows.get(&r)).map(|e| &**e);
                let slot = if shadows.is_empty() { None } else { slot_of(doc, n).and_then(|s| Some((s, &**shadows.get(&doc.shadow_root_of(s)?)?))) };
                let new = own.style(doc, n, &parent, rem, &st, &mut shared, &above, inner, slot);
                let old = &styles.0[n];
                if old.as_ref() != Some(&new) {
                    let hidden = |s: &Styled| s.own.display == Display::None;
                    redo_children = old.as_ref().is_none_or(|o| o.own != new.own);
                    if hidden(&new) && old.as_ref().is_some_and(|o| !hidden(o)) { for d in doc.composed_descendants(n) { if let Some(s) = styles.0.get_mut(d) { *s = None; } } }
                    changed.push(n);
                    styles.0[n] = Some(new);
                }
            }
            let own = &styles.0[n].as_ref().unwrap().own;
            if own.display == Display::None { continue; }
            let top = doc.parent(n) == Some(ROOT);
            // Everything in `rem` units follows the root's font size.
            if top && redo_children { force = true; }
            if !(force || redo_children || active != [0; 4] || marks.path.contains(&n)) { continue; }
            let rem = if top { own.i.font_size } else { rem };
            let mut below = above;
            for i in 0..4 { below[i] |= bits[i]; }
            for c in doc.flat_children(n).iter() { stack.push(Step { n: *c, parent: own.clone(), rem, above: below, active, force: force || redo_children }); }
        }
        changed
    }

    #[allow(clippy::too_many_arguments)]
    fn style<'e>(&'e self, doc: &Document, n: NodeId, parent: &Rc<ComputedStyle>, rem: f32, st: &MatchState, shared: &mut Shared, filter: &Filter, inner: Option<&'e Engine>, slot: Option<(NodeId, &'e Engine)>) -> Styled {
        let e = doc.el(n).unwrap();
        let mut hits: Vec<Hit<'e>> = vec![];
        let mut seen: Vec<String> = vec![];
        for c in e.classes() { let c = c.to_ascii_lowercase(); if !seen.contains(&c) { seen.push(c); } }
        let id = e.attr("id");
        let hit = self.hits(true);
        for (i, part) in self.parts.iter().enumerate() {
            let ix = &part.index;
            let mut scan = |l: &'e Vec<Entry>| for r in l { if (r.bare || r.needs.iter().all(|b| has(filter, *b))) && r.sel.matches(doc, n, st) { hits.push(hit(r, i)); } };
            if let Some(l) = id.and_then(|i| ix.id.get(i)) { scan(l); }
            for c in &seen { if let Some(l) = ix.class.get(c.as_str()) { scan(l); } }
            if let Some(l) = ix.tag.get(e.tag.as_str()) { scan(l); }
            scan(&ix.other);
        }
        // Rules from inside a component rank below those of the tree the element lives in.
        if let Some(x) = inner {
            let (st, hit) = (MatchState { host: Some(n), ..*st }, x.hits(false));
            for (i, p) in x.parts.iter().enumerate() { hits.extend(p.index.host.iter().filter(|r| r.sel.matches(doc, n, &st)).map(|r| hit(r, i))); }
        }
        if let Some((s, x)) = slot {
            let (st, hit) = (MatchState { host: doc.shadow_root_of(s).map(|r| doc.hosts[&r]), ..*st }, x.hits(false));
            for (i, p) in x.parts.iter().enumerate() {
                hits.extend(p.index.slotted.iter().filter(|r| r.sel.matches(doc, s, &st) && r.sel.slotted.iter().flat_map(|l| l.iter()).any(|x| x.matches(doc, n, &st))).map(|r| hit(r, i)));
            }
        }
        hits.sort_by_key(|h| h.rank());

        let hints = presentational(doc, n);
        let inline = e.attr("style").map(parse_decls).unwrap_or_default();
        let gather = |p: Pseudo| -> Vec<Decl> {
            let mut v: Vec<Decl> = vec![];
            let own = p == Pseudo::None;
            let mut hinted = false;
            for r in hits.iter().filter(|r| r.e.sel.pseudo == p) {
                if r.origin == 1 && !hinted && own { v.extend(hints.iter().cloned()); hinted = true; }
                v.extend(r.e.decls.iter().filter(|d| !d.important).cloned());
            }
            if !hinted && own { v.extend(hints.iter().cloned()); }
            if own { v.extend(inline.iter().filter(|d| !d.important).cloned()); }
            // Important declarations win in reverse layer order.
            let mut imp: Vec<&Hit> = hits.iter().filter(|r| r.e.sel.pseudo == p && r.e.decls.iter().any(|d| d.important)).collect();
            imp.sort_by_key(|r| (u32::MAX - r.layer(), r.e.sel.specificity, r.part, r.e.order));
            for r in imp { v.extend(r.e.decls.iter().filter(|d| d.important).cloned()); }
            if own { v.extend(inline.iter().filter(|d| d.important).cloned()); }
            v
        };
        // Siblings matched by exactly the same rules share one computed style.
        let key = (hints.is_empty() && inline.is_empty() && doc.parent(n) != Some(ROOT))
            .then(|| (Rc::as_ptr(parent) as usize, hits.iter().filter(|r| r.e.sel.pseudo == Pseudo::None).map(|r| Rc::as_ptr(&r.e.decls) as usize).collect::<Vec<_>>()));
        let hit = key.as_ref().and_then(|k| shared.get(k)).cloned();
        let fresh = hit.is_none();
        let own = hit.unwrap_or_else(|| { let mut own = self.compute(&gather(Pseudo::None), parent, rem);
        let blockify = matches!(parent.display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid) || own.out_of_flow() || own.float != Float::None || doc.parent(n) == Some(ROOT);
        if blockify { own.display = own.display.blockify(); }
        // Block centring from <center> or align=center stops at tables.
        if matches!(own.display, Display::Table | Display::InlineTable) && own.i.text_align == TextAlign::BlockCenter { Rc::make_mut(&mut own.i).text_align = TextAlign::Start; }
        Rc::new(own) });
        if let (Some(k), true) = (key, fresh) { shared.insert(k, own.clone()); }
        let pseudo = |p: Pseudo| -> Option<Rc<ComputedStyle>> {
            if own.display == Display::None || !hits.iter().any(|r| r.e.sel.pseudo == p) { return None; }
            let mut s = self.compute(&gather(p), &own, rem);
            if p != Pseudo::Placeholder {
                s.content.as_ref()?;
                let c = Rc::make_mut(&mut s.r).content.take()?;
                // `content: attr(x)` is stored with a marker until the element is known.
                Rc::make_mut(&mut s.r).content = Some(match c.strip_prefix('\u{1}') { Some(a) => e.attr(a).unwrap_or("").to_string(), None => c });
                if s.display == Display::None { return None; }
            }
            if s.out_of_flow() || s.float != Float::None || matches!(own.display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid) { s.display = s.display.blockify(); }
            Some(Rc::new(s))
        };
        let g = Generated { before: pseudo(Pseudo::Before), after: pseudo(Pseudo::After), placeholder: pseudo(Pseudo::Placeholder) };
        Styled { generated: (g.before.is_some() || g.after.is_some() || g.placeholder.is_some()).then(|| Box::new(g)), own }
    }

    fn compute(&self, decls: &[Decl], parent: &ComputedStyle, rem: f32) -> ComputedStyle {
        let mut s = ComputedStyle::child_of(parent);
        if decls.iter().any(|d| d.name.starts_with("--")) {
            let mut own = HashMap::new();
            for d in decls.iter().filter(|d| d.name.starts_with("--")) {
                match d.value.as_slice() {
                    [Tok::Ident(i)] if &**i == "initial" => { own.insert(d.name.clone(), None); }
                    [Tok::Ident(i)] if matches!(&**i, "inherit" | "unset") => { own.remove(&d.name); }
                    _ => { own.insert(d.name.clone(), Some(d.value.clone())); }
                }
            }
            // References are resolved here, where the property is set, not where it is used.
            if own.values().flatten().any(|v| has_var(v)) {
                let raw = s.i.vars.with(own.clone());
                for v in own.values_mut() {
                    let Some(t) = v.as_ref().filter(|t| has_var(t)) else { continue };
                    let mut out = vec![];
                    *v = substitute(t, &raw, 0, &mut out).map(|_| Rc::new(out));
                }
            }
            let vars = s.i.vars.with(own);
            if vars != s.i.vars { Rc::make_mut(&mut s.i).vars = vars; }
        }
        let vars = s.i.vars.clone();
        let mut ap = Applier { s, parent, u: Units { em: parent.i.font_size, rem, vw: self.media.width, vh: self.media.height } };
        // Font size and colour come first because other values refer to them.
        for first in [true, false] {
            for d in decls {
                if d.name.starts_with("--") || matches!(&*d.name, "font" | "font-size" | "color" | "all") != first { continue; }
                if has_var(&d.value) {
                    let mut out = vec![];
                    if substitute(&d.value, &vars, 0, &mut out).is_some() { ap.apply(&d.name, trim(&out)); }
                } else { ap.apply(&d.name, &d.value); }
            }
            ap.u.em = ap.s.i.font_size;
        }
        // Setting a property to the inherited value should not cost a copy.
        if !Rc::ptr_eq(&ap.s.i, &parent.i) && ap.s.i == parent.i { ap.s.i = parent.i.clone(); }
        ap.s
    }
}

fn has_var(t: &[Tok]) -> bool { t.iter().any(|t| match t { Tok::Func(n, a) => &**n == "var" || has_var(a), Tok::Block(_, a) => has_var(a), _ => false }) }

fn substitute(t: &[Tok], vars: &Vars, depth: usize, out: &mut Vec<Tok>) -> Option<()> {
    if depth > 24 || out.len() > 20_000 { return None; }
    for tok in t {
        match tok {
            Tok::Func(n, a) if &**n == "var" => {
                let comma = a.iter().position(|t| t.is(','));
                let name = trim(&a[..comma.unwrap_or(a.len())]).first()?.ident()?;
                let mut tmp = vec![];
                let ok = vars.get(name).is_some_and(|v| substitute(&v, vars, depth + 1, &mut tmp).is_some());
                if ok { out.extend(tmp); } else { substitute(trim(&a[comma? + 1..]), vars, depth + 1, out)?; }
            }
            Tok::Func(n, a) if has_var(a) => { let mut v = vec![]; substitute(a, vars, depth + 1, &mut v)?; out.push(Tok::Func(n.clone(), Rc::new(v))); }
            Tok::Block(c, a) if has_var(a) => { let mut v = vec![]; substitute(a, vars, depth + 1, &mut v)?; out.push(Tok::Block(*c, Rc::new(v))); }
            t => out.push(t.clone()),
        }
    }
    Some(())
}

/// The slot that displays `n`, when its parent is a shadow host.
pub fn slot_of(doc: &Document, n: NodeId) -> Option<NodeId> {
    let root = doc.el(doc.parent(n)?)?.shadow?;
    let name = doc.attr(n, "slot").unwrap_or("");
    doc.descendants(root).into_iter().find(|s| doc.tag(*s) == "slot" && doc.attr(*s, "name").unwrap_or("") == name)
}

/// Maps legacy attributes (`bgcolor`, `width`, ...) to declarations.
fn presentational(doc: &Document, n: NodeId) -> Vec<Decl> {
    let e = doc.el(n).unwrap();
    let mut css = String::new();
    let mut add = |p: &str, v: &str| { css.push_str(p); css.push(':'); css.push_str(v); css.push(';'); };
    let col = |v: &str| attr_color(v).map(|c| format!("rgb({},{},{})", c.r, c.g, c.b));
    let len = |v: &str| match Len::parse_attr(v)? { Len::Lin(p, 0.0) => Some(format!("{p}px")), Len::Lin(_, p) => Some(format!("{}%", p * 100.0)), _ => None };
    let tag = e.tag.as_str();
    if e.attrs.is_empty() && !matches!(tag, "td" | "th") { return vec![]; }
    for (k, v) in &e.attrs {
        match (k.as_str(), tag) {
            ("bgcolor", "body" | "table" | "tr" | "td" | "th" | "tbody" | "thead" | "tfoot") => if let Some(c) = col(v) { add("background-color", &c); },
            ("background", "body" | "table" | "td" | "th") if !v.contains(['"', '\\', '\n']) => add("background-image", &format!("url(\"{v}\")")),
            ("text", "body") | ("color", "font" | "hr") => if let Some(c) = col(v) { add("color", &c); },
            ("face", "font") if !v.contains([';', '}', '{']) => add("font-family", v),
            ("size", "font") => {
                let i = match (v.trim().as_bytes().first(), v.trim().parse::<i32>()) { (Some(b'+' | b'-'), Ok(d)) => 3 + d, (_, Ok(d)) => d, _ => continue };
                add("font-size", ["10px", "13px", "16px", "18px", "24px", "32px", "48px"][(i.clamp(1, 7) - 1) as usize]);
            }
            ("width", "table" | "td" | "th" | "img" | "col" | "hr" | "iframe" | "video" | "canvas" | "object" | "embed" | "svg" | "input") => if let Some(l) = len(v) { add("width", &l); },
            ("height", "table" | "td" | "th" | "tr" | "img" | "iframe" | "video" | "canvas" | "object" | "embed" | "svg" | "input") => if let Some(l) = len(v) { add("height", &l); },
            ("align", "img" | "table" | "iframe") => match v.to_ascii_lowercase().as_str() {
                "left" => add("float", "left"),
                "right" => add("float", "right"),
                "center" if tag == "table" => { add("margin-left", "auto"); add("margin-right", "auto"); }
                _ => {}
            },
            ("align", "div" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "td" | "th" | "tr" | "tbody" | "thead" | "caption") => match v.to_ascii_lowercase().as_str() {
                "center" | "middle" => add("text-align", if tag.starts_with('t') || tag == "div" { "-webkit-center" } else { "center" }),
                a @ ("left" | "right" | "justify") => add("text-align", a),
                _ => {}
            },
            ("valign", _) => add("vertical-align", v),
            ("nowrap", "td" | "th") => add("white-space", "nowrap"),
            ("border", "table") => {
                let w = v.trim().parse::<f32>().unwrap_or(1.0);
                if w > 0.0 { add("border", &format!("{w}px outset gray")); }
            }
            ("border", "img") => if let Some(l) = len(v) { add("border", &format!("{l} solid")); },
            ("cellspacing", "table") => if let Some(l) = len(v) { add("border-spacing", &l); },
            ("hspace", "img") => if let Some(l) = len(v) { add("margin-left", &l); add("margin-right", &l); },
            ("vspace", "img") => if let Some(l) = len(v) { add("margin-top", &l); add("margin-bottom", &l); },
            ("type", "ol" | "ul" | "li") => add("list-style-type", match v.as_str() { "a" => "lower-alpha", "A" => "upper-alpha", "i" => "lower-roman", "I" => "upper-roman", "1" => "decimal", o => o }),
            ("size", "input") => if let Ok(n) = v.trim().parse::<f32>() { if n > 0.0 { add("width", &format!("{}px", n.min(200.0) * 7.2 + 8.0)); } },
            ("cols", "textarea") => if let Ok(n) = v.trim().parse::<f32>() { add("width", &format!("{}px", n.min(400.0) * 7.2 + 24.0)); },
            ("rows", "textarea") => if let Ok(n) = v.trim().parse::<f32>() { add("height", &format!("{}px", n.min(400.0) * 15.5 + 8.0)); },
            ("fill" | "stroke", "svg") => add(k, v),
            _ => {}
        }
    }
    if matches!(tag, "td" | "th") {
        if let Some(t) = doc.closest(n, &["table"]) {
            if let Some(l) = doc.attr(t, "cellpadding").and_then(len) { css.insert_str(0, &format!("padding:{l};")); }
            if doc.attr(t, "border").is_some_and(|b| b.trim() != "0") { css.insert_str(0, "border:1px inset gray;"); }
        }
    }
    if css.is_empty() { vec![] } else { parse_decls(&css) }
}

pub fn is_supported(name: &str) -> bool {
    let n = name.strip_prefix("-webkit-").unwrap_or(name);
    !matches!(n, "backdrop-filter" | "animation-timeline" | "anchor-name" | "position-anchor" | "view-transition-name" | "initial-letter" | "container-type" | "clip-path" | "filter" | "writing-mode")
}

struct Applier<'a> { s: ComputedStyle, parent: &'a ComputedStyle, u: Units }

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];

/// Expands 1-4 values in top/right/bottom/left order.
fn four<T: Clone>(v: Vec<T>) -> Option<[T; 4]> {
    Some(match v.as_slice() {
        [a] => [a.clone(), a.clone(), a.clone(), a.clone()],
        [a, b] => [a.clone(), b.clone(), a.clone(), b.clone()],
        [a, b, c] => [a.clone(), b.clone(), c.clone(), b.clone()],
        [a, b, c, d] => [a.clone(), b.clone(), c.clone(), d.clone()],
        _ => return None,
    })
}

fn words(t: &[Tok]) -> Vec<&Tok> { t.iter().filter(|t| **t != Tok::Ws).collect() }

fn border_style(i: &str) -> Option<BorderStyle> {
    Some(match i { "none" | "hidden" => BorderStyle::None, "solid" => BorderStyle::Solid, "dashed" => BorderStyle::Dashed, "dotted" => BorderStyle::Dotted, "double" => BorderStyle::Double,
        "inset" | "groove" => BorderStyle::Inset, "outset" | "ridge" => BorderStyle::Outset, _ => return None })
}

fn weight(t: &Tok, parent: u16) -> Option<u16> {
    Some(match t {
        Tok::Num(n) if (1.0..=1000.0).contains(n) => *n as u16,
        Tok::Ident(i) => match &**i {
            "normal" => 400, "bold" => 700,
            "bolder" => if parent < 350 { 400 } else if parent < 550 { 700 } else { 900 },
            "lighter" => if parent < 550 { 100 } else if parent < 750 { 400 } else { 700 },
            _ => return None,
        },
        _ => return None,
    })
}

fn align(t: &[Tok]) -> Option<Align> {
    t.iter().rev().find_map(|t| t.ident()).and_then(|i| Some(match i {
        "auto" => Align::Auto, "normal" => Align::Normal, "start" | "flex-start" | "left" | "self-start" => Align::Start, "end" | "flex-end" | "right" | "self-end" => Align::End,
        "center" => Align::Center, "stretch" => Align::Stretch, "baseline" => Align::Baseline, "space-between" => Align::Between, "space-around" => Align::Around, "space-evenly" => Align::Evenly,
        _ => return None,
    }))
}

impl Applier<'_> {
    fn im(&mut self) -> &mut Inherited { Rc::make_mut(&mut self.s.i) }
    fn rm(&mut self) -> &mut Rare { Rc::make_mut(&mut self.s.r) }
    fn len(&self, t: &[Tok]) -> Option<Len> { Len::parse(t, &self.u) }
    fn len1(&self, t: &Tok) -> Option<Len> { Len::parse(std::slice::from_ref(t), &self.u) }
    fn px(&self, t: &Tok) -> Option<f32> { self.len1(t)?.px_only() }
    fn color(&self, t: &Tok) -> Option<Color> { color(t, self.s.i.color) }
    fn line_width(&self, t: &Tok) -> Option<f32> {
        match t.ident() { Some("thin") => Some(1.0), Some("medium") => Some(3.0), Some("thick") => Some(5.0), Some(_) => None, None => self.px(t).map(|w| if w > 0.0 { w.max(1.0) } else { 0.0 }) }
    }

    fn apply(&mut self, name: &str, v: &[Tok]) {
        if let [Tok::Ident(k)] = v {
            match &**k {
                "inherit" => { let p = self.parent.clone(); self.copy(name, &p); return; }
                "initial" => { self.copy(name, &ComputedStyle::default()); return; }
                "unset" | "revert" | "revert-layer" => {
                    if name == "all" { let i = self.parent.i.clone(); let vars = self.s.i.vars.clone(); self.s = ComputedStyle { i: Rc::new(Inherited { vars, ..(*i).clone() }), ..Default::default() }; return; }
                    let mut src = ComputedStyle::default();
                    src.i = self.parent.i.clone();
                    self.copy(name, &src);
                    return;
                }
                _ => {}
            }
        }
        self.set(name, v);
    }

    /// Copies one property from another style (for `inherit`, `initial` and `unset`).
    fn copy(&mut self, name: &str, f: &ComputedStyle) {
        macro_rules! cp {
            (@ i . $f:ident, $v:ident) => { self.im().$f = $v };
            (@ r . $f:ident, $v:ident) => { self.rm().$f = $v };
            (@ $f:ident, $v:ident) => { self.s.$f = $v };
            ($($n:pat => $($f:ident).+),* $(,)?) => { match name { $($n => { let v = f.$($f).+.clone(); cp!(@ $($f).+, v); })* _ => {} } };
        }
        for (i, side) in SIDES.iter().enumerate() {
            if name == "margin" || name.strip_prefix("margin-") == Some(side) { self.s.margin[i] = f.margin[i].clone(); }
            if name == "padding" || name.strip_prefix("padding-") == Some(side) { self.s.padding[i] = f.padding[i].clone(); }
            if name == "inset" || name == *side { self.s.inset[i] = f.inset[i].clone(); }
            if name == "border" || name.strip_prefix("border-") == Some(side) { self.s.border_width[i] = f.border_width[i]; self.s.border_style[i] = f.border_style[i]; self.s.border_color[i] = f.border_color[i]; }
        }
        cp! {
            "color" => i.color, "font-family" => i.families, "font-size" => i.font_size, "font-weight" => i.weight, "font-style" => i.italic, "line-height" => i.line_height,
            "text-align" => i.text_align, "text-transform" => i.transform, "letter-spacing" => i.letter_spacing, "white-space" => i.white_space, "visibility" => i.visible, "cursor" => i.cursor,
            "list-style" | "list-style-type" => i.list_type, "border-collapse" => i.border_collapse, "border-spacing" => i.border_spacing, "fill" => i.fill, "stroke" => i.stroke, "pointer-events" => i.pointer_events,
            "display" => display, "position" => position, "float" => float, "width" => width, "height" => height, "min-width" => min_width, "min-height" => min_height,
            "max-width" => max_width, "max-height" => max_height, "background-color" => bg_color, "background-image" => bg, "border-radius" => radius, "border-style" => border_style,
            "border-width" => border_width, "border-color" => border_color, "box-shadow" => r.shadows, "opacity" => opacity, "outline" => r.outline, "vertical-align" => valign, "overflow" => overflow,
            "z-index" => z, "box-sizing" => border_box, "transform" => r.translate, "align-items" => align_items, "justify-content" => justify_content, "align-self" => align_self, "content" => r.content,
            "text-indent" => i.indent, "object-fit" => r.object_fit, "text-overflow" => ellipsis, "gap" => gap, "grid-template-columns" => r.grid_cols,
        }
        match name {
            "background" => { self.s.bg_color = f.bg_color; self.s.bg = f.bg.clone(); }
            "font" => { let v = f.i.clone(); let d = self.im(); d.families = v.families.clone(); d.font_size = v.font_size; d.weight = v.weight; d.italic = v.italic; d.line_height = v.line_height; }
            "text-decoration" | "text-decoration-line" => { self.s.underline = f.underline; self.s.line_through = f.line_through; self.s.overline = f.overline; }
            "flex" => { self.s.grow = f.grow; self.s.shrink = f.shrink; self.s.basis = f.basis.clone(); }
            _ => {}
        }
    }

    fn set(&mut self, name: &str, v: &[Tok]) -> Option<()> {
        let id = v.first().and_then(|t| t.ident()).map(|s| s.to_ascii_lowercase());
        let kw = id.as_deref().unwrap_or("");
        let w = words(v);
        let first = *w.first()?;
        match name {
            "display" => self.s.display = match kw {
                "none" => Display::None, "contents" => Display::Contents, "block" => Display::Block, "flow-root" => Display::FlowRoot, "inline" => Display::Inline, "inline-block" => Display::InlineBlock,
                "list-item" => Display::ListItem, "flex" | "-webkit-flex" | "-webkit-box" | "-ms-flexbox" => Display::Flex, "inline-flex" | "-webkit-inline-flex" | "-webkit-inline-box" => Display::InlineFlex,
                "grid" => Display::Grid, "inline-grid" => Display::InlineGrid, "table" => Display::Table, "inline-table" => Display::InlineTable,
                "table-row-group" | "table-header-group" | "table-footer-group" => Display::RowGroup, "table-row" => Display::Row, "table-cell" => Display::Cell, "table-caption" => Display::Caption,
                "table-column" | "table-column-group" => Display::Column, _ => return None,
            },
            "position" => self.s.position = match kw { "static" => Position::Static, "relative" => Position::Relative, "absolute" => Position::Absolute, "fixed" => Position::Fixed, "sticky" | "-webkit-sticky" => Position::Sticky, _ => return None },
            "float" => self.s.float = match kw { "left" | "inline-start" => Float::Left, "right" | "inline-end" => Float::Right, "none" => Float::None, _ => return None },
            "clear" => self.s.clear = match kw { "left" => (true, false), "right" => (false, true), "both" => (true, true), "none" => (false, false), _ => return None },
            "margin" => self.s.margin = four(w.iter().map(|t| self.len1(t)).collect::<Option<_>>()?)?,
            "padding" => self.s.padding = four(w.iter().map(|t| self.len1(t)).collect::<Option<_>>()?)?,
            "inset" => self.s.inset = four(w.iter().map(|t| self.len1(t)).collect::<Option<_>>()?)?,
            "margin-block" | "margin-inline" | "padding-block" | "padding-inline" | "inset-block" | "inset-inline" => {
                let a = self.len1(first)?;
                let b = match w.get(1) { Some(t) => self.len1(t)?, None => a.clone() };
                let (s, e) = if name.ends_with("block") { (0, 2) } else { (3, 1) };
                let t = match &name[..3] { "mar" => &mut self.s.margin, "pad" => &mut self.s.padding, _ => &mut self.s.inset };
                t[s] = a;
                t[e] = b;
            }
            "top" | "right" | "bottom" | "left" => self.s.inset[SIDES.iter().position(|s| *s == name)?] = self.len(v)?,
            "width" | "inline-size" => self.s.width = self.len(v)?,
            "height" | "block-size" => self.s.height = self.len(v)?,
            "min-width" | "min-inline-size" => self.s.min_width = self.len(v)?,
            "min-height" | "min-block-size" => self.s.min_height = self.len(v)?,
            "max-width" | "max-inline-size" => self.s.max_width = self.len(v)?,
            "max-height" | "max-block-size" => self.s.max_height = self.len(v)?,
            "box-sizing" | "-webkit-box-sizing" | "-moz-box-sizing" => self.s.border_box = kw == "border-box",
            "aspect-ratio" => {
                let n: Vec<f32> = w.iter().filter_map(|t| if let Tok::Num(n) = t { Some(*n) } else { None }).collect();
                self.rm().aspect = match n.as_slice() { [a] if *a > 0.0 => Some(*a), [a, b] if *a > 0.0 && *b > 0.0 => Some(a / b), _ => None };
            }
            "color" => self.im().color = color(first, self.parent.i.color)?,
            "fill" => self.im().fill = Some(to_css(v).into()),
            "stroke" => self.im().stroke = Some(to_css(v).into()),
            "font-size" => self.im().font_size = self.font_size(first)?,
            "font-family" => self.im().families = Rc::new(families(v)),
            "font-weight" => self.im().weight = weight(first, self.parent.i.weight)?,
            "font-style" => self.im().italic = matches!(kw, "italic" | "oblique"),
            "line-height" => self.im().line_height = self.line_height(v)?,
            "font" => {
                let size = w.iter().position(|t| !matches!(t, Tok::Num(_)) && self.font_size(t).is_some())?;
                let inherited = self.parent.i.weight;
                let d = self.im();
                d.weight = 400; d.italic = false; d.line_height = LineHeight::Normal;
                for t in &w[..size] {
                    if let Some(w) = weight(t, inherited) { if t.ident() != Some("normal") { d.weight = w; } } else if matches!(t.ident(), Some("italic" | "oblique")) { d.italic = true; }
                }
                self.im().font_size = self.font_size(w[size])?;
                self.u.em = self.s.i.font_size;
                let mut k = size + 1;
                if w.get(k).is_some_and(|t| t.is('/')) { self.im().line_height = self.line_height(std::slice::from_ref(*w.get(k + 1)?))?; k += 2; }
                let fam: Vec<Tok> = w[k..].iter().flat_map(|t| [(*t).clone(), Tok::Ws]).collect();
                if !fam.is_empty() { self.im().families = Rc::new(families(&fam)); }
            }
            "text-align" => self.im().text_align = match kw { "left" => TextAlign::Left, "right" => TextAlign::Right, "center" => TextAlign::Center, "justify" => TextAlign::Justify, "start" => TextAlign::Start, "end" => TextAlign::End,
                "-webkit-center" | "-moz-center" => TextAlign::BlockCenter, _ => return None },
            "text-transform" => self.im().transform = match kw { "uppercase" => Transform::Upper, "lowercase" => Transform::Lower, "capitalize" => Transform::Capitalize, _ => Transform::None },
            "text-indent" => self.im().indent = self.len1(first)?,
            "letter-spacing" => self.im().letter_spacing = if kw == "normal" { 0.0 } else { self.px(first)? },
            "word-spacing" => self.im().word_spacing = if kw == "normal" { 0.0 } else { self.px(first)? },
            "white-space" | "white-space-collapse" => {
                let (collapse, newlines, wrap) = match kw { "normal" | "collapse" => (true, false, true), "nowrap" => (true, false, false), "pre" => (false, true, false), "pre-wrap" | "break-spaces" | "preserve" => (false, true, true), "pre-line" => (true, true, true), _ => return None };
                self.im().white_space = WhiteSpace { collapse, newlines, wrap };
            }
            "text-wrap" | "text-wrap-mode" => self.im().white_space.wrap = kw != "nowrap",
            "word-break" | "overflow-wrap" | "word-wrap" => self.im().break_word = matches!(kw, "break-word" | "break-all" | "anywhere"),
            "visibility" => self.im().visible = kw == "visible",
            "cursor" => self.im().cursor = match w.iter().rev().find_map(|t| t.ident()) { Some("pointer") => Cursor::Pointer, Some("text") => Cursor::Text, Some("auto") => Cursor::Auto, _ => Cursor::Default },
            "pointer-events" => self.im().pointer_events = kw != "none",
            "text-decoration" | "text-decoration-line" => {
                let has = |k: &str| w.iter().any(|t| t.ident() == Some(k));
                self.s.underline = has("underline"); self.s.line_through = has("line-through"); self.s.overline = has("overline");
                self.rm().deco_color = w.iter().find_map(|t| self.color(t));
            }
            "text-decoration-color" => self.rm().deco_color = self.color(first),
            "text-overflow" => self.s.ellipsis = kw == "ellipsis",
            "-webkit-line-clamp" | "line-clamp" => self.rm().line_clamp = if let Tok::Num(n) = first { Some(*n as usize) } else { None },
            "vertical-align" => self.s.valign = match kw { "baseline" => VAlign::Baseline, "sub" => VAlign::Sub, "super" => VAlign::Super, "top" => VAlign::Top, "middle" | "center" => VAlign::Middle, "bottom" => VAlign::Bottom,
                "text-top" => VAlign::TextTop, "text-bottom" => VAlign::TextBottom, _ => VAlign::Px(self.len1(first)?.resolve(self.s.i.font_size * 1.2)?) },
            "overflow" => { let a = overflow(kw)?; let b = w.get(1).and_then(|t| t.ident()).and_then(overflow).unwrap_or(a); self.s.overflow = (a, b); }
            "overflow-x" => self.s.overflow.0 = overflow(kw)?,
            "overflow-y" => self.s.overflow.1 = overflow(kw)?,
            "z-index" => self.s.z = match first { Tok::Num(n) => Some(*n as i32), _ => None },
            "opacity" => self.s.opacity = match first { Tok::Pct(p) => p / 100.0, _ => number(v)? }.clamp(0.0, 1.0),
            "object-fit" => self.rm().object_fit = match kw { "contain" => ObjectFit::Contain, "cover" => ObjectFit::Cover, "none" => ObjectFit::None, "scale-down" => ObjectFit::ScaleDown, _ => ObjectFit::Fill },
            "list-style" => for t in &w { match t { Tok::Ident(i) if &**i == "inside" => self.im().list_inside = true, Tok::Ident(i) if &**i == "outside" => self.im().list_inside = false, Tok::Ident(i) => self.im().list_type = i.clone(), _ => {} } },
            "list-style-type" => self.im().list_type = match first { Tok::Str(s) => format!("\"{s}").into(), _ => kw.into() },
            "list-style-position" => self.im().list_inside = kw == "inside",
            "border-collapse" => self.im().border_collapse = kw == "collapse",
            "border-spacing" => { let a = self.px(first)?; self.im().border_spacing = (a, match w.get(1) { Some(t) => self.px(t)?, None => a }); }
            "content" => {
                if matches!(kw, "none" | "normal") { self.rm().content = None; return Some(()); }
                let mut out = String::new();
                for t in &w {
                    match t {
                        Tok::Str(s) => out.push_str(s),
                        Tok::Func(n, a) if &**n == "attr" => return { self.rm().content = Some(format!("\u{1}{}", trim(a).first()?.ident()?)); Some(()) },
                        Tok::Ident(i) if &**i == "open-quote" => out.push('\u{201c}'),
                        Tok::Ident(i) if &**i == "close-quote" => out.push('\u{201d}'),
                        Tok::Delim('/') => break,
                        _ => {}
                    }
                }
                self.rm().content = Some(out);
            }
            "transform" | "translate" => {
                self.rm().translate = (Len::ZERO, Len::ZERO);
                self.rm().transformed = kw != "none";
                if name == "translate" { self.rm().translate = (self.len1(first).filter(|l| !l.is_auto())?, w.get(1).and_then(|t| self.len1(t)).unwrap_or(Len::ZERO)); return Some(()); }
                for t in &w {
                    if let Tok::Func(n, a) = t {
                        let p = split(a, ',');
                        match &**n {
                            "translate" | "translate3d" => self.rm().translate = (self.len(p[0])?, p.get(1).and_then(|t| self.len(t)).unwrap_or(Len::ZERO)),
                            "translatex" => self.rm().translate.0 = self.len(p[0])?,
                            "translatey" => self.rm().translate.1 = self.len(p[0])?,
                            _ => {}
                        }
                    }
                }
            }
            "box-shadow" => {
                self.rm().shadows.clear();
                for part in split(v, ',') {
                    let w = words(part);
                    let n: Vec<f32> = w.iter().filter_map(|t| self.px(t)).collect();
                    if n.len() < 2 { continue; }
                    let color = w.iter().find_map(|t| self.color(t)).unwrap_or(self.s.i.color);
                    self.rm().shadows.push(Shadow { x: n[0], y: n[1], blur: n.get(2).copied().unwrap_or(0.0).min(100.0), spread: n.get(3).copied().unwrap_or(0.0), color, inset: w.iter().any(|t| t.ident() == Some("inset")) });
                }
            }
            "outline" => {
                let width = w.iter().find_map(|t| self.line_width(t)).unwrap_or(3.0);
                let style = w.iter().find_map(|t| t.ident().and_then(border_style));
                self.rm().outline = if width > 0.0 && style.is_some_and(|s| s != BorderStyle::None) { Some((width, w.iter().find_map(|t| self.color(t)).unwrap_or(self.s.i.color))) } else { None };
            }
            "outline-style" if kw == "none" => self.rm().outline = None,
            "background-color" => self.s.bg_color = self.color(first)?,
            "background-clip" | "-webkit-background-clip" => self.rm().bg_clip_text = kw == "text",
            "background" => {
                self.s.bg_color = Color::TRANSPARENT;
                self.s.bg.clear();
                for part in split(v, ',') { let b = self.background(part); self.s.bg.push(b); }
            }
            "background-image" => self.layers(v, |a, t, b| { b.image = words(t).first().and_then(|t| a.image(t)); }),
            "background-repeat" => self.layers(v, |_, t, b| { if let Some(r) = words(t).first().and_then(|t| t.ident()).and_then(repeat) { b.repeat = r; } }),
            "background-position" => self.layers(v, |a, t, b| { if let Some(p) = a.bg_pos(&words(t)) { b.pos = p; } }),
            "background-position-x" => self.layers(v, |a, t, b| { if let Some(p) = a.bg_pos(&words(t)) { b.pos.0 = p.0; } }),
            "background-position-y" => self.layers(v, |a, t, b| { if let Some(l) = a.len(t) { b.pos.1 = l; } }),
            "background-size" => self.layers(v, |a, t, b| { if let Some(s) = a.bg_size(&words(t)) { b.size = s; } }),
            "mask" | "-webkit-mask" => {
                let c = self.s.bg_color;
                let b = split(v, ',').first().map(|p| self.background(p));
                self.s.bg_color = c;
                self.rm().mask = b.filter(|b| b.image.is_some());
            }
            "mask-image" | "-webkit-mask-image" => { let i = self.image(first); if i.is_none() { self.rm().mask = None; } else { self.rm().mask.get_or_insert_with(Default::default).image = i; } }
            "mask-size" | "-webkit-mask-size" => if let Some(s) = self.bg_size(&w) { self.rm().mask.get_or_insert_with(Default::default).size = s; },
            "mask-position" | "-webkit-mask-position" => if let Some(p) = self.bg_pos(&w) { self.rm().mask.get_or_insert_with(Default::default).pos = p; },
            "mask-repeat" | "-webkit-mask-repeat" => if let Some(r) = repeat(kw) { self.rm().mask.get_or_insert_with(Default::default).repeat = r; },
            "border" => for s in 0..4 { self.border_side(s, &w); },
            "border-width" => self.s.border_width = four(w.iter().map(|t| self.line_width(t)).collect::<Option<_>>()?)?,
            "border-style" => self.s.border_style = four(w.iter().map(|t| t.ident().and_then(border_style)).collect::<Option<_>>()?)?,
            "border-color" => self.s.border_color = four(w.iter().map(|t| self.color(t).map(Some)).collect::<Option<_>>()?)?,
            "border-block" => for s in [0, 2] { self.border_side(s, &w); },
            "border-inline" => for s in [3, 1] { self.border_side(s, &w); },
            "border-radius" | "-webkit-border-radius" => {
                let h: Vec<&Tok> = w.iter().copied().take_while(|t| !t.is('/')).collect();
                self.s.radius = four(h.iter().map(|t| self.len1(t)).collect::<Option<_>>()?)?;
            }
            "border-top-left-radius" | "border-start-start-radius" => self.s.radius[0] = self.len1(first)?,
            "border-top-right-radius" | "border-start-end-radius" => self.s.radius[1] = self.len1(first)?,
            "border-bottom-right-radius" | "border-end-end-radius" => self.s.radius[2] = self.len1(first)?,
            "border-bottom-left-radius" | "border-end-start-radius" => self.s.radius[3] = self.len1(first)?,
            "flex-direction" => { self.s.column = kw.starts_with("column"); self.s.reverse = kw.ends_with("reverse"); }
            "flex-wrap" => { self.s.wrap = kw != "nowrap"; self.s.wrap_reverse = kw == "wrap-reverse"; }
            "flex-flow" => for t in &w { if let Tok::Ident(i) = t { let one = [(*t).clone()]; self.set(if i.contains("wrap") { "flex-wrap" } else { "flex-direction" }, &one); } },
            "flex-grow" => self.s.grow = number(v)?.max(0.0),
            "flex-shrink" => self.s.shrink = number(v)?.max(0.0),
            "flex-basis" => self.s.basis = if kw == "content" { Len::MaxContent } else { self.len(v)? },
            "flex" => {
                let (g, s, b) = match kw { "none" => (0.0, 0.0, Len::Auto), "auto" => (1.0, 1.0, Len::Auto), _ => {
                    let mut nums = vec![];
                    let mut basis = None;
                    for t in &w { match t { Tok::Num(n) if nums.len() < 2 => nums.push(*n), t => basis = self.len1(t) } }
                    (nums.first().copied().unwrap_or(1.0), nums.get(1).copied().unwrap_or(1.0), basis.unwrap_or(Len::Lin(0.0, 0.0)))
                } };
                self.s.grow = g; self.s.shrink = s; self.s.basis = b;
            }
            "order" => self.rm().order = number(v)? as i32,
            "justify-content" => self.s.justify_content = align(v)?,
            "align-items" => self.s.align_items = align(v)?,
            "align-self" => self.s.align_self = align(v)?,
            "align-content" => self.rm().align_content = align(v)?,
            "justify-items" => self.rm().justify_items = align(v)?,
            "justify-self" => self.rm().justify_self = align(v)?,
            "place-items" => { self.s.align_items = align(&v[..1])?; self.rm().justify_items = align(v)?; }
            "place-content" => { self.rm().align_content = align(&v[..1])?; self.s.justify_content = align(v)?; }
            "place-self" => { self.s.align_self = align(&v[..1])?; self.rm().justify_self = align(v)?; }
            "gap" | "grid-gap" => { let a = self.len1(first)?; self.s.gap = (a.clone(), match w.get(1) { Some(t) => self.len1(t)?, None => a }); }
            "row-gap" | "grid-row-gap" => self.s.gap.0 = self.len1(first)?,
            "column-gap" | "grid-column-gap" => self.s.gap.1 = self.len1(first)?,
            "grid-template-columns" => self.rm().grid_cols = self.template(v),
            "grid-template-rows" => self.rm().grid_rows = self.template(v),
            "grid-auto-rows" => self.rm().auto_rows = self.template(v).tracks,
            "grid-auto-columns" => self.rm().auto_cols = self.template(v).tracks,
            "grid-auto-flow" => self.rm().auto_flow_col = kw == "column",
            "grid-template-areas" => self.rm().areas = areas(v),
            "grid-template" | "grid" => {
                self.rm().areas = areas(v);
                let p: Vec<&[Tok]> = split(v, '/');
                let rows: Vec<Tok> = p[0].iter().filter(|t| !matches!(t, Tok::Str(_))).cloned().collect();
                self.rm().grid_rows = self.template(&rows);
                if let Some(c) = p.get(1) { self.rm().grid_cols = self.template(c); }
            }
            "grid-column" => self.rm().grid_col = grid_range(v)?,
            "grid-row" => self.rm().grid_row = grid_range(v)?,
            "grid-column-start" => self.rm().grid_col.0 = grid_line(v)?,
            "grid-column-end" => self.rm().grid_col.1 = grid_line(v)?,
            "grid-row-start" => self.rm().grid_row.0 = grid_line(v)?,
            "grid-row-end" => self.rm().grid_row.1 = grid_line(v)?,
            "grid-area" => {
                let p = split(v, '/').into_iter().map(grid_line).collect::<Option<Vec<_>>>()?;
                // A lone name applies to all four edges.
                let or = |i: usize, j: usize| p.get(i).cloned().unwrap_or_else(|| match p.get(j) { Some(n @ GridLine::Name(_)) => n.clone(), _ => GridLine::Auto });
                self.rm().grid_row = (p[0].clone(), or(2, 0));
                self.rm().grid_col = (or(1, 0), if p.len() > 1 { or(3, 1) } else { or(3, 0) });
            }
            _ => {
                if let Some(rest) = name.strip_prefix("margin-") { let i = side(rest)?; self.s.margin[i] = self.len(v)?; }
                else if let Some(rest) = name.strip_prefix("padding-") { let i = side(rest)?; self.s.padding[i] = self.len(v)?; }
                else if let Some(rest) = name.strip_prefix("inset-") { let i = side(rest)?; self.s.inset[i] = self.len(v)?; }
                else if let Some(rest) = name.strip_prefix("border-") {
                    if let Some(i) = side(rest) { self.border_side(i, &w); }
                    else if let Some(i) = rest.strip_suffix("-width").and_then(side) { self.s.border_width[i] = self.line_width(first)?; }
                    else if let Some(i) = rest.strip_suffix("-style").and_then(side) { self.s.border_style[i] = border_style(kw)?; }
                    else if let Some(i) = rest.strip_suffix("-color").and_then(side) { self.s.border_color[i] = Some(self.color(first)?); }
                }
                else if let Some(rest) = name.strip_prefix("-webkit-").or_else(|| name.strip_prefix("-moz-")).or_else(|| name.strip_prefix("-ms-")) {
                    if rest.starts_with("flex") || rest.starts_with("align") || rest.starts_with("justify") || matches!(rest, "transform" | "box-shadow" | "order" | "opacity" | "background-size") { self.set(rest, v); }
                }
            }
        }
        Some(())
    }

    fn font_size(&self, t: &Tok) -> Option<f32> {
        let p = self.parent.i.font_size;
        Some(match t {
            Tok::Ident(i) => match &**i { "xx-small" => 9.0, "x-small" => 10.0, "small" => 13.0, "medium" => 16.0, "large" => 18.0, "x-large" => 24.0, "xx-large" => 32.0, "xxx-large" => 48.0, "smaller" => p / 1.2, "larger" => p * 1.2, _ => return None },
            t => Len::parse(std::slice::from_ref(t), &Units { em: p, ..self.u })?.resolve(p)?,
        }.clamp(0.0, 2000.0))
    }
    fn line_height(&self, v: &[Tok]) -> Option<LineHeight> {
        if trim(v).first()?.ident() == Some("normal") { return Some(LineHeight::Normal); }
        if let Some(n) = number(v) { return Some(LineHeight::Num(n)); }
        Some(LineHeight::Px(self.len(v)?.resolve(self.s.i.font_size)?))
    }
    fn border_side(&mut self, i: usize, w: &[&Tok]) {
        self.s.border_width[i] = w.iter().find_map(|t| self.line_width(t)).unwrap_or(3.0);
        self.s.border_style[i] = w.iter().find_map(|t| t.ident().and_then(border_style)).unwrap_or(BorderStyle::None);
        self.s.border_color[i] = w.iter().find_map(|t| self.color(t));
    }
    fn layers(&mut self, v: &[Tok], f: impl Fn(&Self, &[Tok], &mut Background)) {
        let parts = split(v, ',');
        let mut bg = std::mem::take(&mut self.s.bg);
        while bg.len() < parts.len() { bg.push(Background::default()); }
        for (i, b) in bg.iter_mut().enumerate() { f(self, parts[i % parts.len()], b); }
        self.s.bg = bg;
    }
    fn background(&mut self, t: &[Tok]) -> Background {
        let mut b = Background::default();
        let w = words(t);
        let slash = w.iter().position(|t| t.is('/'));
        let mut pos = vec![];
        for (i, t) in w.iter().enumerate() {
            if let Some(img) = self.image(t) { b.image = Some(img); }
            else if let Some(c) = self.color(t) { self.s.bg_color = c; }
            else if let Some(r) = t.ident().and_then(repeat) { b.repeat = r; }
            else if slash.is_some_and(|s| i > s) { if i == slash.unwrap() + 1 { b.size = self.bg_size(&w[i..(i + 2).min(w.len())]).or_else(|| self.bg_size(&w[i..i + 1])).unwrap_or(BgSize::Auto); } }
            else if matches!(t.ident(), Some("left" | "right" | "top" | "bottom" | "center")) || self.len1(t).is_some_and(|l| !l.is_auto()) { pos.push(*t); }
        }
        if let Some(p) = self.bg_pos(&pos) { b.pos = p; }
        b
    }
    fn bg_pos(&self, w: &[&Tok]) -> Option<(Len, Len)> {
        let one = |t: &Tok| match t.ident() { Some("left" | "top") => Some(Len::ZERO), Some("right" | "bottom") => Some(Len::Lin(0.0, 1.0)), Some("center") => Some(Len::Lin(0.0, 0.5)), _ => self.len1(t) };
        let vertical = |t: &Tok| matches!(t.ident(), Some("top" | "bottom"));
        match w {
            [a] if vertical(a) => Some((Len::Lin(0.0, 0.5), one(a)?)),
            [a] => Some((one(a)?, Len::Lin(0.0, 0.5))),
            [a, b] if vertical(a) || matches!(b.ident(), Some("left" | "right")) => Some((one(b)?, one(a)?)),
            [a, b] => Some((one(a)?, one(b)?)),
            // "right 10px top 5px": offsets from the named edges.
            [a, x, b, y] => {
                let edge = |e: &Tok, o: &Tok| { let o = self.px(o)?; Some(if matches!(e.ident(), Some("right" | "bottom")) { Len::Lin(-o, 1.0) } else { Len::px(o) }) };
                if vertical(a) { Some((edge(b, y)?, edge(a, x)?)) } else { Some((edge(a, x)?, edge(b, y)?)) }
            }
            _ => None,
        }
    }
    fn bg_size(&self, w: &[&Tok]) -> Option<BgSize> {
        match w.first()?.ident() { Some("cover") => return Some(BgSize::Cover), Some("contain") => return Some(BgSize::Contain), _ => {} }
        let a = self.len1(w[0])?;
        let b = match w.get(1) { Some(t) => self.len1(t)?, None => Len::Auto };
        Some(if a.is_auto() && b.is_auto() { BgSize::Auto } else { BgSize::Size(a, b) })
    }
    fn image(&self, t: &Tok) -> Option<BgImage> {
        match t {
            Tok::Url(u) => Some(BgImage::Url(u.to_string())),
            Tok::Func(n, a) if n.ends_with("image-set") => a.iter().find_map(|t| match t { Tok::Str(s) | Tok::Url(s) => Some(BgImage::Url(s.to_string())), _ => None }),
            Tok::Func(n, a) if n.contains("gradient") => {
                let parts = split(a, ',');
                let radial = !n.contains("linear");
                let mut g = Gradient { radial, angle: 180.0, corner: None, stops: vec![], repeating: n.contains("repeating") };
                let mut start = 0;
                let head = words(parts.first()?);
                if !head.iter().any(|t| self.color(t).is_some()) {
                    start = 1;
                    if !radial {
                        match head.first()? {
                            Tok::Dim(d, u) => g.angle = match &**u { "deg" => *d, "turn" => d * 360.0, "rad" => d.to_degrees(), "grad" => d * 0.9, _ => return None },
                            _ => {
                                let has = |k: &str| head.iter().any(|t| t.ident() == Some(k));
                                let x = has("right") as i32 as f32 - has("left") as i32 as f32;
                                let y = has("bottom") as i32 as f32 - has("top") as i32 as f32;
                                if x != 0.0 && y != 0.0 { g.corner = Some((x, y)); } else { g.angle = x.atan2(-y).to_degrees(); }
                            }
                        }
                    }
                }
                for p in &parts[start..] {
                    let w = words(p);
                    let Some(c) = w.iter().find_map(|t| self.color(t)) else { continue };
                    let pos: Vec<Len> = w.iter().filter(|t| self.color(t).is_none()).filter_map(|t| self.len1(t)).collect();
                    if pos.is_empty() { g.stops.push((c, None)); } else { for l in pos { g.stops.push((c, Some(l))); } }
                }
                (!g.stops.is_empty()).then(|| BgImage::Gradient(Rc::new(g)))
            }
            _ => None,
        }
    }

    fn track(&self, t: &Tok) -> Option<Track> {
        Some(match t {
            Tok::Dim(n, u) if &**u == "fr" => Track::Fr(*n),
            Tok::Func(n, a) if &**n == "minmax" => { let p = split(a, ','); Track::MinMax(Box::new(self.track(p.first()?.first()?)?), Box::new(self.track(p.get(1)?.first()?)?)) }
            Tok::Func(n, _) if &**n == "fit-content" => Track::Auto,
            t => match self.len1(t)? { Len::Auto => Track::Auto, l => Track::Len(l) },
        })
    }
    fn template(&self, v: &[Tok]) -> Template {
        let mut out = Template::default();
        if v.first().and_then(|t| t.ident()) == Some("none") { return out; }
        for t in v {
            match t {
                Tok::Func(n, a) if &**n == "repeat" => {
                    let Some(c) = a.iter().position(|t| t.is(',')) else { continue };
                    let inner = self.template(&a[c + 1..]);
                    match trim(&a[..c]).first() {
                        Some(Tok::Num(k)) => for _ in 0..(*k as usize).min(200) {
                            let at = out.tracks.len();
                            out.names.extend(inner.names.iter().map(|(n, i)| (n.clone(), i + at)));
                            out.tracks.extend(inner.tracks.clone());
                        },
                        _ => if !inner.tracks.is_empty() { out.auto_repeat = Some((out.tracks.len(), inner.tracks)); },
                    }
                }
                Tok::Block('[', n) => { let at = out.tracks.len(); for t in n.iter() { if let Some(i) = t.ident() { out.names.push((i.to_string(), at)); } } }
                t => if let Some(t) = self.track(t) { out.tracks.push(t); },
            }
        }
        out
    }
}

fn side(s: &str) -> Option<usize> { match s { "top" | "block-start" => Some(0), "right" | "inline-end" => Some(1), "bottom" | "block-end" => Some(2), "left" | "inline-start" => Some(3), _ => None } }
fn overflow(k: &str) -> Option<Overflow> { Some(match k { "visible" => Overflow::Visible, "hidden" | "clip" => Overflow::Hidden, "auto" | "scroll" | "overlay" => Overflow::Scroll, _ => return None }) }
fn repeat(k: &str) -> Option<(bool, bool)> { Some(match k { "repeat" | "round" | "space" => (true, true), "no-repeat" => (false, false), "repeat-x" => (true, false), "repeat-y" => (false, true), _ => return None }) }
fn families(v: &[Tok]) -> Vec<String> {
    split(v, ',').into_iter().map(|p| match p { [Tok::Str(s)] => s.to_string(), p => p.iter().filter_map(|t| t.ident()).collect::<Vec<_>>().join(" ") }).filter(|s| !s.is_empty()).collect()
}
fn areas(v: &[Tok]) -> Vec<Vec<String>> { v.iter().filter_map(|t| if let Tok::Str(s) = t { Some(s.split_whitespace().map(str::to_string).collect()) } else { None }).collect() }
fn grid_line(v: &[Tok]) -> Option<GridLine> {
    Some(match words(v).as_slice() {
        [Tok::Num(n)] => GridLine::Line(*n as i32),
        [Tok::Ident(a), Tok::Num(n)] | [Tok::Num(n), Tok::Ident(a)] if &**a == "span" => GridLine::Span((*n as u32).clamp(1, 100)),
        [Tok::Ident(a)] if &**a == "auto" => GridLine::Auto,
        [Tok::Ident(a), ..] => GridLine::Name(a.to_string()),
        _ => return None,
    })
}
fn grid_range(v: &[Tok]) -> Option<(GridLine, GridLine)> {
    let p = split(v, '/');
    let a = grid_line(p[0])?;
    let b = match p.get(1) { Some(t) => grid_line(t)?, None => match &a { n @ GridLine::Name(_) => n.clone(), _ => GridLine::Auto } };
    Some((a, b))
}

/// Parses a colour string, for callers outside the cascade.
pub fn parse_color(s: &str) -> Option<Color> { color(tokenize(s).first()?, Color::BLACK) }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html::parse_document;

    fn styled(html: &str, css: &str) -> (Document, Styles) {
        let d = parse_document(html);
        let e = { let m = Media { width: 800.0, height: 600.0, dark: false }; Engine::new(&[Compiled::new(&[Rc::new(parse_sheet(css))], m)], m) };
        let s = e.style_tree(&d, &MatchState::default(), 0, &HashMap::new());
        (d, s)
    }
    fn one(html: &str, css: &str, tag: &str) -> ComputedStyle { let (d, s) = styled(html, css); (*s[&d.find_tag(tag).unwrap()].own).clone() }

    #[test] fn cascade_order() {
        let red = Color::rgb(255, 0, 0);
        let blue = Color::rgb(0, 0, 255);
        assert_eq!(one("<p id=a class=b>", "#a{color:red} .b{color:blue} p{color:lime}", "p").i.color, red);
        assert_eq!(one("<p style='color:blue'>", "p{color:red}", "p").i.color, blue);
        assert_eq!(one("<p style='color:blue'>", "p{color:red!important}", "p").i.color, red);
        assert_eq!(one("<p>", "p{color:red} @layer x{p{color:blue}}", "p").i.color, red);
        assert_eq!(one("<p>", "@layer a,b; @layer b{p{color:red}} @layer a{p{color:blue}}", "p").i.color, red);
        assert_eq!(one("<font color=red>", "font{color:blue}", "font").i.color, blue);
        assert_eq!(one("<font color=red>", "", "font").i.color, red);
    }
    #[test] fn inheritance_and_units() {
        let s = one("<div><p>", "div{font-size:20px;color:red;margin:1px} p{font-size:1.5em;padding:1em;width:calc(50% - 1rem)}", "p");
        assert_eq!((s.i.font_size, s.padding[0].clone(), s.i.color), (30.0, Len::px(30.0), Color::rgb(255, 0, 0)));
        assert_eq!(s.width, Len::Lin(-16.0, 0.5));
        assert_eq!(one("<div><p>", "div{border:1px solid red} p{border:inherit}", "p").border(0), 1.0);
    }
    #[test] fn variables() {
        let css = ":root{--a:10px;--b:var(--a);--loop:var(--loop)} p{margin:var(--b) var(--none, 3px);padding:5px;padding:var(--loop)}";
        let s = one("<p>", css, "p");
        assert_eq!((s.margin[0].clone(), s.margin[1].clone(), s.padding[0].clone()), (Len::px(10.0), Len::px(3.0), Len::px(5.0)));
        let s = one("<p>", ":root{--a:1px;--b:var(--a)} p{--a:9px;margin:var(--b);padding:var(--a)}", "p");
        assert_eq!((s.margin[0].clone(), s.padding[0].clone()), (Len::px(1.0), Len::px(9.0)), "references resolve where they are set");
    }
    #[test] fn shorthands() {
        let s = one("<p>", "p{font:italic bold 12px/2 Foo, 'Bar Baz', serif;flex:1;background:url(x.png) no-repeat center/cover #123;border-left:2px dashed}", "p");
        assert!(s.i.weight == 700 && s.i.italic && s.i.font_size == 12.0 && s.i.line_height == LineHeight::Num(2.0));
        assert_eq!(*s.i.families, ["Foo", "Bar Baz", "serif"]);
        assert_eq!((s.grow, s.basis.clone()), (1.0, Len::ZERO));
        assert_eq!((s.bg_color, s.bg[0].size.clone(), s.bg[0].repeat), (Color::hex(0x112233), BgSize::Cover, (false, false)));
        assert_eq!((s.border(3), s.border(0)), (2.0, 0.0));
    }
    #[test] fn pseudo_content() {
        let (d, s) = styled("<p title=hey>x", "p::before{content:attr(title)} p::after{content:'\\2192'}");
        let p = &s[&d.find_tag("p").unwrap()];
        assert_eq!(p.before().unwrap().content.as_deref(), Some("hey"));
        assert_eq!(p.after().unwrap().content.as_deref(), Some("\u{2192}"));
    }
}
