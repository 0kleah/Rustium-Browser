//! Inline layout: line breaking, alignment and baselines.
use super::{Floats, Frag, Inl, Kind, LBox, Line, Space};
use crate::dom::NodeId;
use crate::style::{ComputedStyle, Float, Overflow, TextAlign, Transform, VAlign};
use gfx::font::{measure, metrics};
use gfx::Rect;
use std::rc::Rc;

enum PK { Text(Option<NodeId>, String), Space(Option<NodeId>, String), Open(NodeId, bool), Close(bool), Atom(usize) }
struct P { k: PK, w: f32, style: Rc<ComputedStyle>, shift: f32 }

struct Span { node: NodeId, style: Rc<ComputedStyle>, first: bool, shift: f32 }

/// Pieces of text between break opportunities.
fn tokens(text: &str, st: &ComputedStyle) -> Vec<(String, bool)> {
    let ws = st.i.white_space;
    let mut out: Vec<(String, bool)> = vec![];
    let mut cur = String::new();
    let cjk = |c: char| matches!(c as u32, 0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFF60 | 0x20000..=0x3FFFF) || (0xAC00..=0xD7A3).contains(&(c as u32));
    let mut prev = '\0';
    for c in text.chars() {
        if matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}') {
            if !cur.is_empty() { out.push((std::mem::take(&mut cur), false)); }
            if c == '\n' && ws.newlines {
                if ws.collapse { while matches!(out.last(), Some((s, true)) if s == " ") { out.pop(); } }
                out.push(("\n".into(), true));
            } else if ws.collapse { if !matches!(out.last(), Some((_, true))) { out.push((" ".into(), true)); } }
            else { out.push((if c == '\t' { "        " } else { " " }.into(), true)); }
        } else {
            let brk = cjk(c) && !matches!(c, '\u{3001}' | '\u{3002}' | '\u{ff0c}' | '\u{ff09}' | '\u{300d}') || cjk(prev) || prev == '\u{200b}' || (matches!(prev, '-' | '\u{2014}' | '\u{2013}') && c.is_alphabetic());
            if brk && !cur.is_empty() { out.push((std::mem::take(&mut cur), false)); }
            cur.push(c);
        }
        prev = c;
    }
    if !cur.is_empty() { out.push((cur, false)); }
    out
}

fn transform(text: &str, t: Transform) -> String {
    match t {
        Transform::None => text.to_string(),
        Transform::Upper => text.to_uppercase(),
        Transform::Lower => text.to_lowercase(),
        Transform::Capitalize => {
            let mut start = true;
            text.chars().flat_map(|c| { let u: Vec<char> = if start && c.is_alphabetic() { c.to_uppercase().collect() } else { vec![c] }; start = !(c.is_alphanumeric() || c == '\''); u }).collect()
        }
    }
}

fn text_w(s: &str, st: &ComputedStyle) -> f32 {
    let n = if st.i.letter_spacing != 0.0 { s.chars().count() as f32 * st.i.letter_spacing } else { 0.0 };
    measure(&st.font(), st.i.font_size, s) + n
}
fn space_w(s: &str, st: &ComputedStyle) -> f32 { text_w(s, st) + st.i.word_spacing }

fn edge(st: &ComputedStyle, side: usize, cw: f32) -> f32 { st.margin[side].or_zero(cw) + st.border(side) + st.padding[side].or_zero(cw) }

/// Distances above and below the baseline that text of this style occupies, including half-leading.
fn strut(st: &ComputedStyle) -> (f32, f32) {
    let m = metrics(&st.font(), st.i.font_size);
    let half = (st.line_height() - m.ascent - m.descent) / 2.0;
    (m.ascent + half, m.descent + half)
}

struct Liner<'a> {
    b: &'a mut LBox,
    root: Rc<ComputedStyle>,
    cw: f32,
    ox: f32, oy: f32,
    y: f32,
    line: Vec<P>,
    x: f32,
    brk: Option<usize>,
    open: Vec<Span>,
    /// Inline boxes open at the start of the current line.
    started: usize,
    indent: f32,
    left: f32, right: f32,
    done: bool,
}

