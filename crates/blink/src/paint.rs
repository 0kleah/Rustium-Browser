//! Walks the laid-out box tree and records what to draw, in stacking order.
use crate::css::values::Len;
use crate::dom::{Document, NodeId};
use crate::layout::{Frag, Kind, LBox, Replaced};
use crate::style::{Background, BgImage, BgSize, BorderStyle, ComputedStyle, Display, Float, Gradient, ObjectFit, Position, Styles};
use gfx::font::{measure, metrics, FontKey};
use gfx::picture::Picture;
use gfx::{Color, Rect};
use std::rc::Rc;
use std::sync::Arc;

pub type Radii = [f32; 4];

#[derive(Clone, Debug)]
pub enum Item {
    Rect { rect: Rect, color: Color, radii: Radii },
    Border { rect: Rect, widths: [f32; 4], colors: [Color; 4], styles: [BorderStyle; 4], radii: Radii },
    Gradient { rect: Rect, clip: Rect, gradient: Rc<Gradient>, radii: Radii },
    /// Nothing is drawn inside `hole`, the box that casts the shadow.
    Shadow { rect: Rect, color: Color, blur: f32, radii: Radii, hole: (Rect, Radii) },
    Text { x: f32, baseline: f32, text: String, font: FontKey, size: f32, color: Color, spacing: f32, width: f32 },
    /// `rect` is one tile; tiles repeat across `clip` on the axes set in `repeat`.
    /// With a `tint`, only the image's transparency is used, as a mask for that colour.
    Image { rect: Rect, clip: Rect, image: Arc<Picture>, radii: Radii, repeat: (bool, bool), tint: Option<Color> },
    PushClip(Rect, Radii),
    PopClip,
    PushOpacity(f32),
    PopOpacity,
    /// Items after `Fixed(true)` ignore page scrolling.
    Fixed(bool),
}

#[derive(Clone, Copy, Debug)]
pub struct Hit { pub rect: Rect, pub node: NodeId, pub fixed: bool }

#[derive(Default)]
pub struct DisplayList { pub items: Vec<Item>, pub hits: Vec<Hit>, /// Images with `loading=lazy` that have not loaded, and their vertical positions.
    pub lazy: Vec<(NodeId, f32)> }

pub struct PaintInput<'a> {
    pub doc: &'a Document,
    pub styles: &'a Styles,
    pub bg_image: &'a dyn Fn(&str) -> Option<Arc<Picture>>,
    pub svg: &'a dyn Fn(NodeId, &ComputedStyle, f32, f32) -> Option<Arc<Picture>>,
    /// Focused control and the caret position inside its value, in characters.
    pub caret: Option<(NodeId, usize)>,
    pub focus: Option<NodeId>,
    pub canvas: Rect,
}

struct Deferred<'t> { z: i32, b: &'t LBox, x: f32, y: f32, clips: Vec<(Rect, Radii)>, fixed: bool }

struct Painter<'a, 't> { inp: &'a PaintInput<'a>, out: DisplayList, clips: Vec<(Rect, Radii)>, fixed: bool, deferred: Vec<Deferred<'t>> }

pub fn paint(root: &LBox, inp: &PaintInput) -> DisplayList {
    let mut p = Painter { inp, out: DisplayList::default(), clips: vec![], fixed: false, deferred: vec![] };
    // The root (or body) background covers the whole canvas.
    let body = inp.doc.children(root.node.unwrap_or(0)).iter().copied().find(|n| inp.doc.tag(*n) == "body");
    let has_bg = |s: &ComputedStyle| s.bg_color.a > 0 || s.bg.iter().any(|b| b.image.is_some());
    let body_style = body.and_then(|b| inp.styles.get(&b)).map(|s| s.own.clone());
    let src = if has_bg(&root.style) { Some(root.style.clone()) } else { body_style.filter(|s| has_bg(s)) };
    if let Some(s) = src { p.background(&s, inp.canvas, inp.canvas, [0.0; 4]); }
    if let Some(n) = root.node { p.out.hits.push(Hit { rect: inp.canvas, node: n, fixed: false }); }
    p.context(root, root.x, root.y);
    p.out
}

fn radii(s: &ComputedStyle, w: f32, h: f32) -> Radii {
    let mut r = [0.0; 4];
    for (i, l) in s.radius.iter().enumerate() { r[i] = l.or_zero(w.min(h).max(if l.has_pct() { w.min(h) } else { 0.0 })).max(0.0); }
    let k = [w / (r[0] + r[1]), h / (r[1] + r[2]), w / (r[2] + r[3]), h / (r[3] + r[0])].into_iter().filter(|k| k.is_finite()).fold(1.0f32, f32::min);
    r.map(|v| v * k)
}

impl<'t> Painter<'_, 't> {
    fn push(&mut self, i: Item) { self.out.items.push(i); }
    fn hit(&mut self, node: Option<NodeId>, rect: Rect, s: &ComputedStyle) {
        let Some(node) = node else { return };
        if !s.i.pointer_events || !s.i.visible { return; }
        let r = self.clips.iter().fold(rect, |r, c| r.intersect(&c.0));
        if !r.is_empty() { self.out.hits.push(Hit { rect: r, node, fixed: self.fixed }); }
    }

