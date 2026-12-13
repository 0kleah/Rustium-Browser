//! Selector parsing and matching.
use super::token::{intern, split, trim, Tok};
use crate::dom::{Document, NodeData, NodeId};
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Comb { Descendant, Child, Next, Later }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pseudo { None, Before, After, Placeholder, Marker }

#[derive(Debug, Clone)]
pub enum Simple {
    Any,
    Tag(Rc<str>),
    Id(Rc<str>),
    Class(Rc<str>),
    Attr(Box<AttrTest>),
    Nth { a: i32, b: i32, last: bool, of_type: bool },
    OnlyChild, OnlyOfType, Root, Empty, Link, Hover, Focus, FocusWithin, PopoverOpen, Active, Checked, Disabled, Enabled, Required, Optional, PlaceholderShown,
    /// `:host` or `:host(...)`.
    Host(Option<Vec<Selector>>),
    HostContext(Vec<Selector>),
    Is(Vec<Selector>),
    Not(Vec<Selector>),
    Has(Vec<(Comb, Selector)>),
    /// Valid, but never true here (e.g. `:visited`).
    Never,
}

/// `[name op value]`; `op` is a space for a bare `[name]`.
#[derive(Debug, Clone)]
pub struct AttrTest { pub name: Rc<str>, pub op: char, pub value: Rc<str>, pub ci: bool }

/// Compounds are stored right to left; each `Comb` links to the next entry.
#[derive(Debug, Clone)]
pub struct Selector { pub parts: Box<[(Box<[Simple]>, Comb)]>, pub pseudo: Pseudo, pub specificity: u32, /// The argument of `::slotted()`; `parts` then describe the slot.
    pub slotted: Option<Box<[Selector]>> }

#[derive(Default, Clone, Copy)]
pub struct MatchState { pub hover: Option<NodeId>, pub focus: Option<NodeId>, pub active: Option<NodeId>, /// The host whose shadow styles are being matched.
    pub host: Option<NodeId> }

/// Parses a selector list; `None` if any selector is invalid, as CSS requires.
pub fn parse_list(toks: &[Tok]) -> Option<Vec<Selector>> { split(toks, ',').into_iter().map(parse).collect() }
fn parse_forgiving(toks: &[Tok]) -> Vec<Selector> { split(toks, ',').into_iter().filter_map(parse).collect() }

fn combinator(t: &Tok) -> Option<Comb> {
    match t { Tok::Delim('>') => Some(Comb::Child), Tok::Delim('+') => Some(Comb::Next), Tok::Delim('~') => Some(Comb::Later), _ => None }
}

fn parse(toks: &[Tok]) -> Option<Selector> {
    let mut toks = trim(toks);
    let mut slotted = None;
    if let Some(i) = toks.iter().position(|t| matches!(t, Tok::Func(n, _) if &**n == "slotted")) {
        // Only a pseudo-element such as ::before may follow, and those are not supported here.
        if i + 1 != toks.len() || i < 2 { return None; }
        if let Tok::Func(_, a) = &toks[i] { slotted = Some(parse_list(a)?.into_boxed_slice()); }
        toks = trim(&toks[..i - 2]);
        if toks.is_empty() { toks = &[Tok::Delim('*')]; }
    }
    let mut parts: Vec<(Box<[Simple]>, Comb)> = vec![];
    let mut cur: Vec<Simple> = vec![];
    let mut comb = Comb::Descendant;
    let mut pseudo = Pseudo::None;
    let mut i = 0;
    while i < toks.len() {
        if toks[i] == Tok::Ws || combinator(&toks[i]).is_some() {
            let mut c = Comb::Descendant;
            while i < toks.len() {
                if let Some(x) = combinator(&toks[i]) { c = x; } else if toks[i] != Tok::Ws { break; }
                i += 1;
            }
            if cur.is_empty() || i >= toks.len() { return None; }
            parts.push((std::mem::take(&mut cur).into(), comb));
            comb = c;
            continue;
        }
        i += simple(&toks[i..], &mut cur, &mut pseudo)?;
    }
    if cur.is_empty() { if pseudo == Pseudo::None { return None; } cur.push(Simple::Any); }
    parts.push((cur.into(), comb));
    // `comb` so far links each compound to the one before it; re-pair for right-to-left matching.
    parts.reverse();
    let mut spec = parts.iter().flat_map(|(s, _)| s).map(specificity).sum::<u32>();
    if pseudo != Pseudo::None { spec += 1; }
    if let Some(l) = &slotted { spec += 1 + l.iter().map(|s| s.specificity).max().unwrap_or(0); }
    Some(Selector { parts: parts.into(), pseudo, specificity: spec, slotted })
}

