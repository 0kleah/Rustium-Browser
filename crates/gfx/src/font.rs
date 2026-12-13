//! System font lookup, per-character fallback, measuring and glyph rasterisation.
use ab_glyph::{Font as _, FontVec, GlyphId, PxScale};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FontKey { pub families: Rc<Vec<String>>, pub bold: bool, pub italic: bool }

impl FontKey {
    pub fn new(family: &str, bold: bool) -> Self {
        FontKey { families: Rc::new(vec![family.to_string()]), bold, italic: false }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Metrics { pub ascent: f32, pub descent: f32, pub line_gap: f32, pub x_height: f32 }

impl Metrics { pub fn line_height(&self) -> f32 { self.ascent + self.descent + self.line_gap } }

/// An alpha mask for one glyph; `left`/`top` are offsets from the pen position.
pub struct GlyphMask { pub left: i32, pub top: i32, pub w: usize, pub h: usize, pub alpha: Vec<u8> }

struct Face { font: FontVec, ascent: f32, descent: f32, gap: f32, x_height: f32, fake_bold: bool, fake_italic: bool }

type MaskKey = (usize, u16, u32, u8);

struct FontSystem {
    db: fontdb::Database,
    faces: Vec<Face>,
    by_id: HashMap<(fontdb::ID, bool, bool), Option<usize>>,
    by_key: HashMap<FontKey, usize>,
    fallback: HashMap<(char, bool), Option<usize>>,
    advance: HashMap<(usize, char), (u16, f32)>,
    masks: HashMap<MaskKey, Option<Rc<GlyphMask>>>,
}

const FALLBACKS: &[&str] = &[
    "Segoe UI", "Segoe UI Symbol", "Segoe UI Emoji", "Microsoft YaHei", "Yu Gothic", "Malgun Gothic", "Nirmala UI",
    "Leelawadee UI", "Ebrima", "Cambria Math", "DejaVu Sans", "Noto Sans", "Noto Sans CJK SC", "Noto Emoji", "Arial Unicode MS",
];

fn generic(name: &str) -> &'static [&'static str] {
    match name {
        "sans-serif" => &["Arial", "Liberation Sans", "Helvetica", "DejaVu Sans"],
        "serif" => &["Times New Roman", "Liberation Serif", "Times", "DejaVu Serif"],
        "monospace" | "ui-monospace" => &["Consolas", "Liberation Mono", "Menlo", "DejaVu Sans Mono"],
        "system-ui" | "ui-sans-serif" | "-apple-system" | "blinkmacsystemfont" => &["Segoe UI", "Helvetica Neue", "Noto Sans", "DejaVu Sans"],
        "cursive" => &["Comic Sans MS"],
        "fantasy" => &["Impact"],
        "helvetica" => &["Helvetica", "Arial", "Liberation Sans"],
        "times" => &["Times", "Times New Roman"],
        "courier" => &["Courier", "Courier New"],
        _ => &[],
    }
}

thread_local!(static FONTS: RefCell<FontSystem> = RefCell::new(FontSystem::new()));

impl FontSystem {
    fn new() -> Self {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        FontSystem { db, faces: vec![], by_id: HashMap::new(), by_key: HashMap::new(), fallback: HashMap::new(), advance: HashMap::new(), masks: HashMap::new() }
    }

    fn load(&mut self, name: &str, bold: bool, italic: bool) -> Option<usize> {
        let q = fontdb::Query {
            families: &[fontdb::Family::Name(name)],
            weight: if bold { fontdb::Weight::BOLD } else { fontdb::Weight::NORMAL },
            stretch: fontdb::Stretch::Normal,
            style: if italic { fontdb::Style::Italic } else { fontdb::Style::Normal },
        };
        let id = self.db.query(&q)?;
        if let Some(f) = self.by_id.get(&(id, bold, italic)) { return *f; }
        let info = self.db.face(id)?;
        let fake_bold = bold && info.weight.0 < 600;
        let fake_italic = italic && info.style == fontdb::Style::Normal;
        let loaded = self.db.with_face_data(id, |d, i| FontVec::try_from_vec_and_index(d.to_vec(), i).ok()).flatten().and_then(|font| {
            let upem = font.units_per_em()?;
            let x_height = font.outline(font.glyph_id('x')).map(|o| o.bounds.max.y.abs().max(o.bounds.min.y.abs()) / upem).unwrap_or(0.5);
            Some(Face {
                ascent: font.ascent_unscaled() / upem, descent: -font.descent_unscaled() / upem, gap: font.line_gap_unscaled() / upem,
                x_height, font, fake_bold, fake_italic,
            })
        });
        let idx = loaded.map(|f| { self.faces.push(f); self.faces.len() - 1 });
        self.by_id.insert((id, bold, italic), idx);
        idx
    }

    fn resolve(&mut self, key: &FontKey) -> Option<usize> {
        if let Some(i) = self.by_key.get(key) { return Some(*i); }
        let mut found = None;
        for fam in key.families.iter().map(|s| s.as_str()).chain(["serif"]) {
            let names = generic(&fam.to_ascii_lowercase());
            found = if names.is_empty() { self.load(fam, key.bold, key.italic) }
                else { names.iter().find_map(|n| self.load(n, key.bold, key.italic)) };
            if found.is_some() { break; }
        }
        if found.is_none() {
            let names: Vec<String> = self.db.faces().filter_map(|f| f.families.first().map(|x| x.0.clone())).collect();
            found = names.iter().find_map(|n| self.load(n, key.bold, key.italic));
        }
        if let Some(i) = found { self.by_key.insert(key.clone(), i); }
        found
    }

