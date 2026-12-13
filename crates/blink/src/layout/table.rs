//! Table layout with automatic column widths, colspan and rowspan.
use super::{Kind, LBox, Space};
use crate::css::values::Len;
use crate::style::VAlign;

struct Cell { row: usize, idx: usize, col: usize, cols: usize, rows: usize }

impl LBox {
    fn spacing(&self) -> (f32, f32) { if self.style.i.border_collapse { (0.0, 0.0) } else { self.style.i.border_spacing } }

    /// Assigns grid columns to cells; `row` indexes `children`.
    fn table_cells(&self) -> (Vec<Cell>, usize) {
        let mut out = vec![];
        let mut busy: Vec<usize> = vec![]; // rows each column is still covered by a rowspan
        let mut ncols = if let Kind::Table { cols } = &self.kind { cols.len() } else { 0 };
        for (ri, r) in self.children.iter().enumerate() {
            if r.kind != Kind::Row { continue; }
            let mut col = 0;
            let mut next = busy.iter().map(|b| b.saturating_sub(1)).collect::<Vec<_>>();
            for (ci, c) in r.children.iter().enumerate() {
                let Kind::Cell { colspan, rowspan } = c.kind else { continue };
                while busy.get(col).copied().unwrap_or(0) > 0 { col += 1; }
                if next.len() < col + colspan { next.resize(col + colspan, 0); }
                for n in &mut next[col..col + colspan] { *n = rowspan - 1; }
                out.push(Cell { row: ri, idx: ci, col, cols: colspan, rows: rowspan });
                col += colspan;
                ncols = ncols.max(col);
            }
            busy = next;
        }
        (out, ncols)
    }

    /// Per-column (min, max, fixed px, percentage).
    fn columns(&self, cells: &[Cell], n: usize) -> Vec<(f32, f32, bool, f32)> {
        let mut c = vec![(0.0f32, 0.0f32, false, 0.0f32); n];
        if let Kind::Table { cols } = &self.kind {
            for (i, w) in cols.iter().enumerate() { match w { Len::Lin(p, 0.0) if *p > 0.0 => c[i] = (0.0, *p, true, 0.0), Len::Lin(_, p) if *p > 0.0 => c[i].3 = *p, _ => {} } }
        }
        let gap = self.spacing().0;
        let mut order: Vec<&Cell> = cells.iter().collect();
        order.sort_by_key(|c| c.cols);
        for cell in order {
            let b = &self.children[cell.row].children[cell.idx];
            let st = &b.style;
            let extra = st.border(1) + st.border(3) + st.padding[1].or_zero(0.0) + st.padding[3].or_zero(0.0);
            let (min, max) = b.content_sizes();
            let (min, mut max) = (min + extra, max + extra);
            let mut fixed = false;
            let mut pct = 0.0;
            match &st.width {
                Len::Lin(p, 0.0) if *p > 0.0 => { max = (if st.border_box { *p } else { p + extra }).max(min); fixed = true; }
                Len::Lin(_, p) if *p > 0.0 => pct = *p,
                _ => {}
            }
            if cell.cols == 1 {
                let e = &mut c[cell.col];
                e.0 = e.0.max(min);
                e.1 = if fixed && !e.2 { max.max(e.0) } else if e.2 && !fixed { e.1.max(min) } else { e.1.max(max) };
                e.2 |= fixed;
                e.3 = e.3.max(pct);
                continue;
            }
            let span = &mut c[cell.col..cell.col + cell.cols];
            let gaps = gap * (cell.cols - 1) as f32;
            // Spread what the columns lack, preferring columns without a fixed width.
            for (need, min_side) in [(min - gaps, true), (max - gaps, false)] {
                let have: f32 = span.iter().map(|e| if min_side { e.0 } else { e.1 }).sum();
                let lack = need - have;
                if lack <= 0.0 { continue; }
                let any_free = span.iter().any(|e| !e.2);
                let targets: Vec<usize> = (0..span.len()).filter(|i| !any_free || !span[*i].2).collect();
                let weight: f32 = targets.iter().map(|i| span[*i].1).sum();
                for i in &targets {
                    let add = if weight > 0.0 { lack * span[*i].1 / weight } else { lack / targets.len() as f32 };
                    if min_side { span[*i].0 += add; } else { span[*i].1 += add; }
                }
            }
            let have: f32 = span.iter().map(|e| e.3).sum();
            let open = span.iter().filter(|e| e.3 == 0.0).count();
            if pct > have && open > 0 { for e in span.iter_mut().filter(|e| e.3 == 0.0) { e.3 = (pct - have) / open as f32; } }
        }
        for e in &mut c { e.1 = e.1.max(e.0); }
        c
    }

    pub(super) fn table_sizes(&self) -> (f32, f32) {
        let (cells, n) = self.table_cells();
        let cols = self.columns(&cells, n);
        let gaps = self.spacing().0 * (n + 1) as f32;
        let min = cols.iter().map(|c| c.0).sum::<f32>() + gaps;
        let mut max = cols.iter().map(|c| c.1).sum::<f32>() + gaps;
        // A percentage column implies a table wide enough to honour it.
        for c in &cols { if c.3 > 0.01 { max = max.max((c.1 / c.3).min(10_000.0)); } }
        let cap = self.children.iter().filter(|c| c.kind != Kind::Row).map(|c| c.outer_sizes().0).fold(0.0, f32::max);
        (min.max(cap), max.max(cap))
    }

