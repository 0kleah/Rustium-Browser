//! System font lookup, per-character fallback, measuring and glyph rasterisation.
use ab_glyph::{Font as _, FontRef, GlyphId, PxScale};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FontKey {
    pub families: Rc<Vec<String>>,
    pub weight: u16,
    pub italic: bool,
    /// The page whose web fonts may be used; 0 for none.
    pub scope: u32,
}

impl FontKey {
    pub fn new(family: &str, bold: bool) -> Self {
        FontKey { families: Rc::new(vec![family.to_string()]), weight: if bold { 700 } else { 400 }, italic: false, scope: 0 }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Metrics { pub ascent: f32, pub descent: f32, pub line_gap: f32, pub x_height: f32 }

impl Metrics { pub fn line_height(&self) -> f32 { self.ascent + self.descent + self.line_gap } }

/// An alpha mask for one glyph; `left`/`top` are offsets from the pen position.
pub struct GlyphMask { pub left: i32, pub top: i32, pub w: usize, pub h: usize, pub alpha: Vec<u8> }

struct Face { font: FontRef<'static>, /// Keeps a web font's data alive for `font`, which borrows it.
    _data: Option<Arc<Vec<u8>>>, ascent: f32, descent: f32, gap: f32, x_height: f32, fake_bold: bool, fake_italic: bool }

/// How a web font was declared.
#[derive(Clone, Debug, PartialEq)]
pub struct WebFont { pub family: String, pub weight: (u16, u16), pub italic: bool, pub ranges: Vec<(u32, u32)> }

struct WebFace { info: WebFont, data: Arc<Vec<u8>>, built: HashMap<(u16, bool), Option<usize>> }

/// A face that may draw part of a run, limited to some characters when `ranges` is not empty.
#[derive(Clone)]
struct Candidate { face: usize, ranges: Rc<Vec<(u32, u32)>> }

pub fn in_ranges(r: &[(u32, u32)], c: char) -> bool { r.is_empty() || r.iter().any(|(a, b)| (*a..=*b).contains(&(c as u32))) }

/// Picks the declared style closest to the wanted one, following the CSS weight-matching order.
pub fn best_match<'a>(fonts: impl Iterator<Item = &'a WebFont>, weight: u16, italic: bool) -> Option<&'a WebFont> {
    fonts.min_by_key(|f| {
        let (lo, hi) = f.weight;
        let w = weight.clamp(lo, hi);
        // Light text prefers lighter faces, bold text bolder ones.
        let wrong_way = if weight <= 500 { w > weight && !(weight >= 400 && w <= 500) } else { w < weight };
        (f.italic != italic, wrong_way && w != weight, w.abs_diff(weight))
    })
}

/// Unpacks WOFF, WOFF2, TrueType or OpenType data and checks that it is usable.
pub fn decode_web_font(bytes: &[u8]) -> Option<Arc<Vec<u8>>> {
    let data = match bytes.get(..4)? {
        b"wOF2" => wuff::decompress_woff2(bytes).ok()?,
        b"wOFF" => wuff::decompress_woff1(bytes).ok()?,
        _ => bytes.to_vec(),
    };
    FontRef::try_from_slice(&data).ok()?.units_per_em()?;
    Some(Arc::new(data))
}

type MaskKey = (usize, u16, u32, u8);