    /// Picks the face that can draw `c` and returns (face, glyph, advance per em).
    fn glyph(&mut self, primary: usize, c: char, bold: bool) -> (usize, u16, f32) {
        let mut face = primary;
        if !self.has(primary, c) {
            let fb = match self.fallback.get(&(c, bold)) {
                Some(f) => *f,
                None => {
                    let f = FALLBACKS.iter().find_map(|n| { let i = self.load(n, bold, false)?; self.has(i, c).then_some(i) });
                    self.fallback.insert((c, bold), f);
                    f
                }
            };
            face = fb.unwrap_or(primary);
        }
        let (g, adv) = self.lookup(face, c);
        (face, g, adv)
    }

    fn lookup(&mut self, face: usize, c: char) -> (u16, f32) {
        if let Some(v) = self.advance.get(&(face, c)) { return *v; }
        let f = &self.faces[face].font;
        let id = f.glyph_id(c);
        let v = (id.0, f.h_advance_unscaled(id) / f.units_per_em().unwrap_or(1000.0));
        self.advance.insert((face, c), v);
        v
    }

    fn has(&mut self, face: usize, c: char) -> bool { self.lookup(face, c).0 != 0 }

    fn mask(&mut self, face: usize, glyph: u16, size: f32, frac: u8) -> Option<Rc<GlyphMask>> {
        let key = (face, glyph, (size * 8.0).round() as u32, frac);
        if let Some(m) = self.masks.get(&key) { return m.clone(); }
        if self.masks.len() > 20_000 { self.masks.clear(); }
        let m = rasterize(&self.faces[face], glyph, size, frac as f32 / 4.0).map(Rc::new);
        self.masks.insert(key, m.clone());
        m
    }
}

fn rasterize(face: &Face, glyph: u16, size: f32, frac: f32) -> Option<GlyphMask> {
    let f = &face.font;
    // ab_glyph scales by ascent-descent height, so convert from px-per-em.
    let scale = PxScale::from(size * f.height_unscaled() / f.units_per_em()?);
    let g = GlyphId(glyph).with_scale_and_position(scale, ab_glyph::point(frac, 0.0));
    let o = f.outline_glyph(g)?;
    let b = o.px_bounds();
    let (gw, h) = (b.width().ceil() as usize, b.height().ceil() as usize);
    if gw == 0 || h == 0 || gw > 2000 || h > 2000 { return None; }
    let top = b.min.y as i32;
    let slant = |row: i32| if face.fake_italic { (-(top + row) as f32 * 0.21).round() as i32 } else { 0 };
    let min_shift = slant(0).min(slant(h as i32 - 1));
    let extra = (slant(0) - slant(h as i32 - 1)).unsigned_abs() as usize + face.fake_bold as usize;
    let w = gw + extra;
    let mut alpha = vec![0u8; w * h];
    o.draw(|x, y, c| {
        // A slight gamma lift keeps small text from looking washed out.
        let v = (c.clamp(0.0, 1.0).powf(0.8) * 255.0) as u8;
        let px = (x as i32 + slant(y as i32) - min_shift) as usize;
        for d in 0..=face.fake_bold as usize {
            if px + d < w && (y as usize) < h {
                let p = &mut alpha[y as usize * w + px + d];
                *p = (*p).max(v);
            }
        }
    });
    Some(GlyphMask { left: b.min.x as i32 + min_shift, top, w, h, alpha })
}

pub fn metrics(key: &FontKey, size: f32) -> Metrics {
    FONTS.with_borrow_mut(|f| match f.resolve(key) {
        Some(i) => {
            let a = &f.faces[i];
            Metrics { ascent: a.ascent * size, descent: a.descent * size, line_gap: a.gap * size, x_height: a.x_height * size }
        }
        None => Metrics { ascent: size * 0.8, descent: size * 0.2, line_gap: 0.0, x_height: size * 0.5 },
    })
}

fn zero_width(c: char) -> bool { matches!(c, '\u{200b}'..='\u{200f}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ad}' | '\u{2060}') || c.is_control() }

pub fn measure(key: &FontKey, size: f32, text: &str) -> f32 {
    FONTS.with_borrow_mut(|f| {
        let Some(p) = f.resolve(key) else { return text.chars().count() as f32 * size * 0.5 };
        text.chars().filter(|c| !zero_width(*c)).map(|c| f.glyph(p, c, key.bold).2 * size).sum()
    })
}

/// Calls `f(mask, x, y)` for every visible glyph with the pixel position of its mask.
pub fn draw(key: &FontKey, size: f32, text: &str, x: f32, baseline: f32, spacing: f32, mut f: impl FnMut(&GlyphMask, i32, i32)) {
    FONTS.with_borrow_mut(|fs| {
        let Some(p) = fs.resolve(key) else { return };
        let mut pen = x;
        let by = baseline.round() as i32;
        for c in text.chars() {
            if zero_width(c) { continue; }
            let (face, g, adv) = fs.glyph(p, c, key.bold);
            if !c.is_whitespace() {
                let q = (pen * 4.0).round();
                let base = (q / 4.0).floor();
                let frac = (q - base * 4.0) as u8;
                if let Some(m) = fs.mask(face, g, size, frac) { f(&m, base as i32 + m.left, by + m.top); }
            }
            pen += adv * size + spacing;
        }
    })
}
