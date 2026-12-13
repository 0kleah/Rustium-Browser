//! Works out which elements a document change can restyle.
//!
//! Each stylesheet set is summarised as a table from "things selectors look at" (a class, an
//! attribute, the hover state, ...) to the elements that could start or stop matching when that
//! thing changes. Everything else keeps its style.
use crate::css::selector::{Comb, Selector, Simple};
use crate::dom::{Change, Document, NodeId, ROOT};
use crate::style::{bit, Filter};
use std::collections::{HashMap, HashSet};

const ALL: Filter = [u64::MAX; 4];

/// What has to be rechecked when a key changes on an element.
#[derive(Clone, Copy, Default)]
struct Effect {
    own: bool,
    /// Descendants having one of these tags, ids or classes.
    below: Filter,
    /// The same for later siblings and their descendants.
    beside: Filter,
    /// The key occurs inside `:has()`.
    has: bool,
}

#[derive(Clone, Copy)]
enum Place { Own, Below, Beside }

/// An element that a `:has()` is attached to.
struct Anchor { own: Filter, place: Place, subject: Filter }

#[derive(Default)]
pub struct Features { keys: HashMap<u64, Effect>, anchors: Vec<Anchor>, structural: Effect }

fn or(a: &mut Filter, b: &Filter) { for i in 0..4 { a[i] |= b[i]; } }
pub fn overlap(a: &Filter, b: &Filter) -> bool { (0..4).any(|i| a[i] & b[i] != 0) }
fn key(kind: u8, s: &str) -> u64 { s.bytes().fold(0xcbf2_9ce4_8422_2325u64 ^ ((kind as u64) << 56), |h, b| (h ^ b.to_ascii_lowercase() as u64).wrapping_mul(0x100_0000_01b3)) }

const ID: u8 = 1;
const CLASS: u8 = 2;
const ATTR: u8 = 3;
const STATE: u8 = 4;

/// One bit that every element matching the compound must have, or everything if there is none.
fn subject(parts: &[Simple]) -> Filter {
    let mut f = [0; 4];
    let mut pick = |b: u8| f[(b >> 6) as usize] |= 1 << (b & 63);
    if let Some(i) = parts.iter().find_map(|s| if let Simple::Id(i) = s { Some(i) } else { None }) { pick(bit(1, i)); }
    else if let Some(c) = parts.iter().find_map(|s| if let Simple::Class(c) = s { Some(c) } else { None }) { pick(bit(2, c)); }
    else if let Some(t) = parts.iter().find_map(|s| if let Simple::Tag(t) = s { Some(t) } else { None }) { pick(bit(0, t)); }
    else { return ALL; }
    f
}

impl Features {
    pub fn add(&mut self, sel: &Selector) {
        let target = match &sel.slotted { Some(l) => l.iter().fold([0; 4], |mut f, s| { or(&mut f, &subject(&s.parts[0].0)); f }), None => subject(&sel.parts[0].0) };
        for s in sel.slotted.iter().flat_map(|l| l.iter()) { self.selector(s, Place::Own, &target); }
        // The slot that a `::slotted()` rule names is an ancestor of what it styles.
        self.selector(sel, if sel.slotted.is_some() { Place::Below } else { Place::Own }, &target);
    }

    fn selector(&mut self, sel: &Selector, base: Place, target: &Filter) {
        let mut place = base;
        for (i, (compound, _)) in sel.parts.iter().enumerate() {
            if i > 0 {
                place = match (sel.parts[i - 1].1, place) { (Comb::Next | Comb::Later, _) | (_, Place::Beside) => Place::Beside, _ => Place::Below };
            }
            for s in compound { self.simple(s, compound, place, target); }
        }
    }

    fn mark(&mut self, k: u64, place: Place, target: &Filter) {
        let e = self.keys.entry(k).or_default();
        match place { Place::Own => e.own = true, Place::Below => or(&mut e.below, target), Place::Beside => { or(&mut e.beside, target); or(&mut e.below, target); } }
    }