impl LBox {
    pub(super) fn layout_inline(&mut self, cw: f32, ch: Option<f32>, fl: &mut Floats, ox: f32, oy: f32) -> f32 {
        self.frags.clear();
        self.lines.clear();
        let items = self.inline.clone().unwrap();
        let root = self.style.clone();
        let (cx, cy) = (self.content_x(), self.content_y());
        let indent = root.i.indent.or_zero(cw);
        let mut l = Liner { b: self, root: root.clone(), cw, ox, oy, y: 0.0, line: vec![], x: indent, brk: None, open: vec![], started: 0, indent, left: 0.0, right: cw, done: false };
        l.start_line(fl);
        let mut styles = vec![(root, 0.0f32)];
        for it in items.iter() {
            if l.done { break; }
            let (cur, shift) = styles.last().unwrap().clone();
            match it {
                Inl::Text { node, text, style } => {
                    let t = transform(text, style.i.transform);
                    let wrap = style.i.white_space.wrap;
                    for (s, space) in tokens(&t, style) {
                        if s == "\n" && style.i.white_space.newlines { l.finish_line(fl, true); continue; }
                        if space {
                            if style.i.white_space.collapse && l.after_space() { if wrap { l.allow_break(); } continue; }
                            let w = space_w(&s, style);
                            l.push(P { k: PK::Space(*node, s), w, style: style.clone(), shift });
                            if wrap { l.allow_break(); }
                        } else {
                            let w = text_w(&s, style);
                            // Tokens inside one text node only split where a break is allowed.
                            if wrap && matches!(l.line.last(), Some(P { k: PK::Text(n, _), .. }) if n == node) { l.allow_break(); }
                            l.fit(w, wrap, fl);
                            if wrap && style.i.break_word && l.x + w > l.avail() { l.push_broken(*node, &s, style, shift, fl); }
                            else { l.push(P { k: PK::Text(*node, s), w, style: style.clone(), shift }); }
                        }
                    }
                }
                Inl::Open { node, style, resumed } => {
                    let fs = cur.i.font_size;
                    let s = shift + match style.valign { VAlign::Sub => fs * 0.2, VAlign::Super => -fs * 0.35, VAlign::Px(p) => -p, VAlign::Middle => (metrics(&style.font(), style.i.font_size).ascent - metrics(&cur.font(), fs).ascent) * 0.35, _ => 0.0 };
                    let w = if *resumed { 0.0 } else { edge(style, 3, cw) };
                    l.push(P { k: PK::Open(*node, !*resumed), w, style: style.clone(), shift: s });
                    styles.push((style.clone(), s));
                }
                Inl::Close { unfinished } => {
                    let w = if *unfinished { 0.0 } else { edge(&cur, 1, cw) };
                    l.push(P { k: PK::Close(!*unfinished), w, style: cur, shift });
                    styles.pop();
                }
                Inl::Br => l.finish_line(fl, true),
                Inl::Atom(i) => {
                    let wrap = cur.i.white_space.wrap;
                    if wrap { l.allow_break(); }
                    let c = &mut l.b.children[*i];
                    c.layout(Space { cb_w: cw, cb_h: ch, fit: true, ..Default::default() }, None);
                    let (w, style) = (c.outer_w(), c.style.clone());
                    l.fit(w, wrap, fl);
                    l.push(P { k: PK::Atom(*i), w, style, shift });
                    if wrap { l.allow_break(); }
                }
                Inl::Float(i) => {
                    let y = l.y;
                    let c = &mut l.b.children[*i];
                    c.layout(Space { cb_w: cw, cb_h: ch, fit: true, ..Default::default() }, None);
                    let w = c.outer_w();
                    // A float that no longer fits beside the current text goes below this line.
                    let below = l.x > 0.0 && l.x + w > l.right - l.left && !l.line.is_empty();
                    let top = fl.clear(oy + y + if below { l.root.line_height() } else { 0.0 }, c.style.clear);
                    let (fx, fy) = fl.place(w, c.outer_h(), top, ox, ox + cw, c.style.float == Float::Left);
                    c.x = cx + fx - ox + c.mar[3];
                    c.y = cy + fy - oy + c.mar[0];
                    l.update_bounds(fl);
                }
                Inl::Abs(i) => {
                    let inline = l.b.children[*i].style.display == crate::style::Display::Inline;
                    let (x, y) = (l.left + if inline { l.x } else { l.x.min(l.avail()) }, l.y);
                    let c = &mut l.b.children[*i];
                    c.x = cx + x;
                    c.y = cy + y;
                }
            }
        }
        if !l.done { l.finish_line(fl, false); }
        l.y
    }

