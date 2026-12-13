//! Drawing and hit-testing of the tab strip, toolbar, drop-downs and status line.
use compositor::Canvas;
use gfx::font::{measure, metrics, FontKey};
use gfx::{Color, Rect};

pub const TABS_H: f32 = 40.0;
pub const BAR_H: f32 = 46.0;
pub const TOP: f32 = TABS_H + BAR_H;
pub const ROW_H: f32 = 26.0;

const STRIP: Color = Color::hex(0x3a2c25);
const BAR: Color = Color::hex(0xfbf8f4);
const INK: Color = Color::hex(0x2b2320);
const DIM: Color = Color::hex(0x8f8178);
pub const ACCENT: Color = Color::hex(0xc2541b);
const LINE: Color = Color::hex(0xe2d8ce);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target { Tab(usize), CloseTab(usize), NewTab, Back, Forward, Reload, Bookmark, Address, Notice, Page, Option(usize), None }

/// A single-line editor for the address bar.
#[derive(Default, Clone)]
pub struct Editor { pub text: String, pub caret: usize, pub all: bool, pub focused: bool }

impl Editor {
    fn byte(&self, c: usize) -> usize { self.text.char_indices().nth(c).map_or(self.text.len(), |x| x.0) }
    fn len(&self) -> usize { self.text.chars().count() }
    pub fn focus(&mut self) { self.focused = true; self.all = true; self.caret = self.len(); }
    pub fn set(&mut self, s: String) { self.text = s; self.caret = self.len(); self.all = false; }
    pub fn insert(&mut self, s: &str) {
        if std::mem::take(&mut self.all) { self.text.clear(); self.caret = 0; }
        let clean: String = s.chars().filter(|c| !c.is_control()).collect();
        let b = self.byte(self.caret);
        self.text.insert_str(b, &clean);
        self.caret += clean.chars().count();
    }
    pub fn delete(&mut self, back: bool) {
        if std::mem::take(&mut self.all) { self.text.clear(); self.caret = 0; return; }
        if back { if self.caret == 0 { return; } self.caret -= 1; }
        let b = self.byte(self.caret);
        if b < self.text.len() { self.text.remove(b); }
    }
    pub fn move_to(&mut self, c: usize) { self.all = false; self.caret = c.min(self.len()); }
    pub fn step(&mut self, right: bool) {
        if std::mem::take(&mut self.all) { self.caret = if right { self.len() } else { 0 }; return; }
        self.caret = if right { (self.caret + 1).min(self.len()) } else { self.caret.saturating_sub(1) };
    }
}

pub struct TabInfo { pub title: String, pub loading: bool }

/// Everything the window chrome shows. Sizes are in logical pixels.
pub struct Chrome<'a> {
    pub w: f32, pub h: f32, pub scale: f32,
    pub tabs: Vec<TabInfo>, pub active: usize,
    pub address: &'a Editor, pub suggestion: Option<&'a str>,
    pub back: bool, pub forward: bool, pub bookmarked: bool, pub insecure: bool,
    pub notice: Option<&'a str>, pub status: Option<&'a str>,
    /// Open drop-down: position in window coordinates, labels and the highlighted row.
    pub popup: Option<(Rect, Vec<String>, Option<usize>)>,
    pub popup_first: usize,
    pub hover: Target,
}

fn font(bold: bool) -> FontKey { FontKey::new("system-ui", bold) }
fn icons() -> FontKey { FontKey::new("Segoe UI Symbol", false) }

fn clip_text(s: &str, f: &FontKey, size: f32, max: f32) -> String {
    if measure(f, size, s) <= max { return s.to_string(); }
    let mut out = String::new();
    let mut w = measure(f, size, "\u{2026}");
    for c in s.chars() { w += measure(f, size, c.encode_utf8(&mut [0; 4])); if w > max { break; } out.push(c); }
    out.push('\u{2026}');
    out
}

