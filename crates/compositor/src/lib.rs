//! The compositor: turns display lists into pixels on the CPU.
use blink::paint::{Item, Radii};
use blink::style::{BorderStyle, Gradient};
use gfx::font::{self, FontKey};
use gfx::image::Bitmap;
use gfx::picture::Picture;
use std::sync::Arc;
use gfx::{Color, Rect};

/// An opaque 0x00RRGGBB pixel buffer, the format the window expects.
pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u32>,
    clips: Vec<(Rect, Radii)>,
    opacity: Vec<f32>,
    /// Pictures that had no suitable decoded copy, and the size each is needed at.
    pub missing: Vec<(Arc<Picture>, u32, u32)>,
}

/// Signed coverage of a pixel centre by a rounded rectangle, 0..1.
fn coverage(r: &Rect, rad: &Radii, x: f32, y: f32) -> f32 {
    let cx = (x + 0.5 - r.x).min(1.0).min(r.right() - x + 0.5).clamp(0.0, 1.0);
    let cy = (y + 0.5 - r.y).min(1.0).min(r.bottom() - y + 0.5).clamp(0.0, 1.0);
    let left = x < r.x + r.w / 2.0;
    let top = y < r.y + r.h / 2.0;
    let k = match (top, left) { (true, true) => rad[0], (true, false) => rad[1], (false, false) => rad[2], _ => rad[3] };
    if k > 0.0 {
        let dx = if left { r.x + k - x } else { x - (r.right() - k) };
        let dy = if top { r.y + k - y } else { y - (r.bottom() - k) };
        if dx > 0.0 && dy > 0.0 { return (k - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0); }
    }
    cx * cy
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Self { Canvas { w, h, px: vec![0xffffff; w * h], clips: vec![], opacity: vec![], missing: vec![] } }
    pub fn clear(&mut self, c: Color) { self.px.fill((c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32); }

    fn bounds(&self) -> Rect { self.clips.iter().fold(Rect::new(0.0, 0.0, self.w as f32, self.h as f32), |r, c| r.intersect(&c.0)) }
    fn alpha(&self) -> f32 { self.opacity.iter().product() }

    fn blend(&mut self, i: usize, c: Color, a: f32) {
        let a = (c.a as f32 * a + 0.5) as u32;
        if a == 0 { return; }
        if a >= 255 { self.px[i] = (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32; return; }
        let d = self.px[i];
        let m = |s: u8, d: u32| { let v = s as u32 * a + (d & 255) * (255 - a) + 127; (v + (v >> 8) + 1) >> 8 };
        self.px[i] = m(c.r, d >> 16).min(255) << 16 | m(c.g, d >> 8).min(255) << 8 | m(c.b, d).min(255);
    }

    /// Calls `f` for each visible pixel of `r` with its clip coverage.
    fn each(&mut self, r: Rect, mut f: impl FnMut(&mut Self, usize, f32, f32, f32)) {
        let b = self.bounds();
        let v = r.intersect(&b);
        if v.is_empty() { return; }
        let round: Vec<(Rect, Radii)> = self.clips.iter().filter(|c| c.1.iter().any(|r| *r > 0.0)).copied().collect();
        let (x0, x1) = (v.x.floor().max(0.0) as usize, (v.right().ceil() as usize).min(self.w));
        let (y0, y1) = (v.y.floor().max(0.0) as usize, (v.bottom().ceil() as usize).min(self.h));
        // Partially covered clip edges round to whole pixels.
        let (bx0, bx1, by0, by1) = (b.x.round(), b.right().round(), b.y.round(), b.bottom().round());
        for y in y0..y1 {
            let fy = y as f32 + 0.5;
            if fy < by0 || fy > by1 { continue; }
            for x in x0..x1 {
                let fx = x as f32 + 0.5;
                if fx < bx0 || fx > bx1 { continue; }
                let k = round.iter().fold(1.0f32, |k, c| k * coverage(&c.0, &c.1, fx, fy));
                if k > 0.0 { f(self, y * self.w + x, fx, fy, k); }
            }
        }
    }

    pub fn fill(&mut self, r: Rect, c: Color, rad: Radii) {
        let a = self.alpha();
        if c.a == 0 || a <= 0.0 { return; }
        let plain = rad.iter().all(|r| *r <= 0.0);
        // Snap square boxes to pixels so that neighbours meet without seams.
        let r = if plain { let (x, y) = (r.x.round(), r.y.round()); Rect::new(x, y, if r.w > 0.0 { (r.right().round() - x).max(1.0) } else { 0.0 }, if r.h > 0.0 { (r.bottom().round() - y).max(1.0) } else { 0.0 }) } else { r };
        if plain && !self.clips.iter().any(|c| c.1.iter().any(|r| *r > 0.0)) {
            let v = r.intersect(&self.bounds());
            if v.is_empty() { return; }
            let (x0, x1) = (v.x.round() as usize, (v.right().round() as usize).min(self.w));
            let (y0, y1) = (v.y.round() as usize, (v.bottom().round() as usize).min(self.h));
            let solid = c.a == 255 && a >= 1.0;
            let v = (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32;
            for y in y0..y1 {
                let row = y * self.w;
                if solid { if x1 > x0 { self.px[row + x0..row + x1].fill(v); } } else { for x in x0..x1 { self.blend(row + x, c, a); } }
            }
            return;
        }
        self.each(r, |s, i, x, y, k| { let cov = if plain { 1.0 } else { coverage(&r, &rad, x, y) }; s.blend(i, c, k * a * cov); });
    }

    fn border(&mut self, r: Rect, w: &[f32; 4], col: &[Color; 4], st: &[BorderStyle; 4], rad: &Radii) {
        let shade = |i: usize| match st[i] {
            BorderStyle::Inset if i == 0 || i == 3 => col[i].lerp(Color { a: col[i].a, ..Color::BLACK }, 0.35),
            BorderStyle::Outset if i == 1 || i == 2 => col[i].lerp(Color { a: col[i].a, ..Color::BLACK }, 0.35),
            _ => col[i],
        };
        let rounded = rad.iter().any(|r| *r > 0.0);
        if !rounded {
            let r = Rect::new(r.x.round(), r.y.round(), r.right().round() - r.x.round(), r.bottom().round() - r.y.round());
            let w = w.map(|w| if w > 0.0 { w.round().max(1.0) } else { 0.0 });
            let mitred = (0..4).any(|i| w[i] > 1.0 && w[(i + 1) % 4] > 1.0 && shade(i) != shade((i + 1) % 4));
            if !mitred {
                for i in 0..4 {
                    if w[i] <= 0.0 { continue; }
                    let side = match i { 0 => Rect::new(r.x, r.y, r.w, w[0]), 1 => Rect::new(r.right() - w[1], r.y + w[0], w[1], r.h - w[0] - w[2]), 2 => Rect::new(r.x, r.bottom() - w[2], r.w, w[2]), _ => Rect::new(r.x, r.y + w[0], w[3], r.h - w[0] - w[2]) };
                    self.side(side, i % 2 == 0, w[i], shade(i), st[i]);
                }
                return;
            }
            // Differently coloured sides meet along a diagonal.
            let a = self.alpha();
            let inner = Rect::new(r.x + w[3], r.y + w[0], (r.w - w[1] - w[3]).max(0.0), (r.h - w[0] - w[2]).max(0.0));
            self.each(r, |s, i, x, y, k| {
                if inner.contains(x, y) { return; }
                let d = [(y - r.y) / w[0].max(0.01), (r.right() - x) / w[1].max(0.01), (r.bottom() - y) / w[2].max(0.01), (x - r.x) / w[3].max(0.01)];
                let side = (0..4).filter(|i| w[*i] > 0.0).min_by(|a, b| d[*a].total_cmp(&d[*b])).unwrap_or(0);
                s.blend(i, shade(side), k * a);
            });
            return;
        }
        let inner = Rect::new(r.x + w[3], r.y + w[0], (r.w - w[1] - w[3]).max(0.0), (r.h - w[0] - w[2]).max(0.0));
        let ir = [(rad[0] - w[0].max(w[3])).max(0.0), (rad[1] - w[0].max(w[1])).max(0.0), (rad[2] - w[2].max(w[1])).max(0.0), (rad[3] - w[2].max(w[3])).max(0.0)];
        let a = self.alpha();
        self.each(r, |s, i, x, y, k| {
            let c = coverage(&r, rad, x, y) * (1.0 - if inner.is_empty() { 0.0 } else { coverage(&inner, &ir, x, y) });
            if c <= 0.0 { return; }
            let d = [(y - r.y) / w[0].max(0.01), (r.right() - x) / w[1].max(0.01), (r.bottom() - y) / w[2].max(0.01), (x - r.x) / w[3].max(0.01)];
            let side = (0..4).filter(|i| w[*i] > 0.0).min_by(|a, b| d[*a].total_cmp(&d[*b])).unwrap_or(0);
            s.blend(i, shade(side), c * k * a);
        });
    }

    fn side(&mut self, r: Rect, horizontal: bool, w: f32, c: Color, st: BorderStyle) {
        let (len, on, off) = (if horizontal { r.w } else { r.h }, if st == BorderStyle::Dashed { w * 3.0 } else { w }, if st == BorderStyle::Dashed { w * 2.0 } else { w });
        match st {
            BorderStyle::Dashed | BorderStyle::Dotted => {
                let mut p = 0.0;
                while p < len {
                    let l = on.min(len - p);
                    self.fill(if horizontal { Rect::new(r.x + p, r.y, l, w) } else { Rect::new(r.x, r.y + p, w, l) }, c, [0.0; 4]);
                    p += on + off;
                }
            }
            BorderStyle::Double if w >= 3.0 => {
                let t = (w / 3.0).round();
                for d in [0.0, w - t] { self.fill(if horizontal { Rect::new(r.x, r.y + d, r.w, t) } else { Rect::new(r.x + d, r.y, t, r.h) }, c, [0.0; 4]); }
            }
            _ => self.fill(r, c, [0.0; 4]),
        }
    }

    fn shadow(&mut self, r: Rect, c: Color, blur: f32, rad: &Radii, hole: (Rect, Radii)) {
        let a = self.alpha();
        let open = |x: f32, y: f32| 1.0 - coverage(&hole.0, &hole.1, x, y);
        if blur <= 0.5 { self.each(r, |s, i, x, y, k| s.blend(i, c, k * a * coverage(&r, rad, x, y) * open(x, y))); return; }
        let k = rad.iter().copied().fold(0.0, f32::max).max(blur * 0.5).min(r.w.min(r.h) / 2.0).max(0.0);
        // Approximates a Gaussian by easing on the distance to the rounded rectangle.
        self.each(r.inset(-blur), |s, i, x, y, clip| {
            let dx = (r.x + k - x).max(x - (r.right() - k)).max(0.0);
            let dy = (r.y + k - y).max(y - (r.bottom() - k)).max(0.0);
            let inside = (r.x - x).max(x - r.right()).max(r.y - y).max(y - r.bottom());
            let d = if dx > 0.0 || dy > 0.0 { (dx * dx + dy * dy).sqrt() - k } else { inside };
            let t = (0.5 - d / (2.0 * blur)).clamp(0.0, 1.0);
            s.blend(i, c, t * t * (3.0 - 2.0 * t) * clip * a * open(x, y));
        });
    }

    fn gradient(&mut self, r: Rect, clip: Rect, g: &Gradient, rad: &Radii, scale: f32) {
        let a = self.alpha();
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let (dir, len) = if g.radial { ((0.0, 0.0), ((r.w / 2.0).powi(2) + (r.h / 2.0).powi(2)).sqrt()) } else {
            let (x, y) = match g.corner {
                // "to top right" style corners run perpendicular to the other diagonal.
                Some((x, y)) => { let (a, b) = (x * r.h, y * r.w); let l = (a * a + b * b).sqrt().max(0.001); (a / l, b / l) }
                None => { let t = g.angle.to_radians(); (t.sin(), -t.cos()) }
            };
            ((x, y), (r.w * x).abs() + (r.h * y).abs())
        };
        if len <= 0.0 { return; }
        let n = g.stops.len();
        let mut pos: Vec<Option<f32>> = g.stops.iter().map(|s| s.1.as_ref().and_then(|l| l.resolve(len / scale)).map(|p| p * scale / len)).collect();
        pos[0].get_or_insert(0.0);
        pos[n - 1].get_or_insert(1.0);
        let mut i = 0;
        while i < n {
            if pos[i].is_none() {
                let j = (i..n).find(|j| pos[*j].is_some()).unwrap();
                let (p, q) = (pos[i - 1].unwrap(), pos[j].unwrap());
                for (k, slot) in pos.iter_mut().enumerate().take(j).skip(i) { *slot = Some(p + (q - p) * (k + 1 - i) as f32 / (j + 1 - i) as f32); }
                i = j;
            }
            i += 1;
        }
        let mut stops: Vec<(f32, Color)> = pos.iter().zip(&g.stops).map(|(p, s)| (p.unwrap(), s.0)).collect();
        for i in 1..n { stops[i].0 = stops[i].0.max(stops[i - 1].0); }
        let (lo, hi) = (stops[0].0, stops[n - 1].0);
        self.each(clip, |s, i, x, y, k| {
            let mut t = if g.radial { let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt(); d / len } else { ((x - cx) * dir.0 + (y - cy) * dir.1) / len + 0.5 };
            if g.repeating && hi > lo { t = lo + (t - lo).rem_euclid(hi - lo); }
            let j = stops.partition_point(|s| s.0 <= t);
            let c = if j == 0 { stops[0].1 } else if j == n { stops[n - 1].1 } else { let (p, q) = (stops[j - 1], stops[j]); p.1.lerp(q.1, (t - p.0) / (q.0 - p.0).max(1e-6)) };
            s.blend(i, c, k * a * coverage(&clip, rad, x, y));
        });
    }

    fn image(&mut self, r: Rect, clip: Rect, img: &Bitmap, rad: &Radii, repeat: (bool, bool), tint: Option<Color>) {
        if r.w <= 0.0 || r.h <= 0.0 || img.width == 0 || img.height == 0 { return; }
        let a = self.alpha();
        let (iw, ih) = (img.width as i32, img.height as i32);
        let (sx, sy) = (iw as f32 / r.w, ih as f32 / r.h);
        let get = |x: i32, y: i32| -> [f32; 4] {
            let i = ((y.clamp(0, ih - 1) * iw + x.clamp(0, iw - 1)) * 4) as usize;
            let a = img.data[i + 3] as f32;
            [img.data[i] as f32 * a, img.data[i + 1] as f32 * a, img.data[i + 2] as f32 * a, a]
        };
        let exact = (sx - 1.0).abs() < 0.001 && (sy - 1.0).abs() < 0.001;
        // When shrinking, average a small grid of samples per pixel to avoid aliasing.
        let taps = (sx.max(sy).ceil() as i32).clamp(1, 6);
        let tile = |v: f32, size: f32, on: bool| if on { v.rem_euclid(size) } else { v };
        self.each(clip, |s, i, x, y, k| {
            let (u, v) = (tile(x - r.x, r.w, repeat.0) * sx, tile(y - r.y, r.h, repeat.1) * sy);
            let mut p = [0.0f32; 4];
            if exact { p = get(u as i32, v as i32); } else if taps > 1 {
                for ty in 0..taps { for tx in 0..taps {
                    let q = get((u + ((tx as f32 + 0.5) / taps as f32 - 0.5) * sx).floor() as i32, (v + ((ty as f32 + 0.5) / taps as f32 - 0.5) * sy).floor() as i32);
                    for c in 0..4 { p[c] += q[c]; }
                } }
                for c in &mut p { *c /= (taps * taps) as f32; }
            } else {
                let (fx, fy) = (u - 0.5, v - 0.5);
                let (x0, y0) = (fx.floor(), fy.floor());
                let (tx, ty) = (fx - x0, fy - y0);
                for (dx, dy, w) in [(0, 0, (1.0 - tx) * (1.0 - ty)), (1, 0, tx * (1.0 - ty)), (0, 1, (1.0 - tx) * ty), (1, 1, tx * ty)] { let q = get(x0 as i32 + dx, y0 as i32 + dy); for c in 0..4 { p[c] += q[c] * w; } }
            }
            if p[3] < 0.5 { return; }
            let c = Color::rgba((p[0] / p[3]).round() as u8, (p[1] / p[3]).round() as u8, (p[2] / p[3]).round() as u8, p[3].round() as u8);
            let c = tint.map_or(c, |t| t.with_opacity(p[3] / 255.0));
            s.blend(i, c, k * a * coverage(&clip, rad, x, y));
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text(&mut self, f: &FontKey, size: f32, text: &str, x: f32, baseline: f32, c: Color, spacing: f32) {
        let a = self.alpha();
        let b = self.bounds();
        let (x0, x1, y0, y1) = (b.x.round() as i32, b.right().round() as i32, b.y.round() as i32, b.bottom().round() as i32);
        let round: Vec<(Rect, Radii)> = self.clips.iter().filter(|c| c.1.iter().any(|r| *r > 0.0)).copied().collect();
        font::draw(f, size, text, x, baseline, spacing, |m, gx, gy| {
            for row in 0..m.h as i32 {
                let y = gy + row;
                if y < y0 || y >= y1 { continue; }
                for col in 0..m.w as i32 {
                    let x = gx + col;
                    let v = m.alpha[row as usize * m.w + col as usize];
                    if v == 0 || x < x0 || x >= x1 { continue; }
                    let k = round.iter().fold(1.0f32, |k, c| k * coverage(&c.0, &c.1, x as f32 + 0.5, y as f32 + 0.5));
                    self.blend(y as usize * self.w + x as usize, c, v as f32 / 255.0 * a * k);
                }
            }
        });
    }

    pub fn push_clip(&mut self, r: Rect, rad: Radii) { self.clips.push((r, rad)); }
    pub fn pop_clip(&mut self) { self.clips.pop(); }

    /// Draws a display list into `view` (device pixels), scrolled by `scroll` (CSS pixels).
    pub fn draw(&mut self, items: &[Item], view: Rect, scroll: (f32, f32), scale: f32) {
        self.push_clip(view, [0.0; 4]);
        let depth = (self.clips.len(), self.opacity.len());
        let mut fixed = false;
        for it in items {
            let (dx, dy) = if fixed { (0.0, 0.0) } else { scroll };
            let t = |r: &Rect| Rect::new((r.x - dx) * scale + view.x, (r.y - dy) * scale + view.y, r.w * scale, r.h * scale);
            let rr = |r: &Radii| r.map(|v| v * scale);
            let seen = |r: &Rect| !r.intersect(&view).is_empty();
            match it {
                Item::Fixed(f) => fixed = *f,
                Item::PushClip(r, k) => self.push_clip(t(r), rr(k)),
                Item::PopClip => if self.clips.len() > depth.0 { self.clips.pop(); },
                Item::PushOpacity(o) => self.opacity.push(*o),
                Item::PopOpacity => if self.opacity.len() > depth.1 { self.opacity.pop(); },
                Item::Rect { rect, color, radii } => { let r = t(rect); if seen(&r) { self.fill(r, *color, rr(radii)); } }
                Item::Border { rect, widths, colors, styles, radii } => { let r = t(rect); if seen(&r) { self.border(r, &widths.map(|w| w * scale), colors, styles, &rr(radii)); } }
                Item::Shadow { rect, color, blur, radii, hole } => { let r = t(rect); if seen(&r.inset(-blur * scale)) { self.shadow(r, *color, blur * scale, &rr(radii), (t(&hole.0), rr(&hole.1))); } }
                Item::Gradient { rect, clip, gradient, radii } => { let c = t(clip); if seen(&c) { self.gradient(t(rect), c, gradient, &rr(radii), scale); } }
                Item::Image { rect, clip, image, radii, repeat, tint } => { let c = t(clip); if seen(&c) {
                    let r = t(rect);
                    let (w, h) = (r.w.ceil().max(1.0) as u32, r.h.ceil().max(1.0) as u32);
                    let (bitmap, better) = image.at(w, h);
                    if better { self.missing.push((image.clone(), w, h)); }
                    if let Some(b) = bitmap { self.image(r, c, &b, &rr(radii), *repeat, *tint); }
                } }
                Item::Text { x, baseline, text, font, size, color, spacing, width } => {
                    let r = t(&Rect::new(*x, baseline - size * 1.5, *width + size, size * 2.5));
                    if seen(&r) { self.text(font, size * scale, text, (x - dx) * scale + view.x, (baseline - dy) * scale + view.y, *color, spacing * scale); }
                }
            }
        }
        self.clips.truncate(depth.0 - 1);
        self.opacity.truncate(depth.1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test] fn fills_clips_and_blends() {
        let mut c = Canvas::new(10, 10);
        c.push_clip(Rect::new(0.0, 0.0, 5.0, 10.0), [0.0; 4]);
        c.fill(Rect::new(0.0, 0.0, 10.0, 10.0), Color::rgb(255, 0, 0), [0.0; 4]);
        c.pop_clip();
        assert_eq!((c.px[4], c.px[5]), (0xff0000, 0xffffff));
        c.fill(Rect::new(5.0, 0.0, 5.0, 5.0), Color::rgba(0, 0, 0, 128), [0.0; 4]);
        assert!((c.px[5] & 255).abs_diff(127) <= 1);
    }
    #[test] fn rounded_corners_are_empty() {
        let mut c = Canvas::new(20, 20);
        c.fill(Rect::new(0.0, 0.0, 20.0, 20.0), Color::BLACK, [10.0; 4]);
        assert_eq!((c.px[0], c.px[10 * 20 + 10]), (0xffffff, 0));
        // The edge pixel at the top of the curve is almost, but not fully, covered.
        assert!(c.px[10] & 255 < 16, "{:06x}", c.px[10]);
    }
    #[test] fn text_marks_pixels() {
        let mut c = Canvas::new(60, 30);
        c.text(&FontKey::new("sans-serif", false), 20.0, "Hi", 5.0, 22.0, Color::BLACK, 0.0);
        assert!(c.px.iter().filter(|p| **p != 0xffffff).count() > 30);
    }
    #[test] fn unbalanced_lists_are_safe() {
        let mut c = Canvas::new(4, 4);
        c.draw(&[Item::PopClip, Item::PopOpacity, Item::PushClip(Rect::default(), [0.0; 4])], Rect::new(0.0, 0.0, 4.0, 4.0), (0.0, 0.0), 1.0);
        c.fill(Rect::new(0.0, 0.0, 4.0, 4.0), Color::BLACK, [0.0; 4]);
        assert_eq!(c.px[0], 0);
    }
}