    /// Paints a stacking context: own box, negative z-index, normal flow, then the rest.
    fn context(&mut self, b: &'t LBox, x: f32, y: f32) {
        let faded = b.style.opacity < 1.0;
        if b.style.opacity <= 0.0 { return; }
        if faded { self.push(Item::PushOpacity(b.style.opacity)); }
        let outer = std::mem::take(&mut self.deferred);
        self.own(b, x, y);
        let before = std::mem::take(&mut self.out);
        self.contents(b, x, y);
        let mut flow = std::mem::replace(&mut self.out, before);
        let mut d = std::mem::replace(&mut self.deferred, outer);
        d.sort_by_key(|d| d.z);
        let split = d.partition_point(|d| d.z < 0);
        let rest = d.split_off(split);
        for c in d { self.run_deferred(c); }
        self.out.items.append(&mut flow.items);
        self.out.hits.append(&mut flow.hits);
        self.out.lazy.append(&mut flow.lazy);
        for c in rest { self.run_deferred(c); }
        if faded { self.push(Item::PopOpacity); }
    }

    fn run_deferred(&mut self, d: Deferred<'t>) {
        let saved = std::mem::replace(&mut self.clips, d.clips.clone());
        let was_fixed = self.fixed;
        if d.fixed != was_fixed { self.push(Item::Fixed(d.fixed)); self.fixed = d.fixed; }
        // Clips already active in the output belong to enclosing contexts; only new ones are pushed.
        let base = saved.iter().zip(&d.clips).take_while(|(a, b)| a == b).count();
        for c in &d.clips[base..] { self.push(Item::PushClip(c.0, c.1)); }
        self.context(d.b, d.x, d.y);
        for _ in &d.clips[base..] { self.push(Item::PopClip); }
        if d.fixed != was_fixed { self.push(Item::Fixed(was_fixed)); self.fixed = was_fixed; }
        self.clips = saved;
    }

    fn contents(&mut self, b: &'t LBox, x: f32, y: f32) {
        let clip = b.style.clips() && b.style.display != Display::Inline && b.node.is_some_and(|n| !matches!(self.inp.doc.tag(n), "html" | "body"));
        let mut cy = y;
        if clip {
            let pr = Rect::new(x + b.bor[3], y + b.bor[0], b.w - b.bor[1] - b.bor[3], b.h - b.bor[0] - b.bor[2]);
            let r = radii(&b.style, b.w, b.h).map(|r| (r - b.bor[0]).max(0.0));
            self.clips.push((pr, r));
            self.push(Item::PushClip(pr, r));
            cy -= b.node.and_then(|n| self.inp.doc.el(n)).map_or(0.0, |e| e.scroll_top).min(b.max_scroll());
        }
        self.frags(b, x, cy);
        for floats in [false, true] {
            for c in &b.children {
                if (c.style.float != Float::None) != floats { continue; }
                let (cx, cy) = (x + c.x, cy + c.y);
                let s = &c.style;
                if s.is_positioned() || s.opacity < 1.0 || s.transformed || s.z.is_some() {
                    let fixed = self.fixed || s.position == Position::Fixed;
                    let clips = if s.position == Position::Fixed { vec![] } else { self.clips.clone() };
                    self.deferred.push(Deferred { z: s.z.unwrap_or(0), b: c, x: cx, y: cy, clips, fixed });
                    continue;
                }
                self.own(c, cx, cy);
                self.contents(c, cx, cy);
            }
        }
        if clip {
            if b.is_scroller() {
                let (vh, total) = (b.h - b.bor[0] - b.bor[2], b.content_h);
                let th = (vh * vh / total).max(20.0).min(vh);
                let top = (y - cy) / b.max_scroll().max(1.0) * (vh - th);
                self.push(Item::Rect { rect: Rect::new(x + b.w - b.bor[1] - 8.0, y + b.bor[0] + top, 6.0, th), color: Color::rgba(0, 0, 0, 90), radii: [3.0; 4] });
            }
            self.clips.pop();
            self.push(Item::PopClip);
        }
    }

