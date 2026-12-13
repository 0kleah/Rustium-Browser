//! Flexible box layout.
use super::{distribute, Kind, LBox, Space};
use crate::css::values::Len;
use crate::style::{Align, Overflow};

struct Item { i: usize, base: f32, main: f32, min: f32, max: f32, margins: f32, frozen: bool }

impl LBox {
    /// Returns the content height.
    pub(super) fn layout_flex(&mut self, cw: f32, ch: Option<f32>, min_h: f32) -> f32 {
        let st = self.style.clone();
        let col = st.column;
        let (cx, cy) = (self.content_x(), self.content_y());
        let (main_gap, cross_gap) = if col { (st.gap.0.or_zero(ch.unwrap_or(0.0)), st.gap.1.or_zero(cw)) } else { (st.gap.1.or_zero(cw), st.gap.0.or_zero(ch.unwrap_or(0.0))) };
        let main_avail = if col { ch } else { Some(cw) };
        let align_of = |c: &LBox| match if c.style.align_self == Align::Auto { st.align_items } else { c.style.align_self } { Align::Normal | Align::Auto => Align::Stretch, a => a };

        let mut order: Vec<usize> = (0..self.children.len()).filter(|i| !self.children[*i].style.out_of_flow()).collect();
        order.sort_by_key(|i| self.children[*i].style.order);
        for c in &mut self.children { if c.style.out_of_flow() { c.x = cx; c.y = cy; } }

        let mut items = vec![];
        for i in order {
            let c = &mut self.children[i];
            c.resolve_edges(cw);
            let s = c.style.clone();
            let stretch = align_of(c) == Align::Stretch;
            let extra = if col { c.v_extra() } else { c.h_extra() };
            let bx = |v: f32| if s.border_box { v.max(extra) } else { v + extra };
            let margins = if col { c.mar[0] + c.mar[2] } else { c.mar[1] + c.mar[3] };
            let size = if col { &s.height } else { &s.width };
            let basis = if s.basis.is_auto() { size } else { &s.basis };
            let definite = basis.resolve_opt(main_avail).map(bx);
            let mut content_h = None;
            let base = match definite {
                Some(v) => v,
                None if col => {
                    let side_auto = s.margin[1].is_auto() || s.margin[3].is_auto();
                    c.measure(Space { cb_w: cw, cb_h: ch, fit: !stretch || st.wrap || side_auto, ..Default::default() });
                    content_h = Some(c.h);
                    c.h
                }
                None => match basis { Len::MinContent => c.content_sizes().0 + extra, _ => {
                    if let (Kind::Replaced(..), _) | (_, Some(_)) = (&c.kind, s.aspect) {
                        c.measure(Space { cb_w: cw, cb_h: ch, fit: true, ..Default::default() });
                        c.w
                    } else { c.content_sizes().1 + extra }
                } },
            };
            let (lo, hi) = if col { (&s.min_height, &s.max_height) } else { (&s.min_width, &s.max_width) };
            let max = hi.resolve_opt(main_avail).map_or(f32::INFINITY, bx);
            let over = if col { s.overflow.1 } else { s.overflow.0 };
            let min = match lo.resolve_opt(main_avail) {
                Some(v) => bx(v),
                // Automatic minimum: an item does not shrink below its content.
                None if over == Overflow::Visible => {
                    let content = if col {
                        match content_h {
                            Some(h) => h,
                            None => { c.measure(Space { cb_w: cw, cb_h: None, fit: !stretch, ..Default::default() }); c.content_h + c.bor[0] + c.bor[2] }
                        }
                    } else if matches!(c.kind, Kind::Replaced(..)) { base.min(c.content_sizes().0 + extra) } else { c.content_sizes().0 + extra };
                    size.resolve_opt(main_avail).map_or(content, |v| content.min(bx(v))).min(max)
                }
                None => extra,
            };
            items.push(Item { i, base, main: base.min(max).max(min), min, max, margins, frozen: false });
        }

        // Break into lines.
        let mut lines: Vec<Vec<Item>> = vec![vec![]];
        let mut used = 0.0;
        for it in items {
            let need = it.main + it.margins;
            let cur = lines.last_mut().unwrap();
            if st.wrap && !cur.is_empty() && main_avail.is_some_and(|a| used + main_gap + need > a + 0.01) { lines.push(vec![]); used = 0.0; }
            let cur = lines.last_mut().unwrap();
            used += need + if cur.is_empty() { 0.0 } else { main_gap };
            cur.push(it);
        }

        let mut main_size = main_avail.unwrap_or(0.0);
        if main_avail.is_none() {
            let natural = lines.iter().map(|l| l.iter().map(|i| i.main + i.margins).sum::<f32>() + main_gap * l.len().saturating_sub(1) as f32).fold(0.0, f32::max);
            main_size = natural.max(min_h);
            if let Some(m) = st.max_height.px_only().filter(|_| !st.max_height.is_auto()) { main_size = main_size.min((m - if st.border_box { self.v_extra() } else { 0.0 }).max(0.0)); }
        }
        for l in &mut lines { resolve(l, main_size, main_gap, &self.children); }

        // Cross sizes.
        let space_of = |c: &LBox, main: f32| {
            let stretch = align_of(c) == Align::Stretch;
            let side_auto = c.style.margin[1].is_auto() || c.style.margin[3].is_auto();
            if col { Space { cb_w: cw, cb_h: Some(main_size), fit: !stretch || st.wrap || side_auto, force_h: Some(main), force_w: None } }
            else { Space { cb_w: cw, cb_h: ch, fit: false, force_w: Some(main), force_h: None } }
        };
        let cross_avail = if col { Some(cw) } else { ch };
        let mut cross: Vec<f32> = vec![];
        for l in &lines {
            let mut size = 0.0f32;
            for it in l {
                let c = &mut self.children[it.i];
                let sp = space_of(c, it.main);
                c.measure(sp);
                size = size.max(if col { c.outer_w() } else { c.outer_h() });
            }
            cross.push(size);
        }
        if let Some(a) = cross_avail.or(if min_h > 0.0 { Some(min_h) } else { None }) {
            let definite = cross_avail.is_some();
            if !st.wrap { cross[0] = if definite { a } else { cross[0].max(a) }; }
            else if matches!(st.align_content, Align::Normal | Align::Stretch) {
                let free = a - cross.iter().sum::<f32>() - cross_gap * (cross.len() - 1) as f32;
                if free > 0.0 { let add = free / cross.len() as f32; for c in &mut cross { *c += add; } }
            }
        }
        let total_cross = cross.iter().sum::<f32>() + cross_gap * (cross.len() - 1) as f32;
        let (mut pos, between) = if st.wrap { distribute(st.align_content, cross_avail.map_or(0.0, |a| a - total_cross), cross.len()) } else { (0.0, 0.0) };
        if st.wrap_reverse { lines.reverse(); cross.reverse(); }

        for (l, size) in lines.iter().zip(&cross) {
            let used: f32 = l.iter().map(|i| i.main + i.margins).sum::<f32>() + main_gap * l.len().saturating_sub(1) as f32;
            let free = main_size - used;
            let auto = |c: &LBox| if col { (c.style.margin[0].is_auto(), c.style.margin[2].is_auto()) } else { (c.style.margin[3].is_auto(), c.style.margin[1].is_auto()) };
            let autos: usize = l.iter().map(|i| { let a = auto(&self.children[i.i]); a.0 as usize + a.1 as usize }).sum();
            let (mut m, step) = if autos > 0 && free > 0.0 { (0.0, 0.0) } else { distribute(st.justify_content, free, l.len()) };
            let auto_size = if autos > 0 { free.max(0.0) / autos as f32 } else { 0.0 };
            for it in l {
                let c = &mut self.children[it.i];
                let a = align_of(c);
                let size_auto = if col { c.style.width.is_auto() } else { c.style.height.is_auto() };
                let cross_auto = if col { (c.style.margin[3].is_auto(), c.style.margin[1].is_auto()) } else { (c.style.margin[0].is_auto(), c.style.margin[2].is_auto()) };
                let mut sp = space_of(c, it.main);
                if a == Align::Stretch && size_auto && cross_auto == (false, false) {
                    if col { let w = c.clamp_w((size - c.mar[1] - c.mar[3]).max(0.0), cw); if (w - c.w).abs() > 0.01 { sp = Space { cb_w: cw, cb_h: Some(main_size), force_w: Some(w), force_h: Some(it.main), fit: false }; } }
                    else { let h = c.clamp_h((size - c.mar[0] - c.mar[2]).max(0.0), ch); if (h - c.h).abs() > 0.01 { sp = Space { cb_w: cw, cb_h: ch, force_w: Some(it.main), force_h: Some(h), fit: false }; } }
                }
                c.layout(sp, None);
                let before = auto(c);
                if before.0 { m += auto_size; }
                let outer = if col { c.outer_w() } else { c.outer_h() };
                let room = size - outer;
                let off = match (cross_auto, a) {
                    ((true, true), _) => room.max(0.0) / 2.0,
                    ((true, false), _) => room.max(0.0),
                    ((false, true), _) => 0.0,
                    (_, Align::Center) => room / 2.0,
                    (_, Align::End) => room,
                    _ => 0.0,
                };
                let main_pos = if st.reverse { main_size - m - it.main - it.margins } else { m };
                let (x, y) = if col { (pos + off, main_pos) } else { (main_pos, pos + off) };
                c.x = cx + x + c.mar[3];
                c.y = cy + y + c.mar[0];
                m += it.main + it.margins + main_gap + step;
                if before.1 { m += auto_size; }
            }
            pos += size + cross_gap + between;
        }
        if col { main_size.max(0.0) } else { total_cross }
    }
}

