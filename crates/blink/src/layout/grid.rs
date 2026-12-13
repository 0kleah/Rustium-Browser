//! Grid layout: explicit and automatic placement, flexible tracks, areas and gaps.
use super::{distribute, LBox, Space};
use crate::css::values::Len;
use crate::style::{Align, GridLine, Template, Track};

#[derive(Clone, Copy)]
struct Slot { i: usize, col: usize, cols: usize, row: usize, rows: usize }

/// No page needs more tracks than this, and hostile ones would exhaust memory.
const MAX_TRACKS: i32 = 1000;

fn expand(t: &Template, avail: Option<f32>, gap: f32) -> (Vec<Track>, Vec<(String, usize)>) {
    let mut tracks = t.tracks.clone();
    let mut names = t.names.clone();
    if let Some((at, rep)) = &t.auto_repeat {
        let size = |t: &Track| match t { Track::Len(l) => l.or_zero(avail.unwrap_or(0.0)), Track::MinMax(a, b) => match (&**a, &**b) { (Track::Len(l), _) | (_, Track::Len(l)) => l.or_zero(avail.unwrap_or(0.0)), _ => 0.0 }, _ => 0.0 };
        let unit: f32 = rep.iter().map(|t| size(t) + gap).sum();
        let fixed: f32 = t.tracks.iter().map(|t| size(t) + gap).sum();
        let n = match avail { Some(a) if unit > 0.5 => (((a + gap - fixed) / unit + 0.001).floor() as i32).clamp(1, MAX_TRACKS / rep.len() as i32), _ => 1 } as usize;
        // Lines after the repeated tracks move along by the tracks inserted.
        for name in names.iter_mut() { if name.1 > *at { name.1 += rep.len() * n; } }
        let all: Vec<Track> = std::iter::repeat_n(rep.clone(), n).flatten().collect();
        tracks.splice(*at..*at, all);
    }
    (tracks, names)
}

