//! Builds the box tree from the DOM and computed styles.
use super::{Inl, Kind, LBox, Replaced};
use crate::css::values::Len;
use crate::dom::{Document, NodeData, NodeId, ROOT};
use crate::style::{ComputedStyle, Display, Float, Styles, TextAlign};
use std::collections::HashMap;
use gfx::picture::Picture;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

pub struct BuildInput<'a> {
    pub doc: &'a Document,
    pub styles: &'a Styles,
    /// An image element's picture, once loaded.
    pub image: &'a dyn Fn(NodeId) -> Option<Arc<Picture>>,
    /// Boxes from the previous layout that are still good; see `salvage`.
    pub old: RefCell<HashMap<NodeId, LBox>>,
}

enum Piece { Text(Option<NodeId>, String, Rc<ComputedStyle>), Open(NodeId, Rc<ComputedStyle>), Close, Br, Atom(LBox), Float(LBox), Abs(LBox), Block(LBox) }

pub fn build(b: &BuildInput) -> Option<LBox> {
    let html = b.doc.children(ROOT).iter().copied().find(|n| b.doc.el(*n).is_some())?;
    let s = b.styles.get(&html)?;
    if s.own.display == Display::None { return None; }
    Some(b.element_box(html, &s.own))
}

impl BuildInput<'_> {
    fn style(&self, n: NodeId) -> Option<&Rc<ComputedStyle>> { self.styles.get(&n).map(|s| &s.own) }

    /// The previous box of `n`, if it played the same part in the layout.
    fn reuse(&self, n: NodeId, fits: fn(&Kind) -> bool) -> Option<LBox> { self.old.borrow_mut().remove(&n).filter(|b| fits(&b.kind)) }

    fn element_box(&self, n: NodeId, st: &Rc<ComputedStyle>) -> LBox {
        if let Some(b) = self.reuse(n, |k| !matches!(k, Kind::Row | Kind::Cell { .. })) { return b; }
        let e = self.doc.el(n).unwrap();
        let replaced = |r, w, h| LBox::new(Some(n), st.clone(), Kind::Replaced(r, w, h));
        match e.tag.as_str() {
            "img" | "input" if e.tag == "img" || e.attr("type") == Some("image") => {
                let image = (self.image)(n);
                let (w, h) = image.as_ref().map_or((0.0, 0.0), |p| (p.width as f32, p.height as f32));
                let mut b = replaced(Replaced::Image, Some(w), Some(h));
                b.image = image;
                return b;
            }
            "svg" => {
                let px = |a: &str| e.attr(a).and_then(Len::parse_attr).and_then(|l| l.px_only());
                let vb: Vec<f32> = e.attr("viewbox").unwrap_or("").split([' ', ',']).filter_map(|s| s.parse().ok()).collect();
                let vb = (vb.len() == 4 && vb[2] > 0.0 && vb[3] > 0.0).then(|| (vb[2], vb[3]));
                let (w, h) = match (px("width"), px("height"), vb) {
                    (Some(w), Some(h), _) => (w, h),
                    (Some(w), None, Some(v)) => (w, w * v.1 / v.0),
                    (None, Some(h), Some(v)) => (h * v.0 / v.1, h),
                    (None, None, Some(v)) => (300.0, 300.0 * v.1 / v.0),
                    (w, h, None) => (w.unwrap_or(300.0), h.unwrap_or(150.0)),
                };
                return replaced(Replaced::Svg, Some(w), Some(h));
            }
            "canvas" | "video" | "iframe" | "object" | "embed" => {
                let d = |a: &str, v: f32| Some(e.attr(a).and_then(|v| v.parse().ok()).unwrap_or(v));
                return replaced(Replaced::Blank, d("width", 300.0), d("height", 150.0));
            }
            "input" | "textarea" | "select" => return self.control(n, st),
            _ => {}
        }
        let kind = match st.display {
            Display::Flex | Display::InlineFlex => Kind::Flex,
            Display::Grid | Display::InlineGrid => Kind::Grid,
            Display::Table | Display::InlineTable => return self.table(n, st),
            _ => Kind::Flow,
        };
        let mut pieces = vec![];
        let marker = if st.display == Display::ListItem { self.marker(n, st) } else { None };
        let inside = st.i.list_inside;
        if let (Some(m), true) = (&marker, inside) { pieces.push(Piece::Text(None, m.clone(), st.clone())); }
        self.children(n, st, &mut pieces);
        let mut b = self.finish(LBox::new(Some(n), st.clone(), kind), pieces);
        if !inside { b.marker = marker; }
        b.center_content = e.tag == "button" && b.kind == Kind::Flow;
        b
    }

    fn children(&self, n: NodeId, st: &Rc<ComputedStyle>, out: &mut Vec<Piece>) {
        let s = &self.styles[&n];
        if let Some(p) = s.before() { self.pseudo(n, p, out); }
        // Loose text in a closed <details> cannot be hidden by a CSS rule.
        let closed = self.doc.tag(n) == "details" && self.doc.attr(n, "open").is_none();
        for c in self.doc.flat_children(n).iter() { if !closed || self.doc.el(*c).is_some() { self.node(*c, st, out); } }
        if let Some(p) = s.after() { self.pseudo(n, p, out); }
    }

    fn pseudo(&self, n: NodeId, st: &Rc<ComputedStyle>, out: &mut Vec<Piece>) {
        let text = st.content.clone().unwrap_or_default();
        let t = Piece::Text(Some(n), text.clone(), st.clone());
        if st.display == Display::Inline && !st.out_of_flow() && st.float == Float::None {
            out.push(Piece::Open(n, st.clone()));
            if !text.is_empty() { out.push(t); }
            out.push(Piece::Close);
            return;
        }
        let kind = match st.display { Display::Flex | Display::InlineFlex => Kind::Flex, Display::Grid | Display::InlineGrid => Kind::Grid, _ => Kind::Flow };
        let mut b = self.finish(LBox::new(Some(n), st.clone(), kind), if text.is_empty() { vec![] } else { vec![t] });
        b.node = None;
        self.push_box(b, st, out);
    }

    fn push_box(&self, b: LBox, st: &ComputedStyle, out: &mut Vec<Piece>) {
        out.push(if st.out_of_flow() { Piece::Abs(b) } else if st.float != Float::None { Piece::Float(b) } else if st.display.is_inline() { Piece::Atom(b) } else { Piece::Block(b) });
    }

    fn node(&self, n: NodeId, parent: &Rc<ComputedStyle>, out: &mut Vec<Piece>) {
        match &self.doc.nodes[n].data {
            NodeData::Text(t) => if !t.is_empty() { out.push(Piece::Text(Some(n), t.clone(), parent.clone())); },
            NodeData::Element(e) => {
                let Some(st) = self.style(n) else { return };
                match st.display {
                    Display::None | Display::Column => return,
                    Display::Contents => { self.children(n, st, out); return; }
                    _ => {}
                }
                let replaced = matches!(e.tag.as_str(), "img" | "svg" | "canvas" | "video" | "iframe" | "object" | "embed" | "input" | "textarea" | "select" | "button");
                let plain = !st.out_of_flow() && st.float == Float::None;
                match e.tag.as_str() {
                    "br" if plain => { out.push(Piece::Br); return; }
                    "wbr" => { out.push(Piece::Text(Some(n), "\u{200b}".into(), parent.clone())); return; }
                    "img" if st.width.is_auto() && plain && !e.attr("loading").is_some_and(|l| l.eq_ignore_ascii_case("lazy")) && (self.image)(n).is_none() => {
                        // Until (or unless) the picture loads, show its alternative text.
                        if let Some(a) = e.attr("alt").filter(|a| !a.trim().is_empty()) { out.push(Piece::Open(n, st.clone())); out.push(Piece::Text(Some(n), a.to_string(), st.clone())); out.push(Piece::Close); return; }
                    }
                    _ => {}
                }
                if matches!(st.display, Display::Cell | Display::Row | Display::RowGroup | Display::Caption) {
                    self.orphan_table_part(n, st, parent, out);
                    return;
                }
                if st.display == Display::Inline && plain && !replaced {
                    out.push(Piece::Open(n, st.clone()));
                    self.children(n, st, out);
                    out.push(Piece::Close);
                    return;
                }
                let b = self.element_box(n, st);
                if st.display == Display::Inline && plain { out.push(Piece::Atom(b)); } else { self.push_box(b, st, out); }
            }
            _ => {}
        }
    }

    /// Wraps table parts that have no table around them in an anonymous table.
    fn orphan_table_part(&self, n: NodeId, st: &Rc<ComputedStyle>, parent: &Rc<ComputedStyle>, out: &mut Vec<Piece>) {
        while matches!(out.last(), Some(Piece::Text(_, t, _)) if t.trim().is_empty()) { out.pop(); }
        let reuse = matches!(out.last(), Some(Piece::Block(b)) if b.node.is_none() && matches!(b.kind, Kind::Table { .. }));
        if !reuse { out.push(Piece::Block(LBox::anonymous(parent, Kind::Table { cols: vec![] }))); }
        let Some(Piece::Block(t)) = out.last_mut() else { return };
        self.table_part(n, st, t);
    }

    fn table(&self, n: NodeId, st: &Rc<ComputedStyle>) -> LBox {
        let mut t = LBox::new(Some(n), st.clone(), Kind::Table { cols: vec![] });
        if st.i.text_align == TextAlign::BlockCenter { Rc::make_mut(&mut Rc::make_mut(&mut t.style).i).text_align = TextAlign::Start; }
        for c in self.doc.flat_children(n).iter() { if let Some(s) = self.style(*c) { self.table_part(*c, s, &mut t); } }
        t
    }

    fn table_part(&self, n: NodeId, st: &Rc<ComputedStyle>, t: &mut LBox) {
        match st.display {
            Display::None => {}
            Display::RowGroup | Display::Contents => for c in self.doc.flat_children(n).iter() { if let Some(s) = self.style(*c) { self.table_part(*c, s, t); } },
            Display::Row => {
                if let Some(r) = self.reuse(n, |k| *k == Kind::Row) { t.children.push(r); return; }
                let mut row = LBox::new(Some(n), st.clone(), Kind::Row);
                for c in self.doc.flat_children(n).iter() { if let Some(s) = self.style(*c) { if s.display != Display::None { row.children.push(self.cell(*c, s)); } } }
                t.children.push(row);
            }
            Display::Column => {
                let kids: Vec<NodeId> = self.doc.children(n).iter().copied().filter(|c| self.style(*c).is_some()).collect();
                let each: Vec<NodeId> = if kids.is_empty() { vec![n] } else { kids };
                if let Kind::Table { cols } = &mut t.kind {
                    for c in each {
                        let span = self.doc.attr(c, "span").and_then(|s| s.parse::<usize>().ok()).unwrap_or(1).clamp(1, 100);
                        let w = self.style(c).map_or(Len::Auto, |s| s.width.clone());
                        cols.extend(std::iter::repeat_n(w, span));
                    }
                }
            }
            Display::Caption => t.children.push(self.element_box(n, st)),
            _ => {
                // A bare cell (or other content) joins an anonymous row.
                let cell = self.cell(n, st);
                if !matches!(t.children.last(), Some(r) if r.kind == Kind::Row && r.node.is_none()) { let r = LBox::anonymous(&t.style, Kind::Row); t.children.push(r); }
                t.children.last_mut().unwrap().children.push(cell);
            }
        }
    }

    fn cell(&self, n: NodeId, st: &Rc<ComputedStyle>) -> LBox {
        let span = |a: &str| self.doc.attr(n, a).and_then(|s| s.trim().parse::<usize>().ok()).unwrap_or(1).clamp(1, 1000);
        if let Some(b) = self.reuse(n, |k| matches!(k, Kind::Cell { .. })) { return b; }
        let mut b = self.element_box(n, st);
        if matches!(b.kind, Kind::Flow) { b.kind = Kind::Cell { colspan: span("colspan"), rowspan: span("rowspan") }; return b; }
        let mut c = LBox::anonymous(st, Kind::Cell { colspan: 1, rowspan: 1 });
        c.children.push(b);
        c
    }

    /// Turns pieces into children, wrapping inline runs in anonymous blocks when mixed with blocks.
    fn finish(&self, mut b: LBox, pieces: Vec<Piece>) -> LBox {
        let container = matches!(b.kind, Kind::Flex | Kind::Grid);
        if !container && !pieces.iter().any(|p| matches!(p, Piece::Block(_))) {
            if pieces.iter().any(has_content) { fill_inline(&mut b, pieces); }
            else { for p in pieces { if let Piece::Float(x) | Piece::Abs(x) = p { b.children.push(x); } } }
            return b;
        }
        let mut run: Vec<Piece> = vec![];
        let mut open: Vec<(NodeId, Rc<ComputedStyle>)> = vec![];
        let flush = |run: &mut Vec<Piece>, b: &mut LBox| {
            let r = std::mem::take(run);
            if r.iter().any(has_content) {
                let mut a = LBox::anonymous(&b.style, Kind::Flow);
                fill_inline(&mut a, r);
                b.children.push(a);
            } else { for p in r { if let Piece::Float(x) | Piece::Abs(x) = p { b.children.push(x); } } }
        };
        for p in pieces {
            match p {
                Piece::Block(x) => { flush(&mut run, &mut b); b.children.push(x); run.extend(open.iter().map(|(n, s)| Piece::Open(*n, s.clone()))); }
                Piece::Abs(x) | Piece::Float(x) if container => { flush(&mut run, &mut b); b.children.push(x); }
                Piece::Atom(x) if container => { flush(&mut run, &mut b); b.children.push(x); }
                p => {
                    match &p { Piece::Open(n, s) => open.push((*n, s.clone())), Piece::Close => { open.pop(); } _ => {} }
                    run.push(p);
                }
            }
        }
        flush(&mut run, &mut b);
        b
    }

    fn marker(&self, n: NodeId, st: &ComputedStyle) -> Option<String> {
        let t = &*st.i.list_type;
        if let Some(s) = t.strip_prefix('"') { return Some(s.to_string()); }
        let fixed = match t { "none" => return None, "disc" => "\u{2022}", "circle" => "\u{25e6}", "square" => "\u{25aa}", "disclosure-closed" => "\u{25b8} ", "disclosure-open" => "\u{25be} ", _ => "" };
        if !fixed.is_empty() { return Some(fixed.to_string()); }
        let p = self.doc.parent(n)?;
        let mut i = self.doc.attr(p, "start").and_then(|s| s.parse::<i32>().ok()).unwrap_or(1) - 1;
        for c in self.doc.children(p) {
            if self.doc.tag(*c) == "li" { i = self.doc.attr(*c, "value").and_then(|v| v.parse().ok()).unwrap_or(i.saturating_add(1)); }
            if *c == n { break; }
        }
        Some(format!("{}. ", number(i, t)))
    }

    fn control(&self, n: NodeId, st: &Rc<ComputedStyle>) -> LBox {
        let e = self.doc.el(n).unwrap();
        let mut b = LBox::new(Some(n), st.clone(), Kind::Flow);
        let lh = st.line_height();
        let fs = st.i.font_size;
        let ty = e.attr("type").unwrap_or("text").to_ascii_lowercase();
        let mut value = self.doc.control_value(n);
        let mut style = st.clone();
        match e.tag.as_str() {
            "textarea" => b.control = Some((fs * 13.5, lh * 2.0)),
            "select" => {
                let label = |o: NodeId| self.doc.attr(o, "label").map(str::to_string).unwrap_or_else(|| self.doc.text(o).split_whitespace().collect::<Vec<_>>().join(" "));
                let w = self.doc.options(n).iter().take(2000).map(|o| gfx::font::measure(&st.font(), fs, &label(*o))).fold(20.0, f32::max);
                b.control = Some((w, lh));
                value = self.doc.selected_option(n).map(label).unwrap_or_default();
                b.center_content = true;
            }
            _ => match ty.as_str() {
                "submit" | "button" | "reset" | "file" => {
                    if value.is_empty() && e.attr("value").is_none() { value = match ty.as_str() { "submit" => "Submit", "reset" => "Reset", "file" => "Choose File", _ => "" }.into(); }
                    b.control = Some((gfx::font::measure(&st.font(), fs, &value), lh));
                    b.center_content = true;
                }
                "checkbox" | "radio" => { b.control = Some((13.0, 13.0)); return b; }
                "range" | "color" => { b.control = Some((129.0, 16.0)); return b; }
                _ => {
                    if ty == "password" { value = "\u{2022}".repeat(value.chars().count()); }
                    b.control = Some((fs * 11.5, lh));
                    b.center_content = true;
                }
            },
        }
        if value.is_empty() {
            if let Some(p) = e.attr("placeholder").filter(|p| !p.is_empty()) {
                value = p.to_string();
                style = self.styles[&n].placeholder().cloned().unwrap_or(style);
            }
        }
        if !value.is_empty() { b.inline = Some(Rc::new(vec![Inl::Text { node: Some(n), text: value, style }])); }
        b
    }
}

