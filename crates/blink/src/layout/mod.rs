//! Box tree and layout. Positions are relative to the parent's border box.
mod build;
mod flex;
mod grid;
mod inline;
mod table;

pub use build::{build, BuildInput};

use crate::css::values::Len;
use crate::dom::NodeId;
use crate::style::{Align, ComputedStyle, Display, Float, Overflow, Position, TextAlign};
use gfx::picture::Picture;
use gfx::Rect;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Replaced { Image, Svg, Blank }

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// Block flow, or inline flow when `LBox::inline` is set.
    Flow,
    Flex,
    Grid,
    Table { cols: Vec<Len> },
    Row,
    Cell { colspan: usize, rowspan: usize },
    Replaced(Replaced, Option<f32>, Option<f32>),
}

#[derive(Clone, Debug)]
pub enum Inl {
    Text { node: Option<NodeId>, text: String, style: Rc<ComputedStyle> },
    Open { node: NodeId, style: Rc<ComputedStyle>, resumed: bool },
    Close { unfinished: bool },
    /// Index into `LBox::children`.
    Atom(usize),
    Float(usize),
    Abs(usize),
    Br,
}

#[derive(Clone, Debug)]
pub enum Frag {
    Text { node: Option<NodeId>, text: String, style: Rc<ComputedStyle>, rect: Rect, baseline: f32, word_gap: f32 },
    Span { node: NodeId, style: Rc<ComputedStyle>, rect: Rect, first: bool, last: bool },
}

#[derive(Clone, Copy, Debug)]
pub struct Line { pub y: f32, pub h: f32, pub baseline: f32 }

#[derive(Clone, Debug)]
pub struct LBox {
    pub node: Option<NodeId>,
    pub style: Rc<ComputedStyle>,
    pub kind: Kind,
    pub children: Vec<LBox>,
    pub inline: Option<Rc<Vec<Inl>>>,
    pub frags: Vec<Frag>,
    pub lines: Vec<Line>,
    pub marker: Option<String>,
    /// Default content size of a form control.
    pub control: Option<(f32, f32)>,
    pub center_content: bool,
    pub x: f32, pub y: f32, pub w: f32, pub h: f32,
    pub pad: [f32; 4], pub bor: [f32; 4], pub mar: [f32; 4],
    /// Extent of the content, for scrolling.
    pub content_h: f32,
    margin_bottom: f32,
    root: bool,
    pub image: Option<Arc<Picture>>,
    /// Position given by normal flow, before relative offsets and the like are applied.
    flow: (f32, f32),
    placed: bool,
    /// How far a table cell's contents were moved for `vertical-align`.
    cell_shift: f32,
    /// The space the contents are currently laid out for.
    cache: Option<Box<Cache>>,
    /// The result of an earlier measurement in a different space.
    measured: Option<Box<Cache>>,
    sizes: Cell<Option<(f32, f32)>>,
}

/// The outcome of laying out a box in some space.
#[derive(Clone, Copy, Debug)]
struct Cache { space: Space, w: f32, h: f32, pad: [f32; 4], bor: [f32; 4], mar: [f32; 4], margin_bottom: f32, content_h: f32, /// No float from outside reached in, and none from inside leaks out.
    isolated: bool, /// Laid out apart from any float context, so that it contains its own floats.
    alone: bool }

/// The space a box is laid out into.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(crate) struct Space { cb_w: f32, cb_h: Option<f32>, fit: bool, force_w: Option<f32>, force_h: Option<f32> }

#[derive(Default)]
pub(crate) struct Floats { items: Vec<(Rect, bool)>, last_top: f32 }

impl Floats {
    /// Free horizontal range between floats over `y..y+h`.
    fn bounds(&self, y: f32, h: f32, l: f32, r: f32) -> (f32, f32) {
        let (mut a, mut b) = (l, r);
        for (f, left) in &self.items {
            if f.w > 0.0 && f.y < y + h.max(0.01) && f.bottom() > y + 0.001 { if *left { a = a.max(f.right()) } else { b = b.min(f.x) } }
        }
        (a, b)
    }
    fn next_bottom(&self, y: f32) -> Option<f32> { self.items.iter().map(|f| f.0.bottom()).filter(|b| *b > y + 0.001).reduce(f32::min) }
    fn place(&mut self, w: f32, h: f32, y: f32, l: f32, r: f32, left: bool) -> (f32, f32) {
        let mut y = y.max(self.last_top);
        loop {
            let (a, b) = self.bounds(y, 0.0, l, r);
            let next = self.next_bottom(y);
            if b - a >= w - 0.01 || next.is_none() || (a <= l && b >= r) {
                let x = if left { a } else { b - w };
                self.items.push((Rect::new(x, y, w, h), left));
                self.last_top = y;
                return (x, y);
            }
            y = next.unwrap();
        }
    }
    fn clear(&self, y: f32, (l, r): (bool, bool)) -> f32 {
        self.items.iter().filter(|(_, left)| if *left { l } else { r }).map(|(f, _)| f.bottom()).fold(y, f32::max)
    }
    fn bottom(&self) -> f32 { self.items.iter().map(|f| f.0.bottom()).fold(0.0, f32::max) }
}