/// Grows or shrinks the items of one line to fill `avail`.
fn resolve(l: &mut [Item], avail: f32, gap: f32, boxes: &[LBox]) {
    let gaps = gap * l.len().saturating_sub(1) as f32;
    let total: f32 = l.iter().map(|i| i.main + i.margins).sum::<f32>() + gaps;
    let grow = total < avail;
    let factor = |i: &Item| { let s = &boxes[i.i].style; if grow { s.grow } else { s.shrink * i.base } };
    for i in l.iter_mut() { i.frozen = factor(i) == 0.0 || (grow && i.base > i.main) || (!grow && i.base < i.main); }
    for _ in 0..=l.len() {
        let used: f32 = l.iter().map(|i| if i.frozen { i.main } else { i.base } + i.margins).sum::<f32>() + gaps;
        let sum: f32 = l.iter().filter(|i| !i.frozen).map(factor).sum();
        if sum <= 0.0 { return; }
        let mut free = avail - used;
        if grow && sum < 1.0 { free *= sum; }
        let mut violation = 0.0;
        for i in l.iter_mut().filter(|i| !i.frozen) {
            let want = i.base + free * factor(i) / sum;
            i.main = want.min(i.max).max(i.min).max(0.0);
            violation += i.main - want;
        }
        if violation.abs() < 0.01 { return; }
        // Freeze items that hit a limit in the dominant direction and redistribute.
        for i in l.iter_mut().filter(|i| !i.frozen) { if (violation > 0.0 && i.main <= i.min) || (violation < 0.0 && i.main >= i.max) { i.frozen = true; } }
    }
}