    pub(super) fn inline_sizes(&self) -> (f32, f32) {
        let (mut min, mut max, mut word, mut line, mut floats) = (0.0f32, 0.0f32, 0.0f32, self.style.i.indent.px_only().unwrap_or(0.0), 0.0f32);
        let mut trailing = 0.0;
        let mut space = true;
        for it in self.inline.as_ref().unwrap().iter() {
            match it {
                Inl::Text { text, style, .. } => {
                    let ws = style.i.white_space;
                    let toks = tokens(&transform(text, style.i.transform), style);
                    let n = toks.len();
                    for (i, (s, sp)) in toks.into_iter().enumerate() {
                        if s == "\n" && ws.newlines { max = max.max(line - trailing); min = min.max(word); line = 0.0; word = 0.0; space = true; trailing = 0.0; continue; }
                        if sp {
                            if ws.wrap { min = min.max(word); word = 0.0; }
                            if ws.collapse && space { continue; }
                            trailing = if ws.collapse { space_w(&s, style) } else { 0.0 };
                            line += space_w(&s, style);
                            if !ws.wrap { word += space_w(&s, style); }
                            space = true;
                        } else {
                            let w = text_w(&s, style);
                            if ws.wrap && i > 0 && !space { min = min.max(word); word = 0.0; }
                            if ws.wrap && style.i.break_word && n > 0 { min = min.max(w.min(style.i.font_size)); } else { word += w; }
                            line += w;
                            space = false;
                            trailing = 0.0;
                        }
                    }
                }
                Inl::Open { style, resumed, .. } => if !resumed { let e = edge(style, 3, 0.0) + edge(style, 1, 0.0); line += e; word += e; },
                Inl::Close { .. } | Inl::Abs(_) => {}
                Inl::Br => { max = max.max(line - trailing); min = min.max(word); line = 0.0; word = 0.0; space = true; trailing = 0.0; }
                Inl::Atom(i) => {
                    let (a, b) = self.children[*i].outer_sizes();
                    if self.style.i.white_space.wrap { min = min.max(word).max(a); word = 0.0; } else { word += a; }
                    line += b;
                    space = false;
                    trailing = 0.0;
                }
                Inl::Float(i) => { let (a, b) = self.children[*i].outer_sizes(); min = min.max(a); floats += b; }
            }
        }
        (min.max(word), max.max(line - trailing) + floats)
    }

    /// Distance from the top margin edge to the baseline when used inline.
    fn inline_baseline(&self) -> f32 {
        fn last(b: &LBox) -> Option<f32> {
            if let Some(l) = b.lines.last() { return Some(l.baseline); }
            if matches!(b.kind, Kind::Flex | Kind::Grid | Kind::Table { .. } | Kind::Row) { return b.children.iter().filter(|c| c.in_flow()).find_map(|c| last(c).map(|y| y + c.flow_y())); }
            b.children.iter().rev().filter(|c| c.in_flow()).find_map(|c| last(c).map(|y| y + c.flow_y()))
        }
        let clipped = self.control.is_none() && self.style.overflow.1 != Overflow::Visible;
        if !matches!(self.kind, Kind::Replaced(..)) && !clipped {
            if let Some(y) = last(self) { return self.mar[0] + y; }
            // An empty text field still aligns as if it held text.
            if self.control.is_some_and(|c| c.1 != 13.0) { let s = strut(&self.style); return self.mar[0] + self.content_y() + (self.inner_h() - s.0 - s.1) / 2.0 + s.0; }
        }
        self.outer_h()
    }
}