fn collapse(a: f32, b: f32) -> f32 { if a >= 0.0 && b >= 0.0 { a.max(b) } else if a < 0.0 && b < 0.0 { a.min(b) } else { a + b } }

impl LBox {
    pub fn new(node: Option<NodeId>, style: Rc<ComputedStyle>, kind: Kind) -> Self {
        LBox {
            node, style, kind, children: vec![], inline: None, frags: vec![], lines: vec![], marker: None, control: None, center_content: false, x: 0.0, y: 0.0, w: 0.0, h: 0.0,
            pad: [0.0; 4], bor: [0.0; 4], mar: [0.0; 4], content_h: 0.0, margin_bottom: 0.0, root: false, image: None, flow: (0.0, 0.0), placed: false, cell_shift: 0.0, cache: None, measured: None, sizes: Cell::new(None),
        }
    }
    fn anonymous(parent: &ComputedStyle, kind: Kind) -> Self {
        let mut s = ComputedStyle::child_of(parent);
        s.display = Display::Block;
        LBox::new(None, Rc::new(s), kind)
    }

    pub fn content_x(&self) -> f32 { self.bor[3] + self.pad[3] }
    pub fn content_y(&self) -> f32 { self.bor[0] + self.pad[0] }
    fn h_extra(&self) -> f32 { self.bor[1] + self.pad[1] + self.bor[3] + self.pad[3] }
    fn v_extra(&self) -> f32 { self.bor[0] + self.pad[0] + self.bor[2] + self.pad[2] }
    pub fn content_w(&self) -> f32 { (self.w - self.h_extra()).max(0.0) }
    pub fn inner_h(&self) -> f32 { (self.h - self.v_extra()).max(0.0) }
    pub fn is_scroller(&self) -> bool { self.style.overflow.1 == Overflow::Scroll && self.content_h > self.h - self.bor[0] - self.bor[2] + 1.0 }
    pub fn max_scroll(&self) -> f32 { if self.is_scroller() { (self.content_h - (self.h - self.bor[0] - self.bor[2])).max(0.0) } else { 0.0 } }
    /// Vertical position before relative offsets and transforms.
    fn flow_y(&self) -> f32 { if self.placed { self.flow.1 } else { self.y } }
    fn in_flow(&self) -> bool { !self.style.out_of_flow() && self.style.float == Float::None }
    fn outer_w(&self) -> f32 { self.w + self.mar[1] + self.mar[3] }
    fn outer_h(&self) -> f32 { self.h + self.mar[0] + self.mar[2] }

    /// True when the box contains its floats and keeps its children's margins inside.
    fn is_bfc(&self) -> bool {
        !matches!(self.kind, Kind::Flow) || self.style.clips() || !self.in_flow() || self.control.is_some() || self.center_content
            || matches!(self.style.display, Display::FlowRoot | Display::InlineBlock) || self.root
    }

    fn resolve_edges(&mut self, cb_w: f32) {
        for i in 0..4 {
            self.pad[i] = self.style.padding[i].or_zero(cb_w).max(0.0);
            self.bor[i] = self.style.border(i);
            self.mar[i] = self.style.margin[i].or_zero(cb_w);
        }
        if self.kind == Kind::Row { self.pad = [0.0; 4]; self.bor = [0.0; 4]; }
        if self.kind == Kind::Row || matches!(self.kind, Kind::Cell { .. }) { self.mar = [0.0; 4]; }
        if matches!(self.kind, Kind::Table { .. }) && self.style.i.border_collapse { self.pad = [0.0; 4]; }
    }