    fn simple(&mut self, s: &Simple, compound: &[Simple], place: Place, target: &Filter) {
        let mut attr = |n: &str| self.mark(key(ATTR, n), place, target);
        match s {
            Simple::Any | Simple::Tag(_) | Simple::Root | Simple::Never => {}
            Simple::Id(i) => self.mark(key(ID, i), place, target),
            Simple::Class(c) => self.mark(key(CLASS, c), place, target),
            Simple::Attr(t) => { attr(&t.name); if matches!(&*t.name, "class" | "id") { self.mark(key(STATE, &t.name), place, target); } }
            Simple::Link => attr("href"),
            Simple::Checked => attr("checked"),
            Simple::Disabled | Simple::Enabled => attr("disabled"),
            Simple::Required | Simple::Optional => attr("required"),
            Simple::PlaceholderShown => { attr("value"); attr("placeholder"); }
            Simple::PopoverOpen => attr("popover"),
            Simple::Hover => self.mark(key(STATE, "hover"), place, target),
            Simple::Active => self.mark(key(STATE, "active"), place, target),
            Simple::Focus | Simple::FocusWithin => self.mark(key(STATE, "focus"), place, target),
            Simple::Nth { .. } | Simple::OnlyChild | Simple::OnlyOfType | Simple::Empty => match place {
                Place::Own => self.structural.own = true,
                Place::Below => or(&mut self.structural.below, target),
                Place::Beside => { or(&mut self.structural.beside, target); or(&mut self.structural.below, target); }
            },
            Simple::Is(l) | Simple::Not(l) | Simple::Host(Some(l)) | Simple::HostContext(l) => for x in l { self.selector(x, place, target); },
            Simple::Host(None) => {}
            Simple::Has(l) => {
                self.anchors.push(Anchor { own: subject(compound), place, subject: *target });
                let mut inner = Features::default();
                for (_, x) in l { inner.selector(x, Place::Own, &ALL); }
                for k in inner.keys.into_keys() { self.keys.entry(k).or_default().has = true; }
            }
        }
    }
}

/// Elements to restyle. `path` holds their ancestors, so a walk from the root can find them.
#[derive(Default)]
pub struct Marks { pub everything: bool, pub own: HashSet<NodeId>, pub below: HashMap<NodeId, Filter>, pub path: HashSet<NodeId> }

impl Marks {
    pub fn is_empty(&self) -> bool { !self.everything && self.own.is_empty() && self.below.is_empty() }

    fn own(&mut self, n: NodeId) { self.own.insert(n); }
    fn below(&mut self, n: NodeId, f: &Filter) { if *f != [0; 4] { or(self.below.entry(n).or_insert([0; 4]), f); } }

    fn apply(&mut self, doc: &Document, n: NodeId, e: &Effect, fs: &[&Features]) {
        if e.own { self.own(n); }
        self.below(n, &e.below);
        if e.beside != [0; 4] { self.beside(doc, n, &e.beside); }
        if e.has { self.has_changed(doc, n, fs); }
    }
    fn beside(&mut self, doc: &Document, n: NodeId, f: &Filter) {
        let Some(p) = doc.parent(n) else { return };
        let sib = doc.children(p);
        for s in sib.iter().skip_while(|s| **s != n).skip(1) { if doc.el(*s).is_some() { self.own(*s); self.below(*s, f); } }
    }
    fn key(&mut self, doc: &Document, n: NodeId, k: u64, fs: &[&Features]) { for f in fs { if let Some(e) = f.keys.get(&k) { self.apply(doc, n, e, fs); } } }

    /// Rechecks elements whose `:has()` may look at `n`: its ancestors and theirs and its own siblings.
    fn has_changed(&mut self, doc: &Document, n: NodeId, fs: &[&Features]) {
        if fs.iter().all(|f| f.anchors.is_empty()) { return; }
        let mut cur = Some(n);
        while let Some(c) = cur {
            let around: Vec<NodeId> = doc.parent(c).map(|p| doc.children(p).iter().copied().take_while(|s| *s != c).collect()).unwrap_or_default();
            for x in around.into_iter().chain([c]) {
                let Some(bits) = own_bits(doc, x) else { continue };
                for a in fs.iter().flat_map(|f| &f.anchors).filter(|a| overlap(&a.own, &bits)) {
                    match a.place { Place::Own => self.own(x), Place::Below => self.below(x, &a.subject), Place::Beside => { self.below(x, &a.subject); self.beside(doc, x, &a.subject); } }
                }
            }
            cur = doc.composed_parent(c);
        }
    }
}

/// Filter bits of an element's tag, id and classes.
pub fn own_bits(doc: &Document, n: NodeId) -> Option<Filter> {
    let e = doc.el(n)?;
    let mut f = [0; 4];
    let mut set = |b: u8| f[(b >> 6) as usize] |= 1 << (b & 63);
    set(bit(0, &e.tag));
    if let Some(i) = e.attr("id") { set(bit(1, i)); }
    for c in e.classes() { set(bit(2, c)); }
    Some(f)
}