impl LBox {
    fn grid_place(&self, cols: &[Track], rows: usize, cn: &[(String, usize)], rn: &[(String, usize)]) -> (Vec<Slot>, usize, usize) {
        let st = &self.style;
        let area = |name: &str| -> Option<(usize, usize, usize, usize)> {
            let mut r: Option<(usize, usize, usize, usize)> = None;
            for (y, row) in st.areas.iter().enumerate() {
                for (x, n) in row.iter().enumerate() { if n == name { r = Some(r.map_or((x, x + 1, y, y + 1), |a| (a.0.min(x), a.1.max(x + 1), a.2, y + 1))); } }
            }
            r
        };
        let explicit_cols = cols.len().max(st.areas.iter().map(|r| r.len()).max().unwrap_or(0)).max(1);
        let explicit_rows = rows.max(st.areas.len());
        // Resolves a line pair to (start, span).
        let range = |g: &(GridLine, GridLine), n: usize, names: &[(String, usize)], horiz: bool| -> (Option<usize>, usize) {
            let line = |l: &GridLine, end: bool| -> Option<i32> {
                match l {
                    GridLine::Line(i) => Some(if *i > 0 { i - 1 } else { n as i32 + 1 + i }.clamp(0, MAX_TRACKS)),
                    GridLine::Name(s) => names.iter().find(|x| x.0 == *s).map(|x| x.1 as i32).or_else(|| {
                        let (base, start) = if let Some(b) = s.strip_suffix("-start") { (b, true) } else if let Some(b) = s.strip_suffix("-end") { (b, false) } else { (s.as_str(), !end) };
                        area(base).map(|a| match (horiz, start) { (true, true) => a.0, (true, false) => a.1, (false, true) => a.2, _ => a.3 } as i32)
                    }),
                    _ => None,
                }
            };
            let span = |l: &GridLine| if let GridLine::Span(s) = l { Some(*s as usize) } else { None };
            match (line(&g.0, false), line(&g.1, true)) {
                (Some(a), Some(b)) => (Some(a.min(b) as usize), (a - b).unsigned_abs().max(1) as usize),
                (Some(a), None) => (Some(a as usize), span(&g.1).unwrap_or(1)),
                (None, Some(b)) => { let s = span(&g.0).unwrap_or(1); (Some((b as usize).saturating_sub(s)), s) }
                _ => (None, span(&g.0).or(span(&g.1)).unwrap_or(1)),
            }
        };
        let mut order: Vec<usize> = (0..self.children.len()).filter(|i| !self.children[*i].style.out_of_flow()).collect();
        order.sort_by_key(|i| self.children[*i].style.order);
        let want: Vec<_> = order.iter().map(|i| { let s = &self.children[*i].style; (*i, range(&s.grid_col, explicit_cols, cn, true), range(&s.grid_row, explicit_rows, rn, false)) }).collect();
        let flow_col = st.auto_flow_col;
        let ncols = want.iter().map(|w| w.1 .0.unwrap_or(0) + w.1 .1).max().unwrap_or(1).max(explicit_cols);
        let mut used: Vec<Vec<bool>> = vec![];
        let mut slots: Vec<Slot> = vec![];
        let free = |used: &Vec<Vec<bool>>, c: usize, cs: usize, r: usize, rs: usize| (r..r + rs).all(|y| used.get(y).is_none_or(|row| (c..c + cs).all(|x| !row.get(x).copied().unwrap_or(false))));
        let mark = |used: &mut Vec<Vec<bool>>, s: &Slot| for y in s.row..s.row + s.rows {
            while used.len() <= y { used.push(vec![]); }
            if used[y].len() < s.col + s.cols { used[y].resize(s.col + s.cols, false); }
            for x in s.col..s.col + s.cols { used[y][x] = true; }
        };
        for pass in 0..2 {
            let (mut cr, mut cc) = (0usize, 0usize);
            for (i, (c, cs), (r, rs)) in &want {
                if (pass == 0) != (c.is_some() && r.is_some()) { continue; }
                let slot = match (*c, *r) {
                    (Some(c), Some(r)) => Slot { i: *i, col: c, cols: *cs, row: r, rows: *rs },
                    (Some(c), None) => {
                        if c < cc { cr += 1; }
                        while !free(&used, c, *cs, cr, *rs) { cr += 1; }
                        cc = c + cs;
                        Slot { i: *i, col: c, cols: *cs, row: cr, rows: *rs }
                    }
                    (None, Some(r)) => { let mut c = 0; while !free(&used, c, *cs, r, *rs) { c += 1; } Slot { i: *i, col: c, cols: *cs, row: r, rows: *rs } }
                    (None, None) if flow_col => {
                        let n = explicit_rows.max(1);
                        while cr + rs > n.max(*rs) || !free(&used, cc, *cs, cr, *rs) { cr += 1; if cr + rs > n.max(*rs) { cr = 0; cc += 1; } }
                        Slot { i: *i, col: cc, cols: *cs, row: cr, rows: *rs }
                    }
                    (None, None) => {
                        while cc + cs > ncols.max(*cs) || !free(&used, cc, *cs, cr, *rs) { cc += 1; if cc + cs > ncols.max(*cs) { cc = 0; cr += 1; } }
                        let s = Slot { i: *i, col: cc, cols: *cs, row: cr, rows: *rs };
                        cc += cs;
                        s
                    }
                };
                mark(&mut used, &slot);
                slots.push(slot);
            }
        }
        let nc = slots.iter().map(|s| s.col + s.cols).max().unwrap_or(0).max(explicit_cols);
        let nr = slots.iter().map(|s| s.row + s.rows).max().unwrap_or(0).max(explicit_rows);
        (slots, nc, nr)
    }

    pub(super) fn grid_sizes(&self) -> (f32, f32) {
        let gap = self.style.gap.1.px_only().unwrap_or(0.0);
        let (tracks, cn) = expand(&self.style.grid_cols, None, gap);
        let (slots, nc, _) = self.grid_place(&tracks, self.style.grid_rows.tracks.len(), &cn, &self.style.grid_rows.names);
        let fixed = |t: &Track| if let Track::Len(l) = t { l.px_only() } else { None };
        let (mut min, mut max) = (vec![0.0f32; nc], vec![0.0f32; nc]);
        for (i, t) in tracks.iter().enumerate() { if let Some(v) = fixed(t) { min[i] = v; max[i] = v; } }
        for s in slots.iter().filter(|s| s.cols == 1) {
            if tracks.get(s.col).and_then(fixed).is_some() { continue; }
            let (a, b) = self.children[s.i].outer_sizes();
            min[s.col] = min[s.col].max(a);
            max[s.col] = max[s.col].max(b);
        }
        let g = gap * nc.saturating_sub(1) as f32;
        (min.iter().sum::<f32>() + g, max.iter().sum::<f32>() + g)
    }