fn has_content(p: &Piece) -> bool {
    match p {
        Piece::Text(_, t, s) => !t.chars().all(|c| c.is_ascii_whitespace()) || !s.i.white_space.collapse,
        Piece::Open(_, s) => s.border(1) + s.border(3) > 0.0 || [1, 3].iter().any(|i| s.padding[*i].or_zero(0.0) > 0.0),
        Piece::Br | Piece::Atom(_) => true,
        _ => false,
    }
}

fn fill_inline(b: &mut LBox, pieces: Vec<Piece>) {
    let mut items = vec![];
    let mut depth = 0usize;
    for p in pieces {
        let mut own = |x: LBox| { b.children.push(x); b.children.len() - 1 };
        items.push(match p {
            Piece::Text(node, text, style) => Inl::Text { node, text, style },
            Piece::Open(node, style) => { depth += 1; Inl::Open { node, style, resumed: false } }
            // A close without its open belongs to an element split by a block.
            Piece::Close => { if depth == 0 { continue; } depth -= 1; Inl::Close { unfinished: false } }
            Piece::Br => Inl::Br,
            Piece::Atom(x) => Inl::Atom(own(x)),
            Piece::Float(x) => Inl::Float(own(x)),
            Piece::Abs(x) => Inl::Abs(own(x)),
            Piece::Block(_) => unreachable!(),
        });
    }
    for _ in 0..depth { items.push(Inl::Close { unfinished: true }); }
    b.inline = Some(Rc::new(items));
}

fn number(i: i32, kind: &str) -> String {
    if i <= 0 { return i.to_string(); }
    let alpha = |mut n: i32| { let mut s = vec![]; while n > 0 { n -= 1; s.push((b'a' + (n % 26) as u8) as char); n /= 26; } s.iter().rev().collect::<String>() };
    let roman = |mut n: i32| {
        if n > 3999 { return n.to_string(); }
        let mut s = String::new();
        for (v, r) in [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")] { while n >= v { s.push_str(r); n -= v; } }
        s
    };
    match kind {
        "lower-alpha" | "lower-latin" => alpha(i),
        "upper-alpha" | "upper-latin" => alpha(i).to_uppercase(),
        "lower-roman" => roman(i),
        "upper-roman" => roman(i).to_uppercase(),
        "decimal-leading-zero" => format!("{i:02}"),
        _ => i.to_string(),
    }
}