    /// Background, borders and replaced content of one box.
    fn own(&mut self, b: &LBox, x: f32, y: f32) {
        let s = &b.style;
        let rect = Rect::new(x, y, b.w, b.h);
        if b.node.is_some() && b.kind != Kind::Row { self.hit(b.node, rect, s); }
        if !s.i.visible { return; }
        let r = radii(s, b.w, b.h);
        for sh in s.shadows.iter().rev().filter(|s| !s.inset && s.color.a > 0) {
            self.push(Item::Shadow { rect: rect.offset(sh.x, sh.y).inset(-sh.spread), color: sh.color, blur: sh.blur, radii: r.map(|r| if r > 0.0 { (r + sh.spread).max(0.0) } else { 0.0 }), hole: (rect, r) });
        }
        let root_bg = b.node.is_some_and(|n| matches!(self.inp.doc.tag(n), "html" | "body"));
        if !root_bg && !s.bg_clip_text { self.background(s, rect, Rect::new(x + b.bor[3], y + b.bor[0], b.w - b.bor[1] - b.bor[3], b.h - b.bor[0] - b.bor[2]), r); }
        self.border(s, rect, b.bor, r);
        if let Some((w, c)) = s.outline { self.push(Item::Border { rect: rect.inset(-w), widths: [w; 4], colors: [c; 4], styles: [BorderStyle::Solid; 4], radii: r.map(|r| if r > 0.0 { r + w } else { 0.0 }) }); }

        let inner = Rect::new(x + b.content_x(), y + b.content_y(), b.content_w(), b.inner_h());
        if let (Kind::Replaced(kind, nw, nh), Some(n)) = (&b.kind, b.node) {
            match kind {
                Replaced::Image => if let Some(img) = b.image.clone() {
                    let fitted = object_fit(s.object_fit, inner, nw.unwrap_or(1.0), nh.unwrap_or(1.0));
                    let rr = r.map(|r| (r - b.bor[0]).max(0.0));
                    self.push(Item::Image { rect: fitted, clip: inner.intersect(&fitted), image: img, radii: rr, repeat: (false, false), tint: None });
                } else if self.inp.doc.attr(n, "loading").is_some() { self.out.lazy.push((n, if self.fixed { 0.0 } else { y })); },
                Replaced::Svg => if let Some(img) = (self.inp.svg)(n, s, inner.w, inner.h) { self.push(Item::Image { rect: inner, clip: inner, image: img, radii: [0.0; 4], repeat: (false, false), tint: None }); },
                Replaced::Blank => if matches!(self.inp.doc.tag(n), "iframe" | "video" | "embed" | "object") { self.push(Item::Rect { rect: inner, color: Color::hex(0xf0f0f0), radii: [0.0; 4] }); },
            }
        }
        if let Some(m) = &b.marker { self.marker(b, m, x, y); }
        if b.control.is_some() { self.control(b, x, y, inner); }
    }

    fn marker(&mut self, b: &LBox, m: &str, x: f32, y: f32) {
        fn first(b: &LBox, y: f32) -> Option<f32> { b.lines.first().map(|l| y + l.baseline).or_else(|| b.children.iter().find_map(|c| first(c, y + c.y))) }
        let s = &b.style;
        let f = s.font();
        let base = first(b, y).unwrap_or(y + b.content_y() + metrics(&f, s.i.font_size).ascent);
        let w = measure(&f, s.i.font_size, m);
        let gap = if m.ends_with(' ') { 0.0 } else { s.i.font_size * 0.5 };
        self.push(Item::Text { x: x + b.content_x() - w - gap, baseline: base, text: m.to_string(), font: f, size: s.i.font_size, color: s.i.color, spacing: 0.0, width: w });
    }