    /// Returns the content height.
    pub(super) fn layout_table(&mut self, cw: f32) -> f32 {
        let (cells, n) = self.table_cells();
        let cols = self.columns(&cells, n);
        let (gx, gy) = self.spacing();
        let avail = (cw - gx * (n + 1) as f32).max(0.0);
        let widths = distribute_columns(&cols, avail);
        let (cx, cy) = (self.content_x(), self.content_y());
        let collapse = self.style.i.border_collapse;
        let nrows = self.children.len();
        let mut heights = vec![0.0f32; nrows];
        let col_x = |c: usize| gx + widths[..c].iter().sum::<f32>() + gx * c as f32;

        let mut y = 0.0;
        for c in self.children.iter_mut().filter(|c| c.kind != Kind::Row) {
            c.layout(Space { cb_w: cw, ..Default::default() }, None);
            c.x = cx + c.mar[3];
            c.y = cy + y + c.mar[0];
            y += c.outer_h();
        }
        y += if cells.is_empty() { 0.0 } else { gy };

        for cell in &cells {
            let w = widths[cell.col..cell.col + cell.cols].iter().sum::<f32>() + gx * (cell.cols - 1) as f32;
            let b = &mut self.children[cell.row].children[cell.idx];
            if collapse {
                // Adjacent cells share one border: keep only the right and bottom of each.
                let (st, none) = (&b.style, crate::style::BorderStyle::None);
                let left = cell.col > 0 && st.border_style[3] != none;
                let top = cell.row > 0 && st.border_style[0] != none && st.border_style[2] != none;
                if left || top {
                    let s = std::rc::Rc::make_mut(&mut b.style);
                    if left { s.border_style[3] = none; }
                    if top { s.border_style[0] = none; }
                }
            }
            b.layout(Space { cb_w: w, force_w: Some(w), ..Default::default() }, None);
            if cell.rows == 1 { heights[cell.row] = heights[cell.row].max(b.h); }
        }
        for (i, r) in self.children.iter().enumerate() { if r.kind == Kind::Row { if let Some(h) = r.style.height.px_only() { heights[i] = heights[i].max(h); } } }
        for cell in cells.iter().filter(|c| c.rows > 1) {
            let rows: Vec<usize> = (cell.row..nrows).filter(|r| self.children[*r].kind == Kind::Row).take(cell.rows).collect();
            let have = rows.iter().map(|r| heights[*r]).sum::<f32>() + gy * (rows.len() - 1) as f32;
            let lack = self.children[cell.row].children[cell.idx].h - have;
            if lack > 0.0 { heights[*rows.last().unwrap()] += lack; }
        }
        // A specified table height stretches the rows.
        if let Some(h) = self.style.height.px_only() {
            let rows = self.children.iter().filter(|c| c.kind == Kind::Row).count();
            let have = y + heights.iter().sum::<f32>() + gy * rows as f32 + self.v_extra();
            if rows > 0 && h > have { for (i, c) in self.children.iter().enumerate() { if c.kind == Kind::Row { heights[i] += (h - have) / rows as f32; } } }
        }
        let mut tops = vec![0.0f32; nrows];
        for (i, r) in self.children.iter_mut().enumerate() {
            if r.kind != Kind::Row { continue; }
            tops[i] = y;
            r.x = cx + gx;
            r.y = cy + y;
            r.w = (cw - 2.0 * gx).max(0.0);
            r.h = heights[i];
            y += heights[i] + gy;
        }
        for cell in &cells {
            let rows: Vec<usize> = (cell.row..nrows).filter(|r| self.children[*r].kind == Kind::Row).take(cell.rows).collect();
            let h = rows.iter().map(|r| heights[*r]).sum::<f32>() + gy * (rows.len() - 1) as f32;
            let b = &mut self.children[cell.row].children[cell.idx];
            let free = h - b.h;
            b.h = h;
            b.x = col_x(cell.col) - gx;
            b.y = 0.0;
            let shift = match b.style.valign { VAlign::Middle => free / 2.0, VAlign::Bottom => free, _ => 0.0 };
            b.cell_shift = shift.max(0.0);
            b.shift_content(shift.max(0.0));
        }
        y
    }
}

/// Splits `avail` among columns: percentages first, then fixed, then automatic ones by content.
fn distribute_columns(c: &[(f32, f32, bool, f32)], avail: f32) -> Vec<f32> {
    let mut w: Vec<f32> = c.iter().map(|c| c.0).collect();
    let min: f32 = w.iter().sum();
    let mut free = avail - min;
    if free <= 0.0 { return w; }
    // Each step raises a group of columns towards its target, limited by the remaining space.
    let mut raise = |w: &mut Vec<f32>, target: &dyn Fn(usize) -> Option<f32>| {
        let want: Vec<(usize, f32)> = (0..c.len()).filter_map(|i| target(i).map(|t| (i, (t - w[i]).max(0.0)))).collect();
        let sum: f32 = want.iter().map(|x| x.1).sum();
        if sum <= 0.0 || free <= 0.0 { return; }
        let k = (free / sum).min(1.0);
        for (i, d) in want { w[i] += d * k; }
        free -= sum * k;
    };
    raise(&mut w, &|i| (c[i].3 > 0.0).then(|| c[i].3 * avail));
    raise(&mut w, &|i| (c[i].3 == 0.0 && c[i].2).then_some(c[i].1));
    raise(&mut w, &|i| (c[i].3 == 0.0 && !c[i].2).then_some(c[i].1));
    if free > 0.01 {
        // Leftover space goes to automatic columns, or to all columns when there are none.
        let auto: Vec<usize> = (0..c.len()).filter(|i| c[*i].3 == 0.0 && !c[*i].2).collect();
        let t = if auto.is_empty() { (0..c.len()).collect() } else { auto };
        let sum: f32 = t.iter().map(|i| c[*i].1).sum();
        for i in &t { w[*i] += if sum > 0.0 { free * c[*i].1 / sum } else { free / t.len() as f32 }; }
    }
    w
}