impl Chrome<'_> {
    fn tab_rect(&self, i: usize) -> Rect { let w = ((self.w - 60.0) / self.tabs.len() as f32).min(220.0); Rect::new(8.0 + i as f32 * w, 6.0, w - 4.0, TABS_H - 6.0) }
    fn new_tab(&self) -> Rect { let l = self.tab_rect(self.tabs.len() - 1); Rect::new(l.right() + 6.0, 9.0, 26.0, 26.0) }
    fn button(&self, i: usize) -> Rect { Rect::new(10.0 + i as f32 * 36.0, TABS_H + 7.0, 32.0, 32.0) }
    pub fn address_rect(&self) -> Rect { Rect::new(124.0, TABS_H + 7.0, (self.w - 136.0).max(60.0), 32.0) }
    fn star(&self) -> Rect { let a = self.address_rect(); Rect::new(a.right() - 34.0, a.y + 2.0, 30.0, 28.0) }
    fn notice_rect(&self) -> Rect { Rect::new(0.0, TOP, self.w, 36.0) }
    /// The drop-down's frame and how many rows fit in it.
    pub fn popup_rect(&self) -> Option<(Rect, usize)> {
        let (r, o, _) = self.popup.as_ref()?;
        let wide = o.iter().take(500).map(|s| measure(&font(false), 13.0, s)).fold(r.w, f32::max) + 24.0;
        let (below, above) = (self.h - r.bottom() - 6.0, r.y - TOP - 6.0);
        let up = below < (o.len() as f32 * ROW_H).min(160.0) && above > below;
        let rows = ((if up { above } else { below } / ROW_H).floor() as usize).clamp(1, o.len().max(1));
        let h = rows as f32 * ROW_H + 8.0;
        Some((Rect::new(r.x.min(self.w - wide).max(0.0), if up { r.y - h } else { r.bottom() }, wide, h), rows))
    }

    pub fn target(&self, x: f32, y: f32) -> Target {
        if let Some((r, rows)) = self.popup_rect() { if r.contains(x, y) { return Target::Option(self.popup_first + (((y - r.y - 4.0) / ROW_H).max(0.0) as usize).min(rows - 1)); } }
        if self.notice.is_some() && self.notice_rect().contains(x, y) { return Target::Notice; }
        if y >= TOP { return Target::Page; }
        for i in 0..self.tabs.len() {
            let r = self.tab_rect(i);
            if r.contains(x, y) { return if x > r.right() - 26.0 && r.w > 60.0 { Target::CloseTab(i) } else { Target::Tab(i) }; }
        }
        if self.new_tab().contains(x, y) { return Target::NewTab; }
        for (i, t) in [Target::Back, Target::Forward, Target::Reload].into_iter().enumerate() { if self.button(i).contains(x, y) { return t; } }
        if self.star().contains(x, y) { return Target::Bookmark; }
        if self.address_rect().contains(x, y) { return Target::Address; }
        Target::None
    }
    /// Caret position for a click inside the address bar.
    pub fn caret_at(&self, x: f32) -> usize {
        let mut w = self.text_x();
        for (i, c) in self.address.text.chars().enumerate() { let cw = measure(&font(false), 14.0, c.encode_utf8(&mut [0; 4])); if x < w + cw / 2.0 { return i; } w += cw; }
        self.address.text.chars().count()
    }
    fn text_x(&self) -> f32 {
        let a = self.address_rect();
        let pre: String = self.address.text.chars().take(self.address.caret).collect();
        let over = if self.address.focused { (measure(&font(false), 14.0, &pre) - (a.w - 60.0)).max(0.0) } else { 0.0 };
        a.x + 14.0 - over
    }

    fn fill(&self, c: &mut Canvas, r: Rect, col: Color, radius: f32) { let s = self.scale; c.fill(Rect::new(r.x * s, r.y * s, r.w * s, r.h * s), col, [radius * s; 4]); }
    /// Draws text vertically centred on `cy`.
    fn text(&self, c: &mut Canvas, f: &FontKey, size: f32, t: &str, x: f32, cy: f32, col: Color) {
        let m = metrics(f, size);
        c.text(f, size * self.scale, t, x * self.scale, (cy + (m.ascent - m.descent) / 2.0) * self.scale, col, 0.0);
    }
    fn icon(&self, c: &mut Canvas, r: Rect, g: &str, size: f32, col: Color, hover: bool) {
        if hover { self.fill(c, r, Color::hex(0xf0e6dd), 8.0); }
        let f = icons();
        self.text(c, &f, size, g, r.x + (r.w - measure(&f, size, g)) / 2.0, r.y + r.h / 2.0, col);
    }

    pub fn draw(&self, c: &mut Canvas) {
        let f = font(false);
        self.fill(c, Rect::new(0.0, 0.0, self.w, TABS_H), STRIP, 0.0);
        for (i, t) in self.tabs.iter().enumerate() {
            let r = self.tab_rect(i);
            let on = i == self.active;
            let hover = matches!(self.hover, Target::Tab(k) | Target::CloseTab(k) if k == i);
            if on {
                let s = self.scale;
                c.fill(Rect::new(r.x * s, r.y * s, r.w * s, r.h * s), BAR, [9.0 * s, 9.0 * s, 0.0, 0.0]);
            } else if hover { self.fill(c, r.inset(2.0), Color::hex(0x55423a), 7.0); }
            let ink = if on { INK } else { Color::hex(0xd8c9bf) };
            let mut x = r.x + 12.0;
            if t.loading { self.fill(c, Rect::new(x, r.y + r.h / 2.0 - 4.0, 8.0, 8.0), ACCENT, 4.0); x += 14.0; }
            let close = r.w > 60.0;
            let max = r.right() - x - if close { 28.0 } else { 6.0 };
            if max > 8.0 { self.text(c, &f, 13.0, &clip_text(&t.title, &f, 13.0, max), x, r.y + r.h / 2.0, ink); }
            if close {
                let b = Rect::new(r.right() - 25.0, r.y + r.h / 2.0 - 9.0, 18.0, 18.0);
                if self.hover == Target::CloseTab(i) { self.fill(c, b, if on { Color::hex(0xeaded3) } else { Color::hex(0x6d574c) }, 9.0); }
                let g = "\u{2715}";
                self.text(c, &icons(), 10.0, g, b.x + (b.w - measure(&icons(), 10.0, g)) / 2.0, b.y + 9.0, ink);
            }
        }
        let n = self.new_tab();
        if self.hover == Target::NewTab { self.fill(c, n, Color::hex(0x55423a), 8.0); }
        self.text(c, &f, 19.0, "+", n.x + (n.w - measure(&f, 19.0, "+")) / 2.0, n.y + 12.0, Color::hex(0xd8c9bf));

        self.fill(c, Rect::new(0.0, TABS_H, self.w, BAR_H), BAR, 0.0);
        self.fill(c, Rect::new(0.0, TOP - 1.0, self.w, 1.0), LINE, 0.0);
        let loading = self.tabs[self.active].loading;
        for (i, (g, on, t)) in [("\u{2190}", self.back, Target::Back), ("\u{2192}", self.forward, Target::Forward), (if loading { "\u{2715}" } else { "\u{21bb}" }, true, Target::Reload)].into_iter().enumerate() {
            self.icon(c, self.button(i), g, if loading && i == 2 { 13.0 } else { 17.0 }, if on { INK } else { Color::hex(0xcfc4ba) }, on && self.hover == t);
        }

        let a = self.address_rect();
        self.fill(c, a, if self.address.focused { ACCENT } else { LINE }, 10.0);
        self.fill(c, a.inset(if self.address.focused { 2.0 } else { 1.0 }), Color::WHITE, 9.0);
        let s = self.scale;
        let cy = a.y + a.h / 2.0;
        c.push_clip(Rect::new((a.x + 10.0) * s, a.y * s, (a.w - 48.0) * s, a.h * s), [0.0; 4]);
        let x = self.text_x();
        let t = &self.address.text;
        if t.is_empty() { self.text(c, &f, 14.0, "Search or enter an address", x, cy, DIM); }
        else {
            let w = measure(&f, 14.0, t);
            if self.address.focused && self.address.all { self.fill(c, Rect::new(x - 1.0, cy - 10.0, w + 2.0, 20.0), Color::hex(0xf6d3bf), 2.0); }
            // Insecure addresses show their scheme in the warning colour.
            let split = if self.insecure && !self.address.focused { t.find("://").map_or(0, |i| i + 3) } else { 0 };
            self.text(c, &f, 14.0, &t[..split], x, cy, Color::hex(0xb3261e));
            self.text(c, &f, 14.0, &t[split..], x + measure(&f, 14.0, &t[..split]), cy, INK);
            if let Some(g) = self.suggestion.and_then(|g| g.strip_prefix(t.as_str())) { self.text(c, &f, 14.0, g, x + w, cy, DIM); }
        }
        if self.address.focused && !self.address.all {
            let pre: String = t.chars().take(self.address.caret).collect();
            self.fill(c, Rect::new(x + measure(&f, 14.0, &pre), cy - 9.0, 1.5, 18.0), INK, 0.0);
        }
        c.pop_clip();
        self.icon(c, self.star(), if self.bookmarked { "\u{2605}" } else { "\u{2606}" }, 17.0, if self.bookmarked { ACCENT } else { DIM }, self.hover == Target::Bookmark);

        if let Some(n) = self.notice {
            let r = self.notice_rect();
            self.fill(c, r, Color::hex(0xfce9dd), 0.0);
            self.text(c, &f, 13.0, &clip_text(n, &f, 13.0, self.w - 110.0), 16.0, r.y + 18.0, INK);
            self.text(c, &font(true), 13.0, "Dismiss", self.w - 68.0, r.y + 18.0, ACCENT);
        }
        if let Some(st) = self.status {
            let t = clip_text(st, &f, 12.0, self.w * 0.6);
            let w = measure(&f, 12.0, &t) + 18.0;
            self.fill(c, Rect::new(6.0, self.h - 30.0, w, 24.0), Color::rgba(58, 44, 37, 235), 6.0);
            self.text(c, &f, 12.0, &t, 15.0, self.h - 18.0, Color::WHITE);
        }
        if let (Some((r, rows)), Some((_, opts, sel))) = (self.popup_rect(), &self.popup) {
            self.fill(c, r.inset(-1.0), Color::hex(0xcbbfb4), 7.0);
            self.fill(c, r, Color::WHITE, 6.0);
            for (k, o) in opts.iter().enumerate().skip(self.popup_first).take(rows) {
                let y = r.y + 4.0 + (k - self.popup_first) as f32 * ROW_H;
                let on = *sel == Some(k) || self.hover == Target::Option(k);
                if on { self.fill(c, Rect::new(r.x + 4.0, y, r.w - 8.0, ROW_H), if *sel == Some(k) { ACCENT } else { Color::hex(0xf6e7dc) }, 4.0); }
                self.text(c, &f, 13.0, &clip_text(o, &f, 13.0, r.w - 20.0), r.x + 12.0, y + ROW_H / 2.0, if *sel == Some(k) { Color::WHITE } else { INK });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test] fn editing() {
        let mut e = Editor::default();
        e.insert("h\u{e9}llo\n");
        e.step(false);
        e.delete(true);
        assert_eq!((e.text.as_str(), e.caret), ("h\u{e9}lo", 3));
        e.focus();
        e.insert("x");
        assert_eq!(e.text, "x");
        e.step(true);
        e.delete(false);
        assert_eq!(e.text, "x");
    }
    #[test] fn targets() {
        let e = Editor::default();
        let mut c = Chrome { w: 800.0, h: 600.0, scale: 1.0, tabs: vec![TabInfo { title: "a".into(), loading: false }, TabInfo { title: "b".into(), loading: false }], active: 0, address: &e, suggestion: None, back: false, forward: false, bookmarked: false, insecure: false, notice: None, status: None, popup: None, popup_first: 0, hover: Target::None };
        assert_eq!((c.target(20.0, 20.0), c.target(215.0, 20.0), c.target(250.0, 20.0)), (Target::Tab(0), Target::CloseTab(0), Target::Tab(1)));
        assert_eq!((c.target(20.0, 60.0), c.target(300.0, 60.0), c.target(300.0, 300.0)), (Target::Back, Target::Address, Target::Page));
        c.popup = Some((Rect::new(100.0, 100.0, 80.0, 20.0), vec!["x".into(), "y".into()], None));
        assert_eq!(c.target(110.0, 155.0), Target::Option(1));
        c.draw(&mut Canvas::new(800, 600));
    }
}