    fn control(&mut self, b: &LBox, x: f32, y: f32, inner: Rect) {
        let Some(n) = b.node else { return };
        let s = &b.style;
        let ty = self.inp.doc.attr(n, "type").unwrap_or("").to_ascii_lowercase();
        let tag = self.inp.doc.tag(n);
        if self.inp.focus == Some(n) && s.outline.is_none() {
            self.push(Item::Border { rect: Rect::new(x, y, b.w, b.h).inset(-1.0), widths: [2.0; 4], colors: [Color::hex(0xc2541b); 4], styles: [BorderStyle::Solid; 4], radii: radii(s, b.w, b.h).map(|r| r + 1.0) });
        }
        if tag == "input" && matches!(ty.as_str(), "checkbox" | "radio") && self.inp.doc.is_checked(n) {
            let c = Color::hex(0xc2541b);
            let r = Rect::new(x, y, b.w, b.h);
            if ty == "radio" { self.push(Item::Rect { rect: r.inset(b.w * 0.25), color: c, radii: [b.w * 0.25; 4] }); return; }
            self.push(Item::Rect { rect: r, color: c, radii: [2.0; 4] });
            let f = FontKey::new("Segoe UI Symbol", true);
            let w = measure(&f, b.h * 0.8, "\u{2713}");
            self.push(Item::Text { x: x + (b.w - w) / 2.0, baseline: y + b.h * 0.82, text: "\u{2713}".into(), font: f, size: b.h * 0.8, color: Color::WHITE, spacing: 0.0, width: w });
        }
        if tag == "select" {
            let f = FontKey::new("Segoe UI Symbol", false);
            self.push(Item::Text { x: x + b.w - 16.0, baseline: y + b.h / 2.0 + 4.0, text: "\u{25be}".into(), font: f, size: 12.0, color: s.i.color, spacing: 0.0, width: 10.0 });
        }
        if tag == "input" && ty == "range" {
            let num = |a: &str, d: f32| self.inp.doc.attr(n, a).and_then(|v| v.parse().ok()).unwrap_or(d);
            let (lo, hi) = (num("min", 0.0), num("max", 100.0));
            let v = self.inp.doc.control_value(n).parse().unwrap_or((lo + hi) / 2.0);
            let t = if hi > lo { ((v - lo) / (hi - lo)).clamp(0.0, 1.0) } else { 0.0 };
            self.push(Item::Rect { rect: Rect::new(inner.x + t * (inner.w - 14.0), inner.y + inner.h / 2.0 - 7.0, 14.0, 14.0), color: Color::hex(0xc2541b), radii: [7.0; 4] });
        }
    }

    /// Caret position within a text control, relative to its border box: (x, baseline).
    fn caret(&self, b: &LBox, n: NodeId, at: usize) -> (f32, f32) {
        let value: Vec<char> = self.inp.doc.control_value(n).chars().collect();
        let m = metrics(&b.style.font(), b.style.i.font_size);
        let empty = (b.content_x(), b.content_y() + if b.center_content { (b.inner_h() - m.ascent - m.descent) / 2.0 } else { 0.0 } + m.ascent);
        if value.is_empty() { return empty; }
        let mut i = 0;
        let mut pos = empty;
        for f in &b.frags {
            let Frag::Text { text, style, rect, baseline, .. } = f else { continue };
            while i < value.len() && value[i] == '\n' {
                if i >= at { return pos; }
                i += 1;
                pos = (b.content_x(), pos.1 + b.style.line_height());
            }
            let len = text.chars().count();
            if at <= i + len {
                let pre: String = text.chars().take(at - i).collect();
                return (rect.x + measure(&style.font(), style.i.font_size, &pre), *baseline);
            }
            i += len;
            pos = (rect.right(), *baseline);
        }
        while i < at && i < value.len() { if value[i] == '\n' { pos = (b.content_x(), pos.1 + b.style.line_height()); } i += 1; }
        pos
    }