struct FontSystem {
    db: fontdb::Database,
    /// Entries become `None` when the page that loaded them closes.
    faces: Vec<Option<Face>>,
    web: HashMap<(u32, String), Vec<WebFace>>,
    by_id: HashMap<(fontdb::ID, bool, bool), Option<usize>>,
    by_key: HashMap<FontKey, Rc<Vec<Candidate>>>,
    fallback: HashMap<(char, u16), Option<usize>>,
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
        FontSystem { db, faces: vec![], web: HashMap::new(), by_id: HashMap::new(), by_key: HashMap::new(), fallback: HashMap::new(), advance: HashMap::new(), masks: HashMap::new() }
    }

    fn load(&mut self, name: &str, weight: u16, italic: bool) -> Option<usize> {
        let q = fontdb::Query {
            families: &[fontdb::Family::Name(name)],
            weight: fontdb::Weight(weight),
            stretch: fontdb::Stretch::Normal,
            style: if italic { fontdb::Style::Italic } else { fontdb::Style::Normal },
        };
        let id = self.db.query(&q)?;
        let bold = weight >= 600;
        if let Some(f) = self.by_id.get(&(id, bold, italic)) { return *f; }
        let info = self.db.face(id)?;
        let fake_bold = bold && info.weight.0 < 600;
        let fake_italic = italic && info.style == fontdb::Style::Normal;
        // Installed fonts are mapped from disk, so Windows only loads the parts that are used and
        // shares them with other programs. They stay mapped until the browser closes.
        // SAFETY: font files are not expected to be changed in place while mapped; this is what
        // every program that maps fonts relies on.
        let loaded = unsafe { self.db.make_shared_face_data(id) }.and_then(|(data, index)| {
            let bytes: &'static [u8] = (**Box::leak(Box::new(data))).as_ref();
            make_face(FontRef::try_from_slice_and_index(bytes, index).ok()?, None, fake_bold, fake_italic)
        });
        let idx = loaded.map(|f| self.add(f));
        self.by_id.insert((id, bold, italic), idx);
        idx
    }

    fn add(&mut self, f: Face) -> usize { self.faces.push(Some(f)); self.faces.len() - 1 }
    fn face(&self, i: usize) -> &Face { self.faces[i].as_ref().expect("font of a closed page") }

    /// Web faces that serve one family at the wanted style; several when split by character range.
    fn web_faces(&mut self, family: &str, key: &FontKey) -> Vec<Candidate> {
        let id = (key.scope, family.to_lowercase());
        let Some(list) = self.web.get_mut(&id) else { return vec![] };
        let Some(best) = best_match(list.iter().map(|f| &f.info), key.weight, key.italic).cloned() else { return vec![] };
        let mut out = vec![];
        for f in list.iter_mut().filter(|f| f.info.weight == best.weight && f.info.italic == best.italic) {
            let faces = &mut self.faces;
            let idx = *f.built.entry((key.weight, key.italic)).or_insert_with(|| {
                // SAFETY: the face holds on to `data`, and a vector behind an `Arc` never moves.
                let bytes: &'static [u8] = unsafe { std::slice::from_raw_parts(f.data.as_ptr(), f.data.len()) };
                let mut font = FontRef::try_from_slice(bytes).ok()?;
                use ab_glyph::VariableFont as _;
                let w = key.weight.clamp(best.weight.0, best.weight.1);
                if best.weight.0 != best.weight.1 { font.set_variation(b"wght", w as f32); }
                faces.push(Some(make_face(font, Some(f.data.clone()), key.weight >= 600 && best.weight.1 < 600, key.italic && !best.italic)?));
                Some(faces.len() - 1)
            });
            // Later declarations take priority over earlier ones.
            if let Some(face) = idx { out.insert(0, Candidate { face, ranges: Rc::new(f.info.ranges.clone()) }); }
        }
        out
    }

    /// The faces to try for a style, in order. The last one is an installed font.
    fn resolve(&mut self, key: &FontKey) -> Option<Rc<Vec<Candidate>>> {
        if let Some(c) = self.by_key.get(key) { return Some(c.clone()); }
        let mut out = vec![];
        let mut found = None;
        for fam in key.families.iter().map(|s| s.as_str()).chain(["serif"]) {
            let web = if key.scope != 0 { self.web_faces(fam, key) } else { vec![] };
            if !web.is_empty() { out.extend(web); continue; }
            let names = generic(&fam.to_ascii_lowercase());
            found = if names.is_empty() { self.load(fam, key.weight, key.italic) }
                else { names.iter().find_map(|n| self.load(n, key.weight, key.italic)) };
            if found.is_some() { break; }
        }
        if found.is_none() {
            let names: Vec<String> = self.db.faces().filter_map(|f| f.families.first().map(|x| x.0.clone())).collect();
            found = names.iter().find_map(|n| self.load(n, key.weight, key.italic));
        }
        if let Some(face) = found { out.push(Candidate { face, ranges: Default::default() }); }
        if out.is_empty() { return None; }
        let out = Rc::new(out);
        self.by_key.insert(key.clone(), out.clone());
        Some(out)
    }

    /// The face that sets line metrics: the first that covers ordinary Latin text.
    fn primary(&self, c: &[Candidate]) -> usize { c.iter().find(|c| in_ranges(&c.ranges, 'x')).unwrap_or(&c[0]).face }

    /// Picks the face that can draw `c` and returns (face, glyph, advance per em).
    fn glyph(&mut self, list: &[Candidate], c: char, weight: u16) -> (usize, u16, f32) {
        for x in list { if in_ranges(&x.ranges, c) && self.has(x.face, c) { let (g, adv) = self.lookup(x.face, c); return (x.face, g, adv); } }
        let fb = match self.fallback.get(&(c, weight)) {
            Some(f) => *f,
            None => {
                let f = FALLBACKS.iter().find_map(|n| { let i = self.load(n, weight, false)?; self.has(i, c).then_some(i) });
                self.fallback.insert((c, weight), f);
                f
            }
        };
        let face = fb.unwrap_or_else(|| self.primary(list));
        // Private-use characters are icons; without their font a blank beats a box.
        if fb.is_none() && matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0x10FFFF) { return (face, NO_GLYPH, 1.0); }
        let (g, adv) = self.lookup(face, c);
        (face, g, adv)
    }

    fn lookup(&mut self, face: usize, c: char) -> (u16, f32) {
        if let Some(v) = self.advance.get(&(face, c)) { return *v; }
        let f = &self.face(face).font;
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
        let m = if glyph == NO_GLYPH { None } else { rasterize(self.face(face), glyph, size, frac as f32 / 4.0).map(Rc::new) };
        self.masks.insert(key, m.clone());
        m
    }
}

const NO_GLYPH: u16 = u16::MAX;