    /// Returns the content height.
    pub(super) fn layout_grid(&mut self, cw: f32, ch: Option<f32>) -> f32 {
        let st = self.style.clone();
        let (cx, cy) = (self.content_x(), self.content_y());
        let (rg, cg) = (st.gap.0.or_zero(ch.unwrap_or(0.0)), st.gap.1.or_zero(cw));
        let (mut cols, cn) = expand(&st.grid_cols, Some(cw), cg);
        let (mut rows, rn) = expand(&st.grid_rows, ch, rg);
        let (slots, nc, nr) = self.grid_place(&cols, rows.len(), &cn, &rn);
        let auto = |v: &[Track], i: usize| if v.is_empty() { Track::Auto } else { v[i % v.len()].clone() };
        let (ec, er) = (cols.len(), rows.len());
        while cols.len() < nc { cols.push(auto(&st.auto_cols, cols.len() - ec)); }
        while rows.len() < nr { rows.push(auto(&st.auto_rows, rows.len() - er)); }
        for c in &mut self.children { c.resolve_edges(cw); if c.style.out_of_flow() { c.x = cx; c.y = cy; } }

        let contrib: Vec<(usize, usize, f32, f32)> = slots.iter().map(|s| { let c = &self.children[s.i]; let (a, b) = c.outer_sizes(); (s.col, s.cols, if c.style.clips() { 0.0 } else { a }, b) }).collect();
        let stretch_cols = matches!(st.justify_content, Align::Normal | Align::Stretch);
        let cs = size_tracks(&cols, Some(cw), cg, &contrib, stretch_cols);
        let used = cs.iter().sum::<f32>() + cg * nc.saturating_sub(1) as f32;
        let (x0, xs) = distribute(st.justify_content, cw - used, nc);
        let col_x = |c: usize| x0 + cs[..c].iter().sum::<f32>() + (cg + xs) * c as f32;

        let mut heights = vec![];
        let mut spaces = vec![];
        for s in &slots {
            let w = cs[s.col..s.col + s.cols].iter().sum::<f32>() + (cg + xs) * (s.cols - 1) as f32;
            let c = &mut self.children[s.i];
            let js = match if c.style.justify_self == Align::Auto { st.justify_items } else { c.style.justify_self } { Align::Normal | Align::Auto => Align::Stretch, a => a };
            let fit = js != Align::Stretch || c.style.margin[1].is_auto() || c.style.margin[3].is_auto();
            let sp = Space { cb_w: w, cb_h: None, fit, ..Default::default() };
            c.measure(sp);
            spaces.push(sp);
            let free = w - c.outer_w();
            let off = match (c.style.margin[3].is_auto(), c.style.margin[1].is_auto(), js) { (true, true, _) => free.max(0.0) / 2.0, (true, false, _) => free.max(0.0), (_, _, Align::Center) => free / 2.0, (_, _, Align::End) => free, _ => 0.0 };
            c.x = cx + col_x(s.col) + off + c.mar[3];
            let h = c.outer_h();
            heights.push((s.row, s.rows, h, h));
        }
        let stretch_rows = matches!(st.align_content, Align::Normal | Align::Stretch) && ch.is_some();
        let rs = size_tracks(&rows, ch, rg, &heights, stretch_rows);
        let used = rs.iter().sum::<f32>() + rg * nr.saturating_sub(1) as f32;
        let (y0, ys) = distribute(st.align_content, ch.map_or(0.0, |h| h - used), nr);
        for (s, sp) in slots.iter().zip(spaces) {
            let mut sp = sp;
            let y = y0 + rs[..s.row].iter().sum::<f32>() + (rg + ys) * s.row as f32;
            let h = rs[s.row..s.row + s.rows].iter().sum::<f32>() + (rg + ys) * (s.rows - 1) as f32;
            let w = cs[s.col..s.col + s.cols].iter().sum::<f32>() + (cg + xs) * (s.cols - 1) as f32;
            let c = &mut self.children[s.i];
            let a = match if c.style.align_self == Align::Auto { st.align_items } else { c.style.align_self } { Align::Normal | Align::Auto => Align::Stretch, a => a };
            let va = (c.style.margin[0].is_auto(), c.style.margin[2].is_auto());
            if a == Align::Stretch && va == (false, false) && c.style.aspect.is_none() && (c.style.height.is_auto() || c.style.height.has_pct()) && !matches!(c.kind, super::Kind::Replaced(..)) {
                let want = if c.style.height.has_pct() { c.fixed_h(Some(h)).unwrap_or(h) } else { c.clamp_h((h - c.mar[0] - c.mar[2]).max(0.0), Some(h)) };
                if (want - c.h).abs() > 0.01 { sp = Space { cb_w: w, cb_h: Some(h), force_w: Some(c.w), force_h: Some(want), fit: false }; }
            }
            c.layout(sp, None);
            let free = h - c.outer_h();
            let off = match (va, a) { ((true, true), _) => free.max(0.0) / 2.0, ((true, false), _) => free.max(0.0), (_, Align::Center) => free / 2.0, (_, Align::End) => free, _ => 0.0 };
            c.y = cy + y + off + c.mar[0];
        }
        used
    }
}