    /// Top margin after collapsing with the first child's, which is hoisted out of this box.
    fn top_margin(&self, cb_w: f32) -> f32 {
        let own = self.style.margin[0].or_zero(cb_w);
        if self.is_bfc() || self.style.border(0) > 0.0 || self.style.padding[0].or_zero(cb_w) > 0.0 || self.inline.is_some() { return own; }
        match self.children.iter().find(|c| c.in_flow()) { Some(c) if c.style.clear == (false, false) => collapse(own, c.top_margin(cb_w)), _ => own }
    }

    /// Minimum and maximum content widths, excluding padding and borders.
    fn content_sizes(&self) -> (f32, f32) {
        if let Some(s) = self.sizes.get() { return s; }
        let s = match &self.kind {
            Kind::Replaced(_, w, _) => { let w = w.unwrap_or(300.0); (w, w) }
            _ if self.control.is_some() => { let w = self.control.unwrap().0; (w, w) }
            Kind::Table { .. } => self.table_sizes(),
            Kind::Grid => self.grid_sizes(),
            Kind::Flex if !self.style.column => {
                let gap = self.style.gap.1.px_only().unwrap_or(0.0);
                let items: Vec<_> = self.children.iter().filter(|c| !c.style.out_of_flow()).map(|c| c.outer_sizes()).collect();
                let max = items.iter().map(|s| s.1).sum::<f32>() + gap * items.len().saturating_sub(1) as f32;
                let min = if self.style.wrap { items.iter().map(|s| s.0).fold(0.0, f32::max) } else { items.iter().map(|s| s.0).sum::<f32>() + gap * items.len().saturating_sub(1) as f32 };
                (min, max)
            }
            _ if self.inline.is_some() => self.inline_sizes(),
            _ => {
                let (mut min, mut max, mut floats) = (0.0f32, 0.0f32, 0.0f32);
                for c in &self.children {
                    if c.style.out_of_flow() { continue; }
                    let (a, b) = c.outer_sizes();
                    min = min.max(a);
                    if c.style.float != Float::None { floats += b; max = max.max(floats); } else { max = max.max(if c.is_bfc() { floats + b } else { floats = 0.0; b }); }
                }
                (min, max)
            }
        };
        let s = (s.0.min(s.1), s.1);
        self.sizes.set(Some(s));
        s
    }

    /// Intrinsic widths of the margin box.
    fn outer_sizes(&self) -> (f32, f32) {
        let st = &self.style;
        let px = |l: &Len| l.px_only().unwrap_or(0.0);
        let extra = px(&st.padding[1]).max(0.0) + px(&st.padding[3]).max(0.0) + st.border(1) + st.border(3);
        let margins = px(&st.margin[1]) + px(&st.margin[3]);
        let bx = |v: f32| if st.border_box { v.max(extra) } else { v + extra };
        let (mut min, mut max) = match st.width.px_only() {
            Some(w) => (bx(w), bx(w)),
            None => {
                let (a, b) = self.content_sizes();
                // Replaced content with a percentage width can shrink to nothing.
                let a = if st.width.has_pct() && (matches!(self.kind, Kind::Replaced(..)) || self.control.is_some()) { 0.0 } else { a };
                match st.width { Len::MinContent => (a + extra, a + extra), Len::MaxContent => (b + extra, b + extra), _ => (a + extra, b + extra) }
            }
        };
        if let (Kind::Replaced(_, Some(nw), Some(nh)), Some(h), true) = (&self.kind, st.height.px_only(), st.width.is_auto()) { if *nh > 0.0 { let w = h * nw / nh; min = w + extra; max = min; } }
        if let Some(m) = st.max_width.px_only() { min = min.min(bx(m)); max = max.min(bx(m)); }
        else if st.max_width.has_pct() && matches!(self.kind, Kind::Replaced(..)) { min = 0.0; }
        if let Some(m) = st.min_width.px_only() { min = min.max(bx(m)); max = max.max(bx(m)); }
        (min + margins, max + margins)
    }

    fn clamp_w(&self, w: f32, cb_w: f32) -> f32 {
        let e = self.h_extra();
        let f = |l: &Len| match l {
            Len::MinContent => Some(self.content_sizes().0 + e),
            Len::MaxContent => Some(self.content_sizes().1 + e),
            l => l.resolve(cb_w).map(|v| if self.style.border_box { v.max(e) } else { v + e }),
        };
        let w = f(&self.style.max_width).map_or(w, |m| w.min(m));
        f(&self.style.min_width).map_or(w, |m| w.max(m)).max(0.0)
    }
    fn clamp_h(&self, h: f32, cb_h: Option<f32>) -> f32 {
        let e = self.v_extra();
        let f = |l: &Len| l.resolve_opt(cb_h).map(|v| if self.style.border_box { v.max(e) } else { v + e });
        let h = f(&self.style.max_height).map_or(h, |m| h.min(m));
        f(&self.style.min_height).map_or(h, |m| h.max(m)).max(0.0)
    }
    fn fixed_h(&self, cb_h: Option<f32>) -> Option<f32> {
        let e = self.v_extra();
        self.style.height.resolve_opt(cb_h).map(|v| if self.style.border_box { v.max(e) } else { v + e })
    }