    fn frags(&mut self, b: &LBox, x: f32, y: f32) {
        let mut dx = 0.0;
        if let (Some((n, at)), true) = (self.inp.caret, b.control.is_some() && b.kind == Kind::Flow) {
            if b.node == Some(n) {
                let (cx, base) = self.caret(b, n, at);
                // Keep the caret in view when the text is wider than the field.
                if self.inp.doc.tag(n) == "input" { dx = (b.w - b.bor[1] - b.pad[1] - 2.0 - cx).min(0.0); }
                let m = metrics(&b.style.font(), b.style.i.font_size);
                self.push(Item::Rect { rect: Rect::new((x + cx + dx).round(), y + base - m.ascent, 1.0, m.ascent + m.descent), color: b.style.i.color, radii: [0.0; 4] });
            }
        }
        for f in &b.frags {
            match f {
                Frag::Span { node, style, rect, first, last } => {
                    let r = rect.offset(x + dx, y);
                    self.hit(Some(*node), r, style);
                    if !style.i.visible { continue; }
                    let mut rr = radii(style, r.w, r.h);
                    if !first { rr[0] = 0.0; rr[3] = 0.0; }
                    if !last { rr[1] = 0.0; rr[2] = 0.0; }
                    self.background(style, r, r, rr);
                    let w = [style.border(0), if *last { style.border(1) } else { 0.0 }, style.border(2), if *first { style.border(3) } else { 0.0 }];
                    self.border(style, r, w, rr);
                }
                Frag::Text { node, text, style, rect, baseline, .. } => {
                    let r = rect.offset(x + dx, y);
                    if let Some(n) = node { let owner = if self.inp.doc.el(*n).is_some() { Some(*n) } else { self.inp.doc.parent(*n) }; self.hit(owner, r, style); }
                    if !style.i.visible { continue; }
                    let mut color = style.i.color;
                    if color.a == 0 {
                        // Gradient text is approximated with the gradient's first colour.
                        let own = node.and_then(|n| self.inp.doc.parent(n)).and_then(|p| self.inp.styles.get(&p)).map(|s| s.own.clone()).unwrap_or(style.clone());
                        if let (true, Some(BgImage::Gradient(g))) = (own.bg_clip_text, own.bg.first().and_then(|b| b.image.as_ref())) { color = g.stops[0].0; }
                    }
                    let size = style.i.font_size;
                    if color.a > 0 && size >= 1.0 && !text.trim().is_empty() {
                        self.push(Item::Text { x: r.x, baseline: y + baseline, text: text.clone(), font: style.font(), size, color, spacing: style.i.letter_spacing, width: r.w });
                    }
                    self.decorations(*node, style, r, y + baseline);
                }
            }
        }
    }

    /// Underlines and strikes come from any inline ancestor, not just the text's own style.
    fn decorations(&mut self, node: Option<NodeId>, style: &ComputedStyle, r: Rect, base: f32) {
        let thick = (style.i.font_size / 14.0).max(1.0).round();
        let line = |p: &mut Self, s: &ComputedStyle| {
            let c = s.deco_color.unwrap_or(s.i.color);
            for (on, y) in [(s.underline, base + thick + 1.0), (s.line_through, base - style.i.font_size * 0.28), (s.overline, r.y)] {
                if on && c.a > 0 { p.push(Item::Rect { rect: Rect::new(r.x, y.round(), r.w, thick), color: c, radii: [0.0; 4] }); }
            }
        };
        let Some(mut n) = node else { return };
        if self.inp.doc.el(n).is_some() && (style.underline || style.line_through) { line(self, style); return; }
        loop {
            if let Some(s) = self.inp.styles.get(&n) {
                let s = s.own.clone();
                if s.underline || s.line_through || s.overline { line(self, &s); return; }
                if s.out_of_flow() || s.float != Float::None || (s.display != Display::Inline && s.display.is_inline()) { return; }
            }
            match self.inp.doc.parent(n) { Some(p) => n = p, None => return }
        }
    }