/// An element and everything that contains it.
pub fn chain(doc: &Document, n: Option<NodeId>) -> Vec<NodeId> { std::iter::successors(n, |n| doc.composed_parent(*n)).collect() }

/// Translates recorded document changes and state changes into elements to restyle.
pub fn collect(doc: &Document, changes: &[Change], states: &[(&str, &[NodeId], &[NodeId])], fs: &[&Features]) -> Marks {
    let mut m = Marks::default();
    for c in changes {
        match c {
            Change::Attr { node, name, old } => {
                if !doc.is_connected(*node) { continue; }
                m.own(*node);
                let new = doc.attr(*node, name);
                match name.as_str() {
                    "class" => {
                        let words = |s: Option<&str>| -> HashSet<String> { s.unwrap_or("").split_ascii_whitespace().map(str::to_string).collect() };
                        for w in words(old.as_deref()).symmetric_difference(&words(new)) { m.key(doc, *node, key(CLASS, w), fs); }
                        m.key(doc, *node, key(STATE, "class"), fs);
                    }
                    "id" => { for v in [old.as_deref(), new].into_iter().flatten() { m.key(doc, *node, key(ID, v), fs); } m.key(doc, *node, key(STATE, "id"), fs); }
                    // Which light children a slot shows depends on these.
                    "slot" | "name" if !doc.hosts.is_empty() => { if let Some(p) = doc.parent(*node) { m.below(p, &ALL); } m.below(*node, &ALL); m.key(doc, *node, key(ATTR, name), fs); }
                    "cellpadding" | "border" if doc.tag(*node) == "table" => m.below(*node, &ALL),
                    _ => m.key(doc, *node, key(ATTR, name), fs),
                }
            }
            Change::State(node, names) => if doc.is_connected(*node) { m.own(*node); for n in *names { m.key(doc, *node, key(ATTR, n), fs); } },
            Change::Children(p) => {
                if !doc.is_connected(*p) { continue; }
                m.own(*p);
                for f in fs {
                    let s = &f.structural;
                    m.below(*p, &s.below);
                    if s.beside != [0; 4] { m.beside(doc, *p, &s.beside); }
                }
                // Siblings can match `:first-child`, `a + b` and the like differently now.
                for c in doc.children(*p) { if doc.el(*c).is_some() { m.own(*c); } }
                if fs.iter().any(|f| !f.anchors.is_empty()) { m.has_changed(doc, *p, fs); }
                if doc.el(*p).is_some_and(|e| e.shadow.is_some()) || doc.tag(*p) == "slot" { m.below(*p, &ALL); }
            }
            Change::Moved(_) => {}
            Change::Slots(h) => m.below(*h, &ALL),
            Change::Text(p) => if doc.is_connected(*p) { m.own(*p); for f in fs { if f.structural.below != [0; 4] { m.below(*p, &f.structural.below); } } },
        }
    }
    for (name, old, new) in states {
        // Only elements that entered or left the hovered (focused, active) chain matter.
        let (a, b): (HashSet<NodeId>, HashSet<NodeId>) = (old.iter().copied().collect(), new.iter().copied().collect());
        for n in a.symmetric_difference(&b) { if doc.el(*n).is_some() && doc.is_connected(*n) { m.key(doc, *n, key(STATE, name), fs); } }
        // Focus affects the focused element itself even when it stays in the chain.
        if *name == "focus" && old.first() != new.first() { for n in [old.first(), new.first()].into_iter().flatten() { if doc.is_connected(*n) { m.key(doc, *n, key(STATE, name), fs); } } }
    }
    m.find_paths(doc);
    m
}

impl Marks {
    fn find_paths(&mut self, doc: &Document) {
        let marked: Vec<NodeId> = self.own.iter().chain(self.below.keys()).copied().collect();
        for n in marked { mark_path(doc, n, &mut self.path); }
    }
}

/// Adds every element that displays `n`, directly or through slots, to `path`.
pub fn mark_path(doc: &Document, n: NodeId, path: &mut HashSet<NodeId>) {
    let mut cur = Some(n);
    while let Some(c) = cur {
        if c != n && !path.insert(c) { return; }
        if !doc.hosts.is_empty() { if let Some(s) = crate::style::slot_of(doc, c) { mark_path(doc, s, path); path.insert(s); } }
        cur = doc.composed_parent(c);
    }
    path.insert(ROOT);
}