fn make_face(font: FontRef<'static>, data: Option<Arc<Vec<u8>>>, fake_bold: bool, fake_italic: bool) -> Option<Face> {
    let upem = font.units_per_em()?;
    let x_height = font.outline(font.glyph_id('x')).map(|o| o.bounds.max.y.abs().max(o.bounds.min.y.abs()) / upem).unwrap_or(0.5);
    Some(Face { ascent: font.ascent_unscaled() / upem, descent: -font.descent_unscaled() / upem, gap: font.line_gap_unscaled() / upem, x_height, font, _data: data, fake_bold, fake_italic })
}

/// Makes a web font available to keys with this `scope`.
pub fn add_web_font(scope: u32, info: WebFont, data: Arc<Vec<u8>>) {
    FONTS.with_borrow_mut(|f| {
        f.web.entry((scope, info.family.to_lowercase())).or_default().push(WebFace { info, data, built: HashMap::new() });
        f.by_key.retain(|k, _| k.scope != scope);
    })
}

/// Frees the web fonts of a page that has closed.
pub fn drop_scope(scope: u32) {
    // At thread exit the font system may already be gone.
    let _ = FONTS.try_with(|f| {
        let Ok(mut f) = f.try_borrow_mut() else { return };
        let f = &mut *f;
        let gone: Vec<usize> = f.web.iter().filter(|(k, _)| k.0 == scope).flat_map(|(_, v)| v).flat_map(|w| w.built.values().flatten().copied()).collect();
        f.web.retain(|k, _| k.0 != scope);
        f.by_key.retain(|k, _| k.scope != scope);
        if gone.is_empty() { return; }
        f.advance.retain(|k, _| !gone.contains(&k.0));
        f.masks.retain(|k, _| !gone.contains(&k.0));
        for i in gone { f.faces[i] = None; }
    });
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
        Some(c) => {
            let a = f.face(f.primary(&c));
            Metrics { ascent: a.ascent * size, descent: a.descent * size, line_gap: a.gap * size, x_height: a.x_height * size }
        }
        None => Metrics { ascent: size * 0.8, descent: size * 0.2, line_gap: 0.0, x_height: size * 0.5 },
    })
}

fn zero_width(c: char) -> bool { matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ad}' | '\u{2060}') || c.is_control() }

pub fn measure(key: &FontKey, size: f32, text: &str) -> f32 {
    FONTS.with_borrow_mut(|f| {
        let Some(p) = f.resolve(key) else { return text.chars().count() as f32 * size * 0.5 };
        text.chars().filter(|c| !zero_width(*c)).map(|c| f.glyph(&p, c, key.weight).2 * size).sum()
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
            let (face, g, adv) = fs.glyph(&p, c, key.weight);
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

#[cfg(test)]
mod tests {
    use super::*;
    fn web(weight: (u16, u16), italic: bool) -> WebFont { WebFont { family: "Icons".into(), weight, italic, ranges: vec![] } }

    #[test] fn weight_matching() {
        let f = [web((300, 300), false), web((400, 400), false), web((700, 700), false), web((400, 400), true)];
        let pick = |w, i| best_match(f.iter(), w, i).unwrap().weight.0;
        assert_eq!((pick(400, false), pick(500, false), pick(600, false), pick(900, false), pick(100, false), pick(700, true)), (400, 400, 700, 700, 300, 400));
        assert_eq!(best_match([web((100, 900), false), web((400, 400), true)].iter(), 650, false).unwrap().weight, (100, 900));
    }
    #[test] fn web_fonts_are_scoped_and_limited_to_their_ranges() {
        let key = |scope| FontKey { families: Rc::new(vec!["Icons".into(), "Arial".into()]), weight: 400, italic: false, scope };
        let plain = measure(&key(0), 100.0, "iiiiWW");
        // Any installed monospace font can stand in for a downloaded one.
        let Some(data) = FONTS.with_borrow(|f| {
            let id = f.db.query(&fontdb::Query { families: &[fontdb::Family::Name("Consolas"), fontdb::Family::Name("Courier New"), fontdb::Family::Name("DejaVu Sans Mono")], ..Default::default() })?;
            f.db.with_face_data(id, |d, _| d.to_vec())
        }) else { return };
        let data = decode_web_font(&data).unwrap();
        add_web_font(7, WebFont { ranges: vec![('i' as u32, 'i' as u32)], ..web((400, 400), false) }, data);
        let (i, w) = (measure(&key(7), 100.0, "i"), measure(&key(7), 100.0, "W"));
        assert!(i > measure(&key(0), 100.0, "i") * 1.5, "the web font draws its range");
        assert_eq!(w, measure(&key(0), 100.0, "W"), "other characters use the next family");
        assert_eq!(measure(&key(8), 100.0, "iiiiWW"), plain, "other pages are unaffected");
        drop_scope(7);
        assert_eq!(measure(&key(7), 100.0, "iiiiWW"), plain);
    }
    #[test] fn bad_fonts_are_rejected() { for b in [&b""[..], b"wOF2", b"wOFFxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx", b"<html>"] { assert!(decode_web_font(b).is_none()); } }
}