    fn restore(&mut self, c: Cache) {
        (self.w, self.h, self.pad, self.bor, self.mar, self.margin_bottom, self.content_h) = (c.w, c.h, c.pad, c.bor, c.mar, c.margin_bottom, c.content_h);
    }

    /// Lays the box out, or reuses the previous result if nothing that matters changed.
    pub(crate) fn layout(&mut self, sp: Space, fl: Option<(&mut Floats, f32, f32)>) {
        let own = self.is_bfc();
        let alone = fl.is_none();
        let clear = fl.as_ref().is_none_or(|(f, _, oy)| f.items.iter().all(|x| x.0.bottom() <= *oy));
        if let Some(c) = self.cache.as_deref().copied().filter(|c| c.space == sp && (own || (c.isolated && clear && c.alone == alone))) {
            if self.cell_shift != 0.0 { let d = std::mem::take(&mut self.cell_shift); self.shift_content(-d); }
            self.restore(c);
            return;
        }
        self.cell_shift = 0.0;
        let mut leaks = false;
        match fl {
            Some((f, x, y)) => { let n = f.items.len(); self.compute(sp, Some((&mut *f, x, y))); leaks = f.items.len() != n; }
            None => self.compute(sp, None),
        }
        // Children have fresh positions now; offsets are applied to them again later.
        for c in &mut self.children { c.placed = false; if c.kind == Kind::Row { for d in &mut c.children { d.placed = false; } } }
        let c = Cache { space: sp, w: self.w, h: self.h, pad: self.pad, bor: self.bor, mar: self.mar, margin_bottom: self.margin_bottom, content_h: self.content_h, isolated: own || (clear && !leaks), alone };
        match &mut self.cache { Some(b) => **b = c, None => self.cache = Some(Box::new(c)) }
    }

    /// Finds the box's size in `sp` without promising that its contents are in place.
    /// The caller must follow up with `layout`.
    pub(crate) fn measure(&mut self, sp: Space) {
        let fits = |c: &Cache| c.space == sp && c.alone;
        if !self.cache.as_deref().is_some_and(fits) {
            if let Some(c) = self.measured.as_deref().copied().filter(fits) { self.restore(c); return; }
            // Keep the previous result around: containers ask for the same few sizes again and again.
            self.measured = self.cache.take();
        }
        self.layout(sp, None);
    }