impl Liner<'_> {
    fn avail(&self) -> f32 { self.right - self.left }
    fn update_bounds(&mut self, fl: &Floats) {
        let h = self.root.line_height();
        let (a, b) = fl.bounds(self.oy + self.y, h, self.ox, self.ox + self.cw);
        self.left = a - self.ox;
        self.right = b - self.ox;
    }
    fn start_line(&mut self, fl: &Floats) { self.update_bounds(fl); }
    fn after_space(&self) -> bool {
        for p in self.line.iter().rev() {
            match &p.k { PK::Space(..) => return p.style.i.white_space.collapse, PK::Text(..) | PK::Atom(_) => return false, _ => {} }
        }
        true
    }
    fn allow_break(&mut self) { if self.line.iter().any(|p| matches!(p.k, PK::Text(..) | PK::Atom(_) | PK::Space(..))) { self.brk = Some(self.line.len()); } }
    fn push(&mut self, p: P) { self.x += p.w; self.line.push(p); }

    /// Wraps the current line if `w` more pixels do not fit.
    fn fit(&mut self, w: f32, wrap: bool, fl: &mut Floats) {
        if !wrap || self.x + w <= self.avail() + 0.01 { return; }
        if let Some(b) = self.brk {
            let rest = self.line.split_off(b);
            self.finish_line(fl, false);
            for p in rest { self.push(p); }
        }
        // Nothing to break: move below any float that narrows this line.
        if !self.line.iter().any(|p| matches!(p.k, PK::Text(..) | PK::Atom(_))) {
            while self.x + w > self.avail() + 0.01 && self.avail() < self.cw - 0.01 {
                let Some(n) = fl.next_bottom(self.oy + self.y) else { break };
                self.y = n - self.oy;
                self.update_bounds(fl);
            }
        }
    }

    fn push_broken(&mut self, node: Option<NodeId>, s: &str, style: &Rc<ComputedStyle>, shift: f32, fl: &mut Floats) {
        let mut cur = String::new();
        let mut w = 0.0;
        for c in s.chars() {
            let cwid = text_w(c.encode_utf8(&mut [0; 4]), style);
            if self.x + w + cwid > self.avail() && !(cur.is_empty() && self.line.is_empty()) && self.avail() > 0.0 {
                if !cur.is_empty() { self.push(P { k: PK::Text(node, std::mem::take(&mut cur)), w, style: style.clone(), shift }); }
                self.finish_line(fl, false);
                w = 0.0;
            }
            cur.push(c);
            w += cwid;
        }
        if !cur.is_empty() { self.push(P { k: PK::Text(node, cur), w, style: style.clone(), shift }); }
    }

    fn finish_line(&mut self, fl: &mut Floats, forced: bool) {
        let mut line = std::mem::take(&mut self.line);
        self.brk = None;
        // Trailing collapsible spaces hang off the end of the line.
        for p in line.iter_mut().rev() {
            match &p.k {
                PK::Space(..) if p.style.i.white_space.collapse => { p.w = 0.0; p.k = PK::Space(None, String::new()); }
                PK::Open(..) | PK::Close(_) => {}
                _ => break,
            }
        }
        let has_box = line.iter().any(|p| match &p.k { PK::Text(..) | PK::Atom(_) => true, PK::Space(_, s) => !s.is_empty(), PK::Open(..) | PK::Close(_) => p.w > 0.0 });
        let indent = std::mem::take(&mut self.indent);
        if !has_box && !forced {
            for p in &line { self.track(p); }
            self.x = 0.0;
            return;
        }
        let mut width: f32 = line.iter().map(|p| p.w).sum::<f32>() + indent;

        let clamp_here = self.root.line_clamp.is_some_and(|n| self.b.lines.len() + 1 >= n) && !forced;
        let more = clamp_here && self.root.overflow.1 != Overflow::Visible;
        if (self.root.ellipsis && self.root.overflow.0 != Overflow::Visible && width > self.avail() + 0.5) || (more && width > self.avail() * 0.7) {
            let dots = text_w("\u{2026}", &self.root);
            let mut x = indent;
            let max = self.avail() - dots;
            let mut cut = line.len();
            for (i, p) in line.iter_mut().enumerate() {
                if x + p.w > max {
                    if let PK::Text(_, s) = &mut p.k {
                        while !s.is_empty() && x + text_w(s, &p.style) > max { s.pop(); }
                        s.push('\u{2026}');
                        p.w = text_w(s, &p.style);
                        cut = i + 1;
                    } else { cut = i; }
                    break;
                }
                x += p.w;
            }
            let tail: Vec<P> = line.drain(cut..).filter(|p| matches!(p.k, PK::Close(_) | PK::Open(..))).collect();
            line.extend(tail);
            width = line.iter().map(|p| p.w).sum::<f32>() + indent;
        }

        // Vertical metrics: everything on the line contributes above/below the baseline.
        let (mut asc, mut desc) = strut(&self.root);
        if self.b.node.is_none() && line.iter().all(|p| !matches!(p.k, PK::Text(..) | PK::Space(..))) && self.root.i.font_size == 0.0 { asc = 0.0; desc = 0.0; }
        let mut tall = 0.0f32;
        let root_m = metrics(&self.root.font(), self.root.i.font_size);
        let atom_top = |c: &LBox, shift: f32| -> Option<f32> {
            let h = c.outer_h();
            Some(shift + match c.style.valign {
                VAlign::Top | VAlign::Bottom => return None,
                VAlign::Middle => -root_m.x_height / 2.0 - h / 2.0,
                VAlign::TextTop => -root_m.ascent,
                VAlign::TextBottom => root_m.descent - h,
                VAlign::Px(p) => -c.inline_baseline() - p,
                VAlign::Sub => -c.inline_baseline() + self.root.i.font_size * 0.2,
                VAlign::Super => -c.inline_baseline() - self.root.i.font_size * 0.35,
                VAlign::Baseline => -c.inline_baseline(),
            })
        };
        for p in &line {
            match &p.k {
                PK::Text(..) => { let (a, d) = strut(&p.style); asc = asc.max(a - p.shift); desc = desc.max(d + p.shift); }
                PK::Atom(i) => {
                    let c = &self.b.children[*i];
                    match atom_top(c, p.shift) { Some(t) => { asc = asc.max(-t); desc = desc.max(t + c.outer_h()); } None => tall = tall.max(c.outer_h()) }
                }
                _ => {}
            }
        }
        if tall > asc + desc { desc = tall - asc; }
        let h = asc + desc;
        let base = self.y + asc;

        let free = self.avail() - width;
        let mut gap = 0.0;
        let mut x = self.left + indent + match self.root.i.text_align {
            TextAlign::Center | TextAlign::BlockCenter => (free / 2.0).max(0.0),
            TextAlign::Right | TextAlign::End => free.max(0.0),
            TextAlign::Justify if !forced && self.more_follows(&line) => {
                let n = line.iter().filter(|p| matches!(&p.k, PK::Space(_, s) if !s.is_empty())).count();
                if n > 0 && free > 0.0 { gap = free / n as f32; }
                0.0
            }
            _ => 0.0,
        };

        let (cx, cy) = (self.b.content_x(), self.b.content_y());
        let mut spans: Vec<Frag> = vec![];
        let mut texts: Vec<Frag> = vec![];
        let mut stack: Vec<usize> = vec![];
        let mk = |s: &Span, x: f32, first: bool| {
            let m = metrics(&s.style.font(), s.style.i.font_size);
            let (pt, pb) = (s.style.padding[0].or_zero(0.0) + s.style.border(0), s.style.padding[2].or_zero(0.0) + s.style.border(2));
            Frag::Span { node: s.node, style: s.style.clone(), rect: Rect::new(cx + x, cy + base + s.shift - m.ascent - pt, 0.0, m.ascent + m.descent + pt + pb), first, last: false }
        };
        for s in &self.open { stack.push(spans.len()); spans.push(mk(s, x, false)); }
        for p in &line {
            match &p.k {
                PK::Open(n, first) => {
                    let s = Span { node: *n, style: p.style.clone(), first: *first, shift: p.shift };
                    let m = if *first { p.style.margin[3].or_zero(self.cw) } else { 0.0 };
                    stack.push(spans.len());
                    spans.push(mk(&s, x + m, *first));
                }
                PK::Close(last) => if let Some(i) = stack.pop() {
                    let m = if *last { p.style.margin[1].or_zero(self.cw) } else { 0.0 };
                    if let Frag::Span { rect, last: l, .. } = &mut spans[i] { rect.w = (cx + x + p.w - m - rect.x).max(0.0); *l = *last; }
                },
                PK::Text(n, s) | PK::Space(n, s) => {
                    let space = matches!(p.k, PK::Space(..));
                    let extra = if space && !s.is_empty() { gap } else { 0.0 };
                    if !s.is_empty() {
                        let m = metrics(&p.style.font(), p.style.i.font_size);
                        let merge = matches!(texts.last(), Some(Frag::Text { node, style, rect, .. }) if node == n && Rc::ptr_eq(style, &p.style) && (rect.right() - cx - x).abs() < 0.5) && gap == 0.0 && p.style.i.word_spacing == 0.0;
                        if merge { if let Some(Frag::Text { text, rect, .. }) = texts.last_mut() { text.push_str(s); rect.w += p.w; } }
                        else { texts.push(Frag::Text { node: *n, text: s.clone(), style: p.style.clone(), rect: Rect::new(cx + x, cy + base + p.shift - m.ascent, p.w + extra, m.ascent + m.descent), baseline: cy + base + p.shift, word_gap: 0.0 }); }
                    }
                    x += extra;
                }
                PK::Atom(i) => {
                    let c = &self.b.children[*i];
                    let top = match atom_top(c, p.shift) { Some(t) => base + t, None => if c.style.valign == VAlign::Top { self.y } else { self.y + h - c.outer_h() } };
                    let c = &mut self.b.children[*i];
                    c.x = cx + x + c.mar[3];
                    c.y = cy + top + c.mar[0];
                }
            }
            x += p.w;
        }
        for i in stack { if let Frag::Span { rect, .. } = &mut spans[i] { rect.w = (cx + x - rect.x).max(0.0); } }
        for p in &line { self.track(p); }
        self.b.frags.extend(spans);
        self.b.frags.extend(texts);
        self.b.lines.push(Line { y: cy + self.y, h, baseline: cy + base });
        self.y += h;
        self.x = 0.0;
        if more { self.done = true; }
        self.start_line(fl);
    }

    /// Justified text stretches every line but the last; a line is last when nothing was carried over.
    fn more_follows(&self, line: &[P]) -> bool { matches!(line.last(), Some(P { k: PK::Space(None, s), .. }) if s.is_empty()) && !self.done }

    fn track(&mut self, p: &P) {
        match &p.k {
            PK::Open(n, first) => self.open.push(Span { node: *n, style: p.style.clone(), first: *first, shift: p.shift }),
            PK::Close(_) => { self.open.pop(); }
            _ => {}
        }
        self.started = self.open.iter().filter(|s| s.first).count();
    }
}