fn specificity(s: &Simple) -> u32 {
    match s {
        Simple::Any => 0,
        Simple::Tag(_) => 1,
        Simple::Id(_) => 1 << 16,
        Simple::Host(Some(l)) | Simple::HostContext(l) => (1 << 8) + l.iter().map(|s| s.specificity).max().unwrap_or(0),
        Simple::Is(l) | Simple::Not(l) => l.iter().map(|s| s.specificity).max().unwrap_or(0),
        Simple::Has(l) => l.iter().map(|s| s.1.specificity).max().unwrap_or(0),
        _ => 1 << 8,
    }
}

/// Parses one simple selector, returning how many tokens it used.
fn simple(t: &[Tok], out: &mut Vec<Simple>, pseudo: &mut Pseudo) -> Option<usize> {
    if *pseudo != Pseudo::None && !t[0].is(':') { return None; }
    match &t[0] {
        Tok::Delim('*') => { out.push(Simple::Any); Some(1) }
        Tok::Delim('&') => { out.push(Simple::Any); Some(1) }
        Tok::Ident(n) => { if !out.is_empty() { return None; } out.push(Simple::Tag(intern(&n.to_ascii_lowercase()))); Some(1) }
        Tok::Hash(n) => { out.push(Simple::Id(n.clone())); Some(1) }
        Tok::Delim('.') => { out.push(Simple::Class(intern(t.get(1)?.ident()?))); Some(2) }
        Tok::Block('[', a) => {
            let a: Vec<&Tok> = a.iter().filter(|t| **t != Tok::Ws).collect();
            let name = intern(&a.first()?.ident()?.to_ascii_lowercase());
            if a.len() == 1 { out.push(Simple::Attr(Box::new(AttrTest { name, op: ' ', value: intern(""), ci: false }))); return Some(1); }
            let (op, k) = match a[1] { Tok::Delim('=') => ('=', 2), Tok::Delim(c @ ('~' | '|' | '^' | '$' | '*')) if a.get(2)?.is('=') => (*c, 3), _ => return None };
            let value = match a.get(k)? { Tok::Str(s) | Tok::Ident(s) => s.clone(), Tok::Num(n) => n.to_string().into(), _ => return None };
            let ci = a.get(k + 1).and_then(|t| t.ident()).is_some_and(|i| i.eq_ignore_ascii_case("i")) || &*name == "type";
            out.push(Simple::Attr(Box::new(AttrTest { name, op, value, ci })));
            Some(1)
        }
        Tok::Delim(':') => {
            let double = t.get(1)?.is(':');
            let k = 1 + double as usize;
            match t.get(k)? {
                Tok::Ident(n) => {
                    let n = n.to_ascii_lowercase();
                    let p = match n.as_str() {
                        "before" => Pseudo::Before,
                        "after" => Pseudo::After,
                        "placeholder" | "-webkit-input-placeholder" => Pseudo::Placeholder,
                        "marker" => Pseudo::Marker,
                        _ => Pseudo::None,
                    };
                    if p != Pseudo::None { *pseudo = p; return Some(k + 1); }
                    if double || matches!(n.as_str(), "first-line" | "first-letter") {
                        // Browsers accept unknown -webkit- pseudo-elements; they simply match nothing.
                        out.push(Simple::Never);
                        return Some(k + 1);
                    }
                    let nth = |a, b, last, of_type| Simple::Nth { a, b, last, of_type };
                    out.push(match n.as_str() {
                        "first-child" => nth(0, 1, false, false),
                        "last-child" => nth(0, 1, true, false),
                        "first-of-type" => nth(0, 1, false, true),
                        "last-of-type" => nth(0, 1, true, true),
                        "only-child" => Simple::OnlyChild,
                        "only-of-type" => Simple::OnlyOfType,
                        "root" => Simple::Root,
                        "host" => Simple::Host(None),
                        "scope" => Simple::Any,
                        "empty" => Simple::Empty,
                        "link" | "any-link" => Simple::Link,
                        "hover" => Simple::Hover,
                        "focus" | "focus-visible" => Simple::Focus,
                        "focus-within" => Simple::FocusWithin,
                        "popover-open" => Simple::PopoverOpen,
                        "active" => Simple::Active,
                        "checked" => Simple::Checked,
                        "disabled" => Simple::Disabled,
                        "enabled" => Simple::Enabled,
                        "required" => Simple::Required,
                        "optional" => Simple::Optional,
                        "placeholder-shown" => Simple::PlaceholderShown,
                        "defined" => Simple::Any,
                        "visited" | "target" | "indeterminate" | "invalid" | "valid" | "user-invalid" | "user-valid" | "fullscreen" | "autofill" | "modal"
                            | "read-only" | "read-write" | "default" | "in-range" | "out-of-range" | "target-within" | "open" => Simple::Never,
                        _ if n.starts_with("-webkit-") || n.starts_with("-moz-") => Simple::Never,
                        _ => return None,
                    });
                    Some(k + 1)
                }
                Tok::Func(n, a) => {
                    if double { out.push(Simple::Never); return Some(k + 1); }
                    out.push(match &**n {
                        "not" => Simple::Not(parse_list(a)?),
                        "is" | "where" | "matches" | "-webkit-any" => {
                            let mut l = parse_forgiving(a);
                            if &**n == "where" { for s in &mut l { s.specificity = 0; } }
                            Simple::Is(l)
                        }
                        "has" => Simple::Has(split(a, ',').into_iter().filter_map(|p| match p.first().and_then(combinator) {
                            Some(c) => Some((c, parse(&p[1..])?)),
                            None => Some((Comb::Descendant, parse(p)?)),
                        }).collect()),
                        "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
                            let (a, b) = parse_nth(a)?;
                            Simple::Nth { a, b, last: n.contains("last"), of_type: n.contains("type") }
                        }
                        "host" => Simple::Host(Some(parse_list(a)?)),
                        "host-context" => Simple::HostContext(parse_list(a)?),
                        "lang" | "dir" | "state" => Simple::Never,
                        _ => return None,
                    });
                    Some(k + 1)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn parse_nth(t: &[Tok]) -> Option<(i32, i32)> {
    let s: String = super::token::to_css(t).split(" of ").next()?.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    match s.as_str() { "odd" => return Some((2, 1)), "even" => return Some((2, 0)), _ => {} }
    let int = |s: &str| s.strip_prefix('+').unwrap_or(s).parse::<i32>().ok();
    match s.split_once('n') {
        None => Some((0, int(&s)?)),
        Some((a, b)) => {
            let a = match a { "" | "+" => 1, "-" => -1, _ => int(a)? };
            Some((a, if b.is_empty() { 0 } else { int(b)? }))
        }
    }
}

fn prev_element(doc: &Document, n: NodeId) -> Option<NodeId> {
    let sib = doc.children(doc.parent(n)?);
    let i = sib.iter().position(|c| *c == n)?;
    sib[..i].iter().rev().copied().find(|s| doc.el(*s).is_some())
}

impl Selector {
    /// True if the subject is the shadow host itself.
    pub fn targets_host(&self) -> bool { self.parts[0].0.iter().any(|s| matches!(s, Simple::Host(_) | Simple::HostContext(_))) }

    pub fn matches(&self, doc: &Document, n: NodeId, st: &MatchState) -> bool { self.match_from(0, doc, n, st) }

    fn match_from(&self, i: usize, doc: &Document, n: NodeId, st: &MatchState) -> bool {
        let (compound, comb) = &self.parts[i];
        if doc.el(n).is_none() || !compound.iter().all(|s| matches_simple(s, doc, n, st)) { return false; }
        if i + 1 == self.parts.len() { return true; }
        let mut cur = n;
        loop {
            let next = match comb { Comb::Descendant | Comb::Child => doc.parent(cur), _ => prev_element(doc, cur) };
            // The tree above a shadow root is visible only as `:host`.
            if let Some(h) = next.and_then(|r| doc.hosts.get(&r)) { return st.host == Some(*h) && i + 2 == self.parts.len() && matches!(self.parts[i + 1].0.iter().find(|s| matches!(s, Simple::Host(_) | Simple::HostContext(_))), Some(_)) && self.match_from(i + 1, doc, *h, st); }
            let Some(x) = next else { return false };
            if self.match_from(i + 1, doc, x, st) { return true; }
            if matches!(comb, Comb::Child | Comb::Next) { return false; }
            cur = x;
        }
    }
}

fn matches_simple(s: &Simple, doc: &Document, n: NodeId, st: &MatchState) -> bool {
    let e = doc.el(n).unwrap();
    let siblings = |of_type: bool| -> Vec<NodeId> {
        doc.parent(n).map(|p| doc.children(p).iter().copied().filter(|c| doc.el(*c).is_some_and(|x| !of_type || x.tag == e.tag)).collect()).unwrap_or_else(|| vec![n])
    };
    let is_control = || matches!(e.tag.as_str(), "input" | "button" | "select" | "textarea" | "option" | "fieldset");
    match s {
        Simple::Any => true,
        Simple::Tag(t) => e.tag == **t,
        Simple::Id(i) => e.attr("id") == Some(&**i),
        Simple::Class(c) => if doc.quirks { e.classes().any(|x| x.eq_ignore_ascii_case(c)) } else { e.classes().any(|x| x == &**c) },
        Simple::Attr(t) => {
            let Some(v) = e.attr(&t.name) else { return false };
            let lower;
            let (v, w) = if t.ci { lower = (v.to_ascii_lowercase(), t.value.to_ascii_lowercase()); (lower.0.as_str(), lower.1.as_str()) } else { (v, &*t.value) };
            match t.op {
                ' ' => true,
                '=' => v == w,
                '~' => !w.is_empty() && v.split_ascii_whitespace().any(|x| x == w),
                '|' => v == w || v.strip_prefix(w).is_some_and(|r| r.starts_with('-')),
                '^' => !w.is_empty() && v.starts_with(w),
                '$' => !w.is_empty() && v.ends_with(w),
                _ => !w.is_empty() && v.contains(w),
            }
        }
        Simple::Nth { a, b, last, of_type } => {
            let sib = siblings(*of_type);
            let Some(i) = sib.iter().position(|c| *c == n) else { return false };
            let idx = if *last { sib.len() - i } else { i + 1 } as i32;
            if *a == 0 { idx == *b } else { (idx - b) % a == 0 && (idx - b) / a >= 0 }
        }
        Simple::OnlyChild => siblings(false).len() == 1,
        Simple::OnlyOfType => siblings(true).len() == 1,
        Simple::Root => e.tag == "html" && doc.parent(n) == Some(crate::dom::ROOT),
        Simple::Empty => doc.children(n).iter().all(|c| matches!(doc.nodes[*c].data, NodeData::Comment(_))),
        Simple::Link => matches!(e.tag.as_str(), "a" | "area") && e.attr("href").is_some(),
        Simple::Hover => st.hover.is_some_and(|h| doc.is_ancestor(n, h)),
        Simple::Active => st.active.is_some_and(|h| doc.is_ancestor(n, h)),
        Simple::FocusWithin => st.focus.is_some_and(|f| doc.is_ancestor(n, f)),
        Simple::PopoverOpen => e.attr("popover").is_some() && e.popover_open,
        Simple::Focus => st.focus == Some(n),
        Simple::Checked => if e.tag == "option" { doc.closest(n, &["select"]).is_some_and(|s| doc.selected_option(s) == Some(n)) } else { doc.is_checked(n) },
        Simple::Disabled => is_control() && e.attr("disabled").is_some(),
        Simple::Enabled => is_control() && e.attr("disabled").is_none(),
        Simple::Required => e.attr("required").is_some(),
        Simple::Optional => is_control() && e.attr("required").is_none(),
        Simple::PlaceholderShown => e.attr("placeholder").is_some() && doc.control_value(n).is_empty(),
        Simple::Host(l) => st.host == Some(n) && l.as_ref().is_none_or(|l| l.iter().any(|s| s.matches(doc, n, st))),
        Simple::HostContext(l) => { let mut c = st.host.filter(|h| *h == n); while let Some(x) = c { if l.iter().any(|s| s.matches(doc, x, st)) { return true; } c = doc.composed_parent(x); } false }
        Simple::Is(l) => l.iter().any(|s| s.matches(doc, n, st)),
        Simple::Not(l) => !l.iter().any(|s| s.matches(doc, n, st)),
        Simple::Has(l) => l.iter().any(|(c, s)| match c {
            Comb::Descendant => doc.descendants(n).into_iter().any(|d| s.matches(doc, d, st)),
            Comb::Child => doc.children(n).iter().any(|d| s.matches(doc, *d, st)),
            _ => {
                let sib = siblings(false);
                let i = sib.iter().position(|c| *c == n).map_or(0, |i| i + 1);
                sib[i..].iter().take(if *c == Comb::Next { 1 } else { usize::MAX }).any(|d| s.matches(doc, *d, st))
            }
        }),
        Simple::Never => false,
    }
}