    /// Computes this box's size and lays out its contents. The caller sets `x` and `y`.
    /// `fl` carries the enclosing float context and this box's border-box origin inside it.
    fn compute(&mut self, sp: Space, fl: Option<(&mut Floats, f32, f32)>) {
        self.resolve_edges(sp.cb_w);
        self.margin_bottom = self.mar[2];
        let e = self.h_extra();
        let st = self.style.clone();
        let avail = (sp.cb_w - self.mar[1] - self.mar[3]).max(0.0);

        if let Kind::Replaced(_, nw, nh) = self.kind { self.layout_replaced(sp, nw, nh); return; }

        let fit = |b: &LBox| { let (min, max) = b.content_sizes(); (max + e).min(avail.max(min + e)) };
        let set_h = sp.force_h.or_else(|| self.fixed_h(sp.cb_h));
        let w = match sp.force_w {
            Some(w) => w,
            None => {
                let w = match &st.width {
                    Len::MinContent => self.content_sizes().0 + e,
                    Len::MaxContent => self.content_sizes().1 + e,
                    Len::FitContent => fit(self),
                    l => match l.resolve(sp.cb_w) {
                        Some(v) => if st.border_box { v.max(e) } else { v + e },
                        None => match (st.aspect, set_h) {
                            (Some(a), Some(h)) => h * a,
                            _ if sp.fit || matches!(self.kind, Kind::Table { .. }) || self.control.is_some() => fit(self),
                            _ => avail,
                        },
                    },
                };
                self.clamp_w(w, sp.cb_w)
            }
        };
        // Tables never get narrower than their content.
        self.w = if matches!(self.kind, Kind::Table { .. }) { w.max(self.content_sizes().0 + e) } else { w };
        let cw = (self.w - e).max(0.0);
        let ve = self.v_extra();
        let set_h = set_h.or_else(|| st.aspect.filter(|_| matches!(self.kind, Kind::Flow) && self.children.is_empty() || st.aspect.is_some() && st.height.is_auto() && !st.width.is_auto()).map(|a| self.w / a));
        let inner_h = set_h.map(|h| (if sp.force_h.is_some() { h } else { self.clamp_h(h, sp.cb_h) } - ve).max(0.0));
        let min_inner = (self.clamp_h(0.0, sp.cb_h) - ve).max(0.0);

        let mut content = match &self.kind {
            Kind::Flex => self.layout_flex(cw, inner_h, min_inner),
            Kind::Grid => self.layout_grid(cw, inner_h),
            Kind::Table { .. } => self.layout_table(cw),
            _ => {
                let (cx, cy) = (self.content_x(), self.content_y());
                let bfc = self.is_bfc();
                match fl {
                    Some((f, ox, oy)) if !bfc => self.layout_flow(cw, inner_h, f, ox + cx, oy + cy),
                    _ => {
                        let mut f = Floats::default();
                        let h = self.layout_flow(cw, inner_h, &mut f, 0.0, 0.0);
                        h.max(f.bottom())
                    }
                }
            }
        };
        if let Some((_, ch)) = self.control { content = content.max(ch); }
        self.content_h = content + self.pad[0] + self.pad[2];
        self.h = match (sp.force_h, set_h) { (Some(h), _) => h, (_, Some(h)) => self.clamp_h(h, sp.cb_h), _ => self.clamp_h(content + ve, sp.cb_h) };
        if set_h.is_some() || self.h > content + ve + 0.01 { self.margin_bottom = self.mar[2]; }
        if self.center_content {
            let d = ((self.inner_h() - content) / 2.0).max(0.0);
            self.shift_content(d);
        }
    }

    fn shift_content(&mut self, d: f32) {
        if d == 0.0 { return; }
        for c in &mut self.children { c.y += d; c.flow.1 += d; }
        for l in &mut self.lines { l.y += d; l.baseline += d; }
        for f in &mut self.frags { match f { Frag::Text { rect, baseline, .. } => { rect.y += d; *baseline += d; } Frag::Span { rect, .. } => rect.y += d } }
    }