    fn border(&mut self, s: &ComputedStyle, rect: Rect, widths: [f32; 4], radii: Radii) {
        if widths.iter().all(|w| *w <= 0.0) { return; }
        let colors = [0, 1, 2, 3].map(|i| s.border_color[i].unwrap_or(s.i.color));
        if (0..4).all(|i| widths[i] <= 0.0 || colors[i].a == 0) { return; }
        self.push(Item::Border { rect, widths, colors, styles: s.border_style, radii });
    }

    fn background(&mut self, s: &ComputedStyle, rect: Rect, origin: Rect, radii: Radii) {
        if let Some(m) = s.mask.as_ref().filter(|m| matches!(m.image, Some(BgImage::Url(_)))) {
            // A masked box is an icon: its colour shows through the mask's shape.
            if s.bg_color.a > 0 { self.bg_layer(m, rect, origin, radii, Some(s.bg_color)); }
            return;
        }
        if s.bg_color.a > 0 && !rect.is_empty() { self.push(Item::Rect { rect, color: s.bg_color, radii }); }
        for b in s.bg.iter().rev() { self.bg_layer(b, rect, origin, radii, None); }
    }

    fn bg_layer(&mut self, b: &Background, rect: Rect, origin: Rect, radii: Radii, tint: Option<Color>) {
        let Some(img) = &b.image else { return };
        if rect.is_empty() || origin.is_empty() { return; }
        let bitmap = match img { BgImage::Url(u) => match (self.inp.bg_image)(u) { Some(b) => Some(b), None => return }, _ => None };
        let natural = bitmap.as_ref().map(|b| (b.width as f32, b.height as f32));
        let (nw, nh) = natural.unwrap_or((origin.w, origin.h));
        let (w, h) = match &b.size {
            BgSize::Auto => (nw, nh),
            BgSize::Cover | BgSize::Contain => {
                let (a, c) = (origin.w / nw, origin.h / nh);
                let k = if b.size == BgSize::Cover { a.max(c) } else { a.min(c) };
                (nw * k, nh * k)
            }
            BgSize::Size(a, c) => match (a.resolve(origin.w), c.resolve(origin.h)) { (Some(w), Some(h)) => (w, h), (Some(w), None) => (w, if natural.is_some() { w * nh / nw } else { origin.h }), (None, Some(h)) => (if natural.is_some() { h * nw / nh } else { origin.w }, h), _ => (nw, nh) },
        };
        if w < 0.5 || h < 0.5 { return; }
        let at = |l: &Len, free: f32| l.resolve(free).unwrap_or(0.0);
        let tile = Rect::new(origin.x + at(&b.pos.0, origin.w - w), origin.y + at(&b.pos.1, origin.h - h), w, h);
        let clip = Rect::new(if b.repeat.0 { rect.x } else { tile.x.max(rect.x) }, if b.repeat.1 { rect.y } else { tile.y.max(rect.y) }, 0.0, 0.0);
        let clip = Rect { w: if b.repeat.0 { rect.w } else { (tile.right().min(rect.right()) - clip.x).max(0.0) }, h: if b.repeat.1 { rect.h } else { (tile.bottom().min(rect.bottom()) - clip.y).max(0.0) }, ..clip };
        match (img, bitmap) {
            (BgImage::Gradient(g), _) => self.push(Item::Gradient { rect: tile, clip, gradient: g.clone(), radii }),
            (_, Some(image)) => self.push(Item::Image { rect: tile, clip, image, radii, repeat: (b.repeat.0 && !(tile.x <= clip.x + 0.01 && tile.right() >= clip.right() - 0.01), b.repeat.1 && !(tile.y <= clip.y + 0.01 && tile.bottom() >= clip.bottom() - 0.01)), tint }),
            _ => {}
        }
    }
}

fn object_fit(f: ObjectFit, r: Rect, nw: f32, nh: f32) -> Rect {
    if nw <= 0.0 || nh <= 0.0 { return r; }
    let (a, b) = (r.w / nw, r.h / nh);
    let k = match f { ObjectFit::Fill => return r, ObjectFit::Contain => a.min(b), ObjectFit::Cover => a.max(b), ObjectFit::None => 1.0, ObjectFit::ScaleDown => a.min(b).min(1.0) };
    let (w, h) = (nw * k, nh * k);
    Rect::new(r.x + (r.w - w) / 2.0, r.y + (r.h - h) / 2.0, w, h)
}