/// Sizes tracks from their definitions and item contributions `(start, span, min, max)`.
fn size_tracks(t: &[Track], avail: Option<f32>, gap: f32, items: &[(usize, usize, f32, f32)], stretch: bool) -> Vec<f32> {
    let n = t.len();
    let mut base = vec![0.0f32; n];
    let mut limit = vec![0.0f32; n];
    let mut fr = vec![0.0f32; n];
    let len = |l: &Len| l.resolve_opt(avail);
    for (i, t) in t.iter().enumerate() {
        let single: Vec<_> = items.iter().filter(|c| c.0 == i && c.1 == 1).collect();
        let (mn, mx) = (single.iter().map(|c| c.2).fold(0.0, f32::max), single.iter().map(|c| c.3).fold(0.0, f32::max));
        match t {
            Track::Len(l) => { let v = match l { Len::MinContent => mn, Len::MaxContent => mx, l => len(l).unwrap_or(mx) }; base[i] = v; limit[i] = v; }
            Track::Fr(f) => { fr[i] = *f; base[i] = mn; limit[i] = mn; }
            Track::Auto => { base[i] = mn; limit[i] = mx; }
            Track::MinMax(a, b) => {
                base[i] = match &**a { Track::Len(Len::MaxContent) => mx, Track::Len(Len::MinContent) => mn, Track::Len(l) => len(l).unwrap_or(mn), _ => mn };
                match &**b {
                    Track::Fr(f) => { fr[i] = *f; limit[i] = base[i]; }
                    Track::Len(Len::MinContent) => limit[i] = mn,
                    Track::Len(l) => limit[i] = len(l).unwrap_or(mx).max(base[i]),
                    _ => limit[i] = mx.max(base[i]),
                }
            }
        }
    }
    // Spanning items widen their non-fixed tracks evenly.
    let mut spans: Vec<_> = items.iter().filter(|c| c.1 > 1).collect();
    spans.sort_by_key(|c| c.1);
    for (s, k, mn, mx) in spans {
        let r = *s..*s + *k;
        let gaps = gap * (*k - 1) as f32;
        if r.clone().any(|i| fr[i] > 0.0) && avail.is_some() { continue; }
        let flexible: Vec<usize> = r.clone().filter(|i| !matches!(t[*i], Track::Len(_))).collect();
        if flexible.is_empty() { continue; }
        let lack = mn - gaps - base[r.clone()].iter().sum::<f32>();
        if lack > 0.0 { for i in &flexible { base[*i] += lack / flexible.len() as f32; } }
        let lack = mx - gaps - limit[r].iter().sum::<f32>();
        if lack > 0.0 { for i in &flexible { limit[*i] += lack / flexible.len() as f32; } }
    }
    for i in 0..n { limit[i] = limit[i].max(base[i]); }
    let gaps = gap * n.saturating_sub(1) as f32;
    let Some(avail) = avail else {
        // Without a definite size, flexible tracks share the largest per-fr contribution.
        let unit = (0..n).filter(|i| fr[*i] > 0.0).map(|i| limit[i].max(items.iter().filter(|c| c.0 == i && c.1 == 1).map(|c| c.3).fold(0.0, f32::max)) / fr[i].max(1.0)).fold(0.0, f32::max);
        return (0..n).map(|i| if fr[i] > 0.0 { limit[i].max(unit * fr[i]) } else { limit[i] }).collect();
    };
    let mut free = avail - gaps - base.iter().sum::<f32>();
    // Grow tracks evenly up to their limits.
    for _ in 0..n {
        let room: Vec<usize> = (0..n).filter(|i| limit[*i] > base[*i] + 0.01).collect();
        if room.is_empty() || free <= 0.01 { break; }
        let each = free / room.len() as f32;
        for i in room { let add = each.min(limit[i] - base[i]); base[i] += add; free -= add; }
    }
    if fr.iter().any(|f| *f > 0.0) {
        // Tracks whose content exceeds their share keep their size; the rest split what is left.
        let mut fixed: Vec<bool> = fr.iter().map(|f| *f == 0.0).collect();
        loop {
            let left = avail - gaps - (0..n).filter(|i| fixed[*i]).map(|i| base[i]).sum::<f32>();
            let sum: f32 = (0..n).filter(|i| !fixed[*i]).map(|i| fr[i]).sum();
            if sum <= 0.0 { break; }
            let unit = left.max(0.0) / sum.max(1.0);
            let big: Vec<usize> = (0..n).filter(|i| !fixed[*i] && base[*i] > unit * fr[*i] + 0.01).collect();
            if big.is_empty() { for i in 0..n { if !fixed[i] { base[i] = unit * fr[i]; } } break; }
            for i in big { fixed[i] = true; }
        }
    } else if stretch && free > 0.0 {
        let autos: Vec<usize> = (0..n).filter(|i| matches!(&t[*i], Track::Auto) || matches!(&t[*i], Track::MinMax(_, b) if **b == Track::Auto)).collect();
        for i in &autos { base[*i] += free / autos.len() as f32; }
    }
    base
}