    fn layout_replaced(&mut self, sp: Space, nw: Option<f32>, nh: Option<f32>) {
        let (he, ve) = (self.h_extra(), self.v_extra());
        let bx = |v: f32, e: f32| if self.style.border_box { (v - e).max(0.0) } else { v };
        let ratio = self.style.aspect.or(match (nw, nh) { (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some(w / h), _ => None });
        let w = sp.force_w.map(|w| (w - he).max(0.0)).or_else(|| match self.style.width { Len::MinContent | Len::MaxContent | Len::FitContent => nw, _ => self.style.width.resolve(sp.cb_w).map(|v| bx(v, he)) });
        let h = sp.force_h.map(|h| (h - ve).max(0.0)).or_else(|| self.style.height.resolve_opt(sp.cb_h).map(|v| bx(v, ve)));
        let (mut cw, mut ch) = match (w, h) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, ratio.map_or(nh.unwrap_or(150.0), |r| w / r)),
            (None, Some(h)) => (ratio.map_or(nw.unwrap_or(300.0), |r| h * r), h),
            (None, None) => { let cw = nw.unwrap_or_else(|| nh.zip(ratio).map_or(300.0, |(h, r)| h * r)); (cw, nh.unwrap_or_else(|| ratio.map_or(150.0, |r| cw / r))) }
        };
        if sp.force_w.is_none() {
            let c = (self.clamp_w(cw + he, sp.cb_w) - he).max(0.0);
            if c != cw && h.is_none() { if let Some(r) = ratio { ch = c / r; } }
            cw = c;
        }
        if sp.force_h.is_none() {
            let c = (self.clamp_h(ch + ve, sp.cb_h) - ve).max(0.0);
            if c != ch && w.is_none() { if let Some(r) = ratio { cw = (self.clamp_w(c * r + he, sp.cb_w) - he).max(0.0); } }
            ch = c;
        }
        self.w = cw + he;
        self.h = ch + ve;
        self.margin_bottom = self.mar[2];
    }

    fn layout_flow(&mut self, cw: f32, ch: Option<f32>, fl: &mut Floats, ox: f32, oy: f32) -> f32 {
        self.margin_bottom = self.mar[2];
        if self.inline.is_some() { return self.layout_inline(cw, ch, fl, ox, oy); }
        let (cx, cy) = (self.content_x(), self.content_y());
        let hoisted = !self.is_bfc() && self.bor[0] == 0.0 && self.pad[0] == 0.0;
        let mut y = 0.0f32;
        let mut prev = 0.0f32;
        let mut first = true;
        let align = self.style.i.text_align;
        for c in &mut self.children {
            if c.style.out_of_flow() { c.x = cx; c.y = cy + y + prev; continue; }
            if c.style.float != Float::None {
                c.layout(Space { cb_w: cw, cb_h: ch, fit: true, ..Default::default() }, None);
                let top = fl.clear(oy + y + prev, c.style.clear);
                let (fx, fy) = fl.place(c.outer_w(), c.outer_h(), top, ox, ox + cw, c.style.float == Float::Left);
                c.x = cx + fx - ox + c.mar[3];
                c.y = cy + fy - oy + c.mar[0];
                continue;
            }
            let mt = c.top_margin(cw);
            let gap = if first && hoisted { 0.0 } else { collapse(prev, mt) };
            let mut top = y + gap;
            let cleared = fl.clear(oy + top, c.style.clear) - oy;
            if cleared > top + 0.01 { top = cleared; }
            let mut space = Space { cb_w: cw, cb_h: ch, ..Default::default() };
            let mut left = 0.0;
            let mut room = cw;
            if c.is_bfc() && !fl.items.is_empty() {
                // Boxes with their own formatting context sit beside floats, or drop below when too wide.
                let need = c.outer_sizes().0.min(cw);
                loop {
                    let (a, b) = fl.bounds(oy + top, 1.0, ox, ox + cw);
                    if b - a >= need - 0.01 { left = a - ox; room = b - a; break; }
                    match fl.next_bottom(oy + top) { Some(n) => top = n - oy, None => break }
                }
                if c.style.width.is_auto() { space.cb_w = room; }
            }
            c.layout(space, Some((fl, ox + left + c.style.margin[3].or_zero(cw), oy + top)));
            let free = room - c.outer_w();
            let auto = (c.style.margin[3].is_auto(), c.style.margin[1].is_auto());
            let shift = match auto {
                (true, true) => (free / 2.0).max(0.0),
                (true, false) => free.max(0.0),
                (false, true) => 0.0,
                _ if align == TextAlign::BlockCenter => (free / 2.0).max(0.0),
                _ => 0.0,
            };
            c.x = cx + left + c.mar[3] + shift;
            c.y = cy + top;
            if c.h == 0.0 && c.lines.is_empty() && c.kind == Kind::Flow && !c.is_bfc() && cleared <= y + gap + 0.01 {
                // An empty block's own margins collapse together.
                prev = collapse(if first && hoisted { 0.0 } else { collapse(prev, mt) }, c.margin_bottom);
                if !(first && hoisted) { first = false; }
                continue;
            }
            first = false;
            y = top + c.h;
            prev = c.margin_bottom;
        }
        let open_bottom = !self.is_bfc() && self.bor[2] == 0.0 && self.pad[2] == 0.0 && ch.is_none();
        if open_bottom { self.margin_bottom = collapse(self.mar[2], prev); y.max(0.0) } else { (y + prev).max(0.0) }
    }

    /// Positions absolute, fixed and relative boxes once normal flow is done.
    /// `cb` is the containing block in absolute coordinates; (`ax`,`ay`) is this box's origin.
    fn position_pass(&mut self, ax: f32, ay: f32, cb: Rect, vp: Rect) {
        let cb = if self.style.is_positioned() || self.style.transformed || self.root {
            Rect::new(ax + self.bor[3], ay + self.bor[0], self.w - self.bor[1] - self.bor[3], self.h - self.bor[0] - self.bor[2])
        } else { cb };
        // The initial containing block is at least as tall as the viewport.
        let cb = if self.root && !self.style.is_positioned() { Rect { h: vp.h, w: vp.w, ..cb } } else { cb };
        for c in &mut self.children {
            if c.placed { (c.x, c.y) = c.flow; } else { c.flow = (c.x, c.y); c.placed = true; }
            match c.style.position {
                Position::Absolute => c.place_absolute(ax, ay, cb),
                Position::Fixed => c.place_absolute(ax, ay, vp),
                Position::Relative => {
                    let i = &c.style.inset;
                    if let Some(l) = i[3].resolve(cb.w) { c.x += l; } else if let Some(r) = i[1].resolve(cb.w) { c.x -= r; }
                    if let Some(t) = i[0].px_only().filter(|_| !i[0].is_auto()) { c.y += t; } else if let Some(b) = i[2].px_only().filter(|_| !i[2].is_auto()) { c.y -= b; }
                }
                _ => {}
            }
            c.x += c.style.translate.0.or_zero(c.w);
            c.y += c.style.translate.1.or_zero(c.h);
            let (x, y) = (ax + c.x, ay + c.y);
            c.position_pass(x, y, cb, vp);
        }
    }

    fn place_absolute(&mut self, ax: f32, ay: f32, cb: Rect) {
        let st = self.style.clone();
        let ins: Vec<Option<f32>> = (0..4).map(|i| st.inset[i].resolve(if i % 2 == 0 { cb.h } else { cb.w })).collect();
        self.resolve_edges(cb.w);
        let mut sp = Space { cb_w: cb.w, cb_h: Some(cb.h), fit: true, ..Default::default() };
        let replaced = matches!(self.kind, Kind::Replaced(..));
        if let (Some(l), Some(r), true, false) = (ins[3], ins[1], st.width.is_auto(), replaced) { sp.force_w = Some(self.clamp_w((cb.w - l - r - self.mar[1] - self.mar[3]).max(0.0), cb.w)); }
        else if st.width.is_auto() { let used = ins[3].or(ins[1]).unwrap_or(0.0); sp.cb_w = (cb.w - used).max(0.0); }
        if let (Some(t), Some(b), true, false) = (ins[0], ins[2], st.height.is_auto(), replaced) { sp.force_h = Some(self.clamp_h((cb.h - t - b - self.mar[0] - self.mar[2]).max(0.0), Some(cb.h))); }
        // Percentages still refer to the full containing block.
        if !st.width.is_auto() { sp.cb_w = cb.w; }
        self.layout(sp, None);
        let axis = |start: Option<f32>, end: Option<f32>, size: f32, total: f32, ms: f32, me: f32, auto: (bool, bool)| -> Option<f32> {
            match (start, end) {
                (Some(s), Some(e)) => {
                    let free = total - s - e - size - ms - me;
                    Some(s + ms + match auto { (true, true) => (free / 2.0).max(0.0), (true, false) => free, _ => 0.0 })
                }
                (Some(s), None) => Some(s + ms),
                (None, Some(e)) => Some(total - e - size - me),
                _ => None,
            }
        };
        let m = &st.margin;
        match axis(ins[3], ins[1], self.w, cb.w, self.mar[3], self.mar[1], (m[3].is_auto(), m[1].is_auto())) { Some(x) => self.x = cb.x + x - ax, None => self.x += self.mar[3] }
        match axis(ins[0], ins[2], self.h, cb.h, self.mar[0], self.mar[2], (m[0].is_auto(), m[2].is_auto())) { Some(y) => self.y = cb.y + y - ay, None => self.y += self.mar[0] }
    }

    /// Furthest right and bottom edges of visible content, for page scrolling.
    fn extent(&self, ax: f32, ay: f32) -> (f32, f32) {
        if self.style.position == Position::Fixed { return (0.0, 0.0); }
        let (mut r, mut b) = (ax + self.w, ay + self.h);
        if self.style.clips() { return (r, b); }
        for f in &self.frags { if let Frag::Text { rect, .. } = f { r = r.max(ax + rect.right()); } }
        for c in &self.children { let (x, y) = c.extent(ax + c.x, ay + c.y); r = r.max(x); b = b.max(y); }
        (r, b)
    }

    /// Describes the first box that differs from the same box in another tree. For testing.
    pub fn diff(&self, o: &LBox) -> Option<String> {
        let me = || format!("{:?} {:?} float {:?} pos {:?} inline {} at ({}, {}) {}x{} / ({}, {}) {}x{} space {:?} / {:?}", self.node, self.kind, self.style.float, self.style.position, self.inline.is_some(), self.x, self.y, self.w, self.h, o.x, o.y, o.w, o.h, self.cache.as_ref().map(|c| c.space), o.cache.as_ref().map(|c| c.space));
        if self.node != o.node || self.children.len() != o.children.len() { return Some(format!("{} children {} / {}", me(), self.children.len(), o.children.len())); }
        if let Some(d) = self.children.iter().zip(&o.children).find_map(|(a, b)| a.diff(b)) {
            let m = |b: &LBox| b.children.iter().map(|c| format!("{:?}:{}h{:.1}mb{:.1}mt{:.1}bfc{}", c.node, c.y, c.h, c.margin_bottom, c.mar[0], c.is_bfc())).collect::<Vec<_>>();
            return Some(format!("{d}\n    in {}\n    in  {:?}\n    in  {:?}", me(), m(self), m(o)));
        }
        let far = |a: f32, b: f32| (a - b).abs() > 0.02;
        (far(self.x, o.x) || far(self.y, o.y) || far(self.w, o.w) || far(self.h, o.h) || self.lines.len() != o.lines.len() || self.lines.iter().zip(&o.lines).any(|(a, b)| far(a.baseline, b.baseline) || far(a.h, b.h))).then(|| format!("{} shift {} / {} lines {:?} / {:?}", me(), self.cell_shift, o.cell_shift, self.lines, o.lines))
    }

    /// Finds the box generated by `node` with its absolute position.
    pub fn find(&self, node: NodeId, ax: f32, ay: f32) -> Option<(&LBox, f32, f32)> {
        if self.node == Some(node) { return Some((self, ax, ay)); }
        self.children.iter().find_map(|c| c.find(node, ax + c.x, ay + c.y))
    }
    /// Bounding rectangle of `node`, including inline elements.
    pub fn rect_of(&self, node: NodeId, ax: f32, ay: f32) -> Option<Rect> { self.rect_in(node, ax, ay, &|_| true) }
    /// `rect_of` that only looks inside boxes accepted by `path`.
    pub fn rect_in(&self, node: NodeId, ax: f32, ay: f32, path: &dyn Fn(NodeId) -> bool) -> Option<Rect> {
        if self.node == Some(node) { return Some(Rect::new(ax, ay, self.w, self.h)); }
        let mut out: Option<Rect> = None;
        for f in &self.frags {
            if let Frag::Span { node: n, rect, .. } = f {
                if *n == node {
                    let r = rect.offset(ax, ay);
                    out = Some(match out { None => r, Some(o) => { let (x, y) = (o.x.min(r.x), o.y.min(r.y)); Rect::new(x, y, o.right().max(r.right()) - x, o.bottom().max(r.bottom()) - y) } });
                }
            }
        }
        out.or_else(|| self.children.iter().filter(|c| c.node.is_none_or(|n| n == node || path(n))).find_map(|c| c.rect_in(node, ax + c.x, ay + c.y, path)))
    }
}

/// Takes the boxes that can be used again out of an old tree: the topmost ones not in `dirty`.
pub fn salvage(root: LBox, dirty: &HashSet<NodeId>) -> HashMap<NodeId, LBox> {
    fn take(b: LBox, dirty: &HashSet<NodeId>, out: &mut HashMap<NodeId, LBox>) {
        match b.node { Some(n) if !dirty.contains(&n) => { out.insert(n, b); } _ => for c in b.children { take(c, dirty, out); } }
    }
    let mut out = HashMap::new();
    take(root, dirty, &mut out);
    out
}

/// Lays out the whole tree and returns the scrollable page size.
pub fn layout_root(root: &mut LBox, vw: f32, vh: f32) -> (f32, f32) {
    root.root = true;
    root.layout(Space { cb_w: vw, cb_h: Some(vh), ..Default::default() }, None);
    let (mt, ml) = (root.style.margin[0].or_zero(vw), root.style.margin[3].or_zero(vw));
    root.x = ml;
    root.y = mt;
    root.position_pass(ml, mt, Rect::new(0.0, 0.0, vw, vh), Rect::new(0.0, 0.0, vw, vh));
    let (r, b) = root.extent(ml, mt);
    (r.max(vw), b.max(vh))
}

/// Offset and spacing that distribute `free` space among `n` items.
fn distribute(a: Align, free: f32, n: usize) -> (f32, f32) {
    let n = n as f32;
    match a {
        Align::End => (free, 0.0),
        Align::Center => (free / 2.0, 0.0),
        Align::Between if n > 1.0 && free > 0.0 => (0.0, free / (n - 1.0)),
        Align::Around if free > 0.0 => (free / n / 2.0, free / n),
        Align::Evenly if free > 0.0 => (free / (n + 1.0), free / (n + 1.0)),
        Align::Around | Align::Evenly => (free / 2.0, 0.0),
        _ => (0.0, 0.0),
    }
}

#[cfg(test)]
mod tests;
