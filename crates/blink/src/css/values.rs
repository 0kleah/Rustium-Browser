//! Lengths, `calc()` and colours.
use super::token::{split, trim, Tok};
use gfx::Color;
use std::rc::Rc;

/// Values that relative units resolve against.
#[derive(Clone, Copy, Debug)]
pub struct Units { pub em: f32, pub rem: f32, pub vw: f32, pub vh: f32 }

/// A length that may still depend on the size of the containing block.
#[derive(Clone, Debug, PartialEq)]
pub enum Len {
    Auto,
    /// px + fraction of the percentage base
    Lin(f32, f32),
    Min(Rc<Vec<Len>>),
    Max(Rc<Vec<Len>>),
    MinContent,
    MaxContent,
    FitContent,
}

impl Len {
    pub const ZERO: Len = Len::Lin(0.0, 0.0);
    pub fn px(v: f32) -> Len { Len::Lin(v, 0.0) }
    pub fn is_auto(&self) -> bool { matches!(self, Len::Auto) }
    pub fn has_pct(&self) -> bool { match self { Len::Lin(_, p) => *p != 0.0, Len::Min(v) | Len::Max(v) => v.iter().any(|l| l.has_pct()), _ => false } }
    /// Resolves against `base`; `None` for auto and content keywords.
    pub fn resolve(&self, base: f32) -> Option<f32> {
        match self {
            Len::Lin(a, p) => Some(a + p * base),
            Len::Min(v) => v.iter().filter_map(|l| l.resolve(base)).reduce(f32::min),
            Len::Max(v) => v.iter().filter_map(|l| l.resolve(base)).reduce(f32::max),
            _ => None,
        }
    }
    /// Like `resolve`, but percentages need a known base.
    pub fn resolve_opt(&self, base: Option<f32>) -> Option<f32> { if self.has_pct() && base.is_none() { None } else { self.resolve(base.unwrap_or(0.0)) } }
    pub fn or_zero(&self, base: f32) -> f32 { self.resolve(base).unwrap_or(0.0) }
    pub fn px_only(&self) -> Option<f32> { if self.has_pct() { None } else { self.resolve(0.0) } }

    pub fn parse(t: &[Tok], u: &Units) -> Option<Len> {
        match trim(t) {
            [Tok::Ident(i)] => Some(match i.to_ascii_lowercase().as_str() {
                "auto" | "none" | "normal" => Len::Auto,
                "min-content" => Len::MinContent,
                "max-content" => Len::MaxContent,
                "fit-content" | "-webkit-fit-content" | "-moz-fit-content" => Len::FitContent,
                _ => return None,
            }),
            [Tok::Num(n)] if *n == 0.0 => Some(Len::ZERO),
            [Tok::Num(_)] => None,
            [t] => match calc_term(t, u)? { Calc::Len(l) => Some(l), _ => None },
            _ => None,
        }
    }
    /// Quirks mode also accepts `width: 100` as pixels.
    pub fn parse_attr(s: &str) -> Option<Len> {
        let s = s.trim();
        let end = s.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(s.len());
        let n: f32 = s[..end].parse().ok()?;
        Some(if s[end..].trim_start().starts_with('%') { Len::Lin(0.0, n / 100.0) } else { Len::px(n) })
    }
}

enum Calc { Num(f32), Len(Len) }

pub fn unit_px(n: f32, unit: &str, u: &Units) -> Option<f32> {
    Some(match unit {
        "px" => n,
        "em" => n * u.em,
        "rem" => n * u.rem,
        "ex" | "ch" => n * u.em * 0.5,
        "cap" => n * u.em * 0.7,
        "ic" => n * u.em,
        "lh" | "rlh" => n * u.em * 1.2,
        "vw" | "svw" | "dvw" | "lvw" | "vi" | "cqw" | "cqi" => n * u.vw / 100.0,
        "vh" | "svh" | "dvh" | "lvh" | "vb" | "cqh" | "cqb" => n * u.vh / 100.0,
        "vmin" | "cqmin" => n * u.vw.min(u.vh) / 100.0,
        "vmax" | "cqmax" => n * u.vw.max(u.vh) / 100.0,
        "pt" => n * 4.0 / 3.0,
        "pc" => n * 16.0,
        "in" => n * 96.0,
        "cm" => n * 96.0 / 2.54,
        "mm" => n * 9.6 / 2.54,
        "q" => n * 2.4 / 2.54,
        _ => return None,
    })
}

fn calc_term(t: &Tok, u: &Units) -> Option<Calc> {
    Some(match t {
        Tok::Num(n) => Calc::Num(*n),
        Tok::Pct(p) => Calc::Len(Len::Lin(0.0, p / 100.0)),
        Tok::Dim(n, unit) => Calc::Len(Len::px(unit_px(*n, unit, u)?)),
        Tok::Ident(i) => Calc::Num(match &**i { "pi" => std::f32::consts::PI, "e" => std::f32::consts::E, "infinity" => 1e7, _ => return None }),
        Tok::Block('(', b) => calc_sum(b, u)?,
        Tok::Func(n, a) => {
            let args = || split(a, ',').into_iter().map(|p| calc_sum(p, u)).collect::<Option<Vec<_>>>();
            match &**n {
                "calc" | "-webkit-calc" => calc_sum(a, u)?,
                "min" | "max" | "clamp" => {
                    let v = args()?;
                    if v.is_empty() { return None; }
                    if v.iter().all(|c| matches!(c, Calc::Num(_))) {
                        let v: Vec<f32> = v.iter().map(|c| if let Calc::Num(n) = c { *n } else { 0.0 }).collect();
                        return Some(Calc::Num(match &**n { "min" => v.iter().copied().fold(f32::MAX, f32::min), "max" => v.iter().copied().fold(f32::MIN, f32::max), _ => v.get(1)?.min(*v.get(2)?).max(v[0]) }));
                    }
                    let v: Vec<Len> = v.into_iter().map(|c| match c { Calc::Len(l) => l, Calc::Num(n) => Len::px(n) }).collect();
                    let l = match &**n {
                        "min" => Len::Min(Rc::new(v)),
                        "max" => Len::Max(Rc::new(v)),
                        _ => { if v.len() != 3 { return None; } Len::Max(Rc::new(vec![v[0].clone(), Len::Min(Rc::new(v[1..].to_vec()))])) }
                    };
                    Calc::Len(match l.px_only() { Some(p) => Len::px(p), None => l })
                }
                "env" | "constant" => Calc::Len(Len::ZERO),
                "abs" => match calc_sum(a, u)? { Calc::Num(n) => Calc::Num(n.abs()), Calc::Len(l) => Calc::Len(Len::px(l.px_only()?.abs())) },
                "fit-content" => Calc::Len(Len::FitContent),
                _ => return None,
            }
        }
        _ => return None,
    })
}

fn scale(l: &Len, k: f32) -> Len {
    let each = |v: &Rc<Vec<Len>>| Rc::new(v.iter().map(|l| scale(l, k)).collect::<Vec<_>>());
    match l {
        Len::Lin(a, p) => Len::Lin(a * k, p * k),
        // A negative factor swaps min and max.
        Len::Min(v) => if k < 0.0 { Len::Max(each(v)) } else { Len::Min(each(v)) },
        Len::Max(v) => if k < 0.0 { Len::Min(each(v)) } else { Len::Max(each(v)) },
        l => l.clone(),
    }
}
fn add(a: &Len, b: &Len) -> Len {
    let each = |v: &Rc<Vec<Len>>, o: &Len| Rc::new(v.iter().map(|l| add(l, o)).collect::<Vec<_>>());
    match (a, b) {
        (Len::Lin(a, p), Len::Lin(b, q)) => Len::Lin(a + b, p + q),
        (Len::Min(v), o) | (o, Len::Min(v)) => Len::Min(each(v, o)),
        (Len::Max(v), o) | (o, Len::Max(v)) => Len::Max(each(v, o)),
        (a, _) => a.clone(),
    }
}

fn calc_sum(t: &[Tok], u: &Units) -> Option<Calc> {
    // "10px -5px" lexes as a signed number only without spaces, so binary +/- are always delimiters here.
    let mut acc: Option<Calc> = None;
    let mut sign = 1.0;
    let t = trim(t);
    let mut start = 0;
    for i in 0..=t.len() {
        let op = match t.get(i) { None => None, Some(Tok::Delim(c @ ('+' | '-'))) if i > start => Some(*c), _ => continue };
        let term = match (calc_product(&t[start..i], u)?, sign) {
            (Calc::Num(n), s) => Calc::Num(n * s),
            (Calc::Len(l), s) => Calc::Len(if s < 0.0 { scale(&l, -1.0) } else { l }),
        };
        acc = Some(match (acc, term) {
            (None, t) => t,
            (Some(Calc::Num(a)), Calc::Num(b)) => Calc::Num(a + b),
            (Some(Calc::Len(a)), Calc::Len(b)) => Calc::Len(add(&a, &b)),
            _ => return None,
        });
        sign = if op == Some('-') { -1.0 } else { 1.0 };
        start = i + 1;
    }
    acc
}

fn calc_product(t: &[Tok], u: &Units) -> Option<Calc> {
    let mut acc: Option<Calc> = None;
    let mut div = false;
    for tok in t {
        match tok {
            Tok::Ws => continue,
            Tok::Delim('*') => { div = false; continue }
            Tok::Delim('/') => { div = true; continue }
            _ => {}
        }
        let v = calc_term(tok, u)?;
        if div && matches!(v, Calc::Num(0.0)) { return None; }
        acc = Some(match (acc, v) {
            (None, v) => v,
            (Some(Calc::Num(a)), Calc::Num(b)) => Calc::Num(if div { a / b } else { a * b }),
            (Some(Calc::Len(a)), Calc::Num(b)) => Calc::Len(scale(&a, if div { 1.0 / b } else { b })),
            (Some(Calc::Num(a)), Calc::Len(b)) if !div => Calc::Len(scale(&b, a)),
            _ => return None,
        });
    }
    match acc { Some(Calc::Num(n)) if !n.is_finite() => None, a => a }
}

/// Parses a plain number, including a numeric `calc()`.
pub fn number(t: &[Tok]) -> Option<f32> {
    match trim(t) {
        [Tok::Num(n)] => Some(*n),
        [t @ Tok::Func(..)] => match calc_term(t, &Units { em: 16.0, rem: 16.0, vw: 0.0, vh: 0.0 })? { Calc::Num(n) => Some(n), _ => None },
        _ => None,
    }
}

pub fn color(t: &Tok, current: Color) -> Option<Color> {
    match t {
        Tok::Hash(h) => hex(h),
        Tok::Ident(n) => named(&n.to_ascii_lowercase(), current),
        Tok::Func(n, a) => func(n, a, current),
        _ => None,
    }
}

pub fn hex(h: &str) -> Option<Color> {
    if !h.is_ascii() { return None; }
    let d: Vec<u8> = h.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect::<Option<_>>()?;
    let two = |i: usize| d[i] * 16 + d[i + 1];
    Some(match d.len() {
        3 => Color::rgb(d[0] * 17, d[1] * 17, d[2] * 17),
        4 => Color::rgba(d[0] * 17, d[1] * 17, d[2] * 17, d[3] * 17),
        6 => Color::rgb(two(0), two(2), two(4)),
        8 => Color::rgba(two(0), two(2), two(4), two(6)),
        _ => return None,
    })
}

fn func(n: &str, a: &[Tok], current: Color) -> Option<Color> {
    if n == "color-mix" {
        let parts = split(a, ',');
        let side = |t: &[Tok]| -> Option<(Color, Option<f32>)> {
            let c = t.iter().find_map(|t| color(t, current))?;
            Some((c, t.iter().find_map(|t| if let Tok::Pct(p) = t { Some(p / 100.0) } else { None })))
        };
        let ((a, pa), (b, pb)) = (side(parts.get(1)?)?, side(parts.get(2)?)?);
        let t = match (pa, pb) { (Some(a), Some(b)) if a + b > 0.0 => b / (a + b), (Some(a), _) => 1.0 - a, (_, Some(b)) => b, _ => 0.5 };
        // Mix with premultiplied alpha so a transparent side does not darken the result.
        let alpha = a.a as f32 + (b.a as f32 - a.a as f32) * t;
        let ch = |x: u8, y: u8| if alpha <= 0.0 { 0 } else { ((x as f32 * a.a as f32 * (1.0 - t) + y as f32 * b.a as f32 * t) / alpha).round() as u8 };
        return Some(Color::rgba(ch(a.r, b.r), ch(a.g, b.g), ch(a.b, b.b), alpha.round() as u8));
    }
    if n == "light-dark" { return color(split(a, ',').first()?.first()?, current); }
    let args: Vec<&Tok> = a.iter().filter(|t| !matches!(t, Tok::Ws | Tok::Delim(',' | '/'))).collect();
    // `kind(i, pct)` reads argument i, mapping 100% to `pct`.
    let get = |i: usize, pct: f32| -> Option<f32> {
        match args.get(i)? {
            Tok::Num(n) => Some(*n),
            Tok::Pct(p) => Some(p / 100.0 * pct),
            Tok::Dim(n, u) => Some(match &**u { "deg" => *n, "turn" => n * 360.0, "rad" => n.to_degrees(), "grad" => n * 0.9, _ => return None }),
            Tok::Ident(i) if &**i == "none" => Some(0.0),
            t @ Tok::Func(..) => number(std::slice::from_ref(t)),
            _ => None,
        }
    };
    let alpha = |i: usize| if args.len() > i { get(i, 1.0).unwrap_or(1.0) } else { 1.0 };
    let pack = |r: f32, g: f32, b: f32, a: f32| {
        let f = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
        Color::rgba(f(r), f(g), f(b), f(a))
    };
    Some(match n {
        "rgb" | "rgba" => pack(get(0, 255.0)? / 255.0, get(1, 255.0)? / 255.0, get(2, 255.0)? / 255.0, alpha(3)),
        "hsl" | "hsla" => {
            let (h, s, l) = (get(0, 360.0)?, pct(args.get(1)?)?, pct(args.get(2)?)?);
            let (r, g, b) = hsl(h, s, l);
            pack(r, g, b, alpha(3))
        }
        "hwb" => {
            let (h, w, b) = (get(0, 360.0)?, pct(args.get(1)?)?, pct(args.get(2)?)?);
            let (r, g, bl) = hsl(h, 1.0, 0.5);
            let k = (1.0 - w - b).max(0.0);
            pack(r * k + w, g * k + w, bl * k + w, alpha(3))
        }
        "oklch" | "oklab" => {
            let l = get(0, 1.0)?;
            let (x, y) = (get(1, 0.4)?, get(2, 0.4)?);
            let (a, b) = if n == "oklch" { (x * y.to_radians().cos(), x * y.to_radians().sin()) } else { (x, y) };
            let lms = [l + 0.396_337_8 * a + 0.215_803_76 * b, l - 0.105_561_346 * a - 0.063_854_17 * b, l - 0.089_484_18 * a - 1.291_485_5 * b].map(|v| v * v * v);
            let lin = [4.076_741_7 * lms[0] - 3.307_711_6 * lms[1] + 0.230_969_94 * lms[2], -1.268_438 * lms[0] + 2.609_757_4 * lms[1] - 0.341_319_4 * lms[2],
                -0.004_196_086 * lms[0] - 0.703_418_6 * lms[1] + 1.707_614_7 * lms[2]];
            let g = lin.map(|v| if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 });
            pack(g[0], g[1], g[2], alpha(3))
        }
        "color" => pack(get(1, 1.0)?, get(2, 1.0)?, get(3, 1.0)?, alpha(4)),
        _ => return None,
    })
}

fn pct(t: &Tok) -> Option<f32> { match t { Tok::Pct(p) | Tok::Num(p) => Some((p / 100.0).clamp(0.0, 1.0)), _ => None } }

fn hsl(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    let a = s * l.min(1.0 - l);
    let f = |n: f32| { let k = (n + h.rem_euclid(360.0) / 30.0) % 12.0; l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0) };
    (f(0.0), f(8.0), f(4.0))
}

const NAMES: &[(&str, u32)] = &[("aliceblue", 0xf0f8ff), ("antiquewhite", 0xfaebd7), ("aqua", 0x00ffff), ("aquamarine", 0x7fffd4), ("azure", 0xf0ffff),
    ("beige", 0xf5f5dc), ("bisque", 0xffe4c4), ("black", 0), ("blanchedalmond", 0xffebcd), ("blue", 0x0000ff), ("blueviolet", 0x8a2be2), ("brown", 0xa52a2a),
    ("burlywood", 0xdeb887), ("cadetblue", 0x5f9ea0), ("chartreuse", 0x7fff00), ("chocolate", 0xd2691e), ("coral", 0xff7f50), ("cornflowerblue", 0x6495ed),
    ("cornsilk", 0xfff8dc), ("crimson", 0xdc143c), ("cyan", 0x00ffff), ("darkblue", 0x00008b), ("darkcyan", 0x008b8b), ("darkgoldenrod", 0xb8860b),
    ("darkgray", 0xa9a9a9), ("darkgreen", 0x006400), ("darkgrey", 0xa9a9a9), ("darkkhaki", 0xbdb76b), ("darkmagenta", 0x8b008b), ("darkolivegreen", 0x556b2f),
    ("darkorange", 0xff8c00), ("darkorchid", 0x9932cc), ("darkred", 0x8b0000), ("darksalmon", 0xe9967a), ("darkseagreen", 0x8fbc8f), ("darkslateblue", 0x483d8b),
    ("darkslategray", 0x2f4f4f), ("darkslategrey", 0x2f4f4f), ("darkturquoise", 0x00ced1), ("darkviolet", 0x9400d3), ("deeppink", 0xff1493), ("deepskyblue", 0x00bfff),
    ("dimgray", 0x696969), ("dimgrey", 0x696969), ("dodgerblue", 0x1e90ff), ("firebrick", 0xb22222), ("floralwhite", 0xfffaf0), ("forestgreen", 0x228b22),
    ("fuchsia", 0xff00ff), ("gainsboro", 0xdcdcdc), ("ghostwhite", 0xf8f8ff), ("gold", 0xffd700), ("goldenrod", 0xdaa520), ("gray", 0x808080), ("green", 0x008000),
    ("greenyellow", 0xadff2f), ("grey", 0x808080), ("honeydew", 0xf0fff0), ("hotpink", 0xff69b4), ("indianred", 0xcd5c5c), ("indigo", 0x4b0082), ("ivory", 0xfffff0),
    ("khaki", 0xf0e68c), ("lavender", 0xe6e6fa), ("lavenderblush", 0xfff0f5), ("lawngreen", 0x7cfc00), ("lemonchiffon", 0xfffacd), ("lightblue", 0xadd8e6),
    ("lightcoral", 0xf08080), ("lightcyan", 0xe0ffff), ("lightgoldenrodyellow", 0xfafad2), ("lightgray", 0xd3d3d3), ("lightgreen", 0x90ee90), ("lightgrey", 0xd3d3d3),
    ("lightpink", 0xffb6c1), ("lightsalmon", 0xffa07a), ("lightseagreen", 0x20b2aa), ("lightskyblue", 0x87cefa), ("lightslategray", 0x778899),
    ("lightslategrey", 0x778899), ("lightsteelblue", 0xb0c4de), ("lightyellow", 0xffffe0), ("lime", 0x00ff00), ("limegreen", 0x32cd32), ("linen", 0xfaf0e6),
    ("magenta", 0xff00ff), ("maroon", 0x800000), ("mediumaquamarine", 0x66cdaa), ("mediumblue", 0x0000cd), ("mediumorchid", 0xba55d3), ("mediumpurple", 0x9370db),
    ("mediumseagreen", 0x3cb371), ("mediumslateblue", 0x7b68ee), ("mediumspringgreen", 0x00fa9a), ("mediumturquoise", 0x48d1cc), ("mediumvioletred", 0xc71585),
    ("midnightblue", 0x191970), ("mintcream", 0xf5fffa), ("mistyrose", 0xffe4e1), ("moccasin", 0xffe4b5), ("navajowhite", 0xffdead), ("navy", 0x000080),
    ("oldlace", 0xfdf5e6), ("olive", 0x808000), ("olivedrab", 0x6b8e23), ("orange", 0xffa500), ("orangered", 0xff4500), ("orchid", 0xda70d6),
    ("palegoldenrod", 0xeee8aa), ("palegreen", 0x98fb98), ("paleturquoise", 0xafeeee), ("palevioletred", 0xdb7093), ("papayawhip", 0xffefd5), ("peachpuff", 0xffdab9),
    ("peru", 0xcd853f), ("pink", 0xffc0cb), ("plum", 0xdda0dd), ("powderblue", 0xb0e0e6), ("purple", 0x800080), ("rebeccapurple", 0x663399), ("red", 0xff0000),
    ("rosybrown", 0xbc8f8f), ("royalblue", 0x4169e1), ("saddlebrown", 0x8b4513), ("salmon", 0xfa8072), ("sandybrown", 0xf4a460), ("seagreen", 0x2e8b57),
    ("seashell", 0xfff5ee), ("sienna", 0xa0522d), ("silver", 0xc0c0c0), ("skyblue", 0x87ceeb), ("slateblue", 0x6a5acd), ("slategray", 0x708090), ("slategrey", 0x708090),
    ("snow", 0xfffafa), ("springgreen", 0x00ff7f), ("steelblue", 0x4682b4), ("tan", 0xd2b48c), ("teal", 0x008080), ("thistle", 0xd8bfd8), ("tomato", 0xff6347),
    ("turquoise", 0x40e0d0), ("violet", 0xee82ee), ("wheat", 0xf5deb3), ("white", 0xffffff), ("whitesmoke", 0xf5f5f5), ("yellow", 0xffff00), ("yellowgreen", 0x9acd32)];

pub fn named(n: &str, current: Color) -> Option<Color> {
    Some(match n {
        "transparent" => Color::TRANSPARENT,
        "currentcolor" => current,
        "canvas" | "field" | "window" => Color::WHITE,
        "canvastext" | "fieldtext" | "buttontext" | "windowtext" => Color::BLACK,
        "buttonface" => Color::hex(0xefefef),
        "linktext" => Color::hex(0x0000ee),
        "graytext" => Color::hex(0x808080),
        "highlight" => Color::hex(0x3367d1),
        "highlighttext" => Color::WHITE,
        _ => return NAMES.binary_search_by(|e| e.0.cmp(n)).ok().map(|i| Color::hex(NAMES[i].1)),
    })
}

/// The lenient colour syntax of legacy attributes such as `bgcolor`.
pub fn attr_color(s: &str) -> Option<Color> {
    let s = s.trim().to_ascii_lowercase();
    if s.is_empty() || s == "transparent" { return None; }
    if let Some(c) = NAMES.iter().find(|e| e.0 == s) { return Some(Color::hex(c.1)); }
    hex(s.strip_prefix('#').unwrap_or(&s))
}

#[cfg(test)]
mod tests {
    use super::super::token::tokenize;
    use super::*;
    const U: Units = Units { em: 10.0, rem: 16.0, vw: 1000.0, vh: 500.0 };
    fn len(s: &str, base: f32) -> Option<f32> { Len::parse(&tokenize(s), &U)?.resolve(base) }
    fn col(s: &str) -> Option<Color> { color(&tokenize(s)[0], Color::BLACK) }

    #[test] fn lengths() {
        for (s, v) in [("10px", 10.0), ("2em", 20.0), ("50%", 100.0), ("calc(100% - 20px)", 180.0), ("calc(2 * (10px + 1em) / 4)", 10.0), ("min(50%, 30px)", 30.0),
            ("clamp(10px, 50%, 60px)", 60.0), ("calc(100vw - 1rem)", 984.0), ("max(1px, calc(10% + 5px))", 25.0), ("calc(10px - -5px)", 15.0), ("calc(0px - min(10px, 50%))", -10.0)] {
            assert_eq!(len(s, 200.0), Some(v), "{s}");
        }
        assert_eq!(len("10", 0.0), None);
        assert_eq!(len("calc(1px / 0)", 0.0).is_some_and(|v| v.is_nan()), false);
    }
    #[test] fn colors() {
        assert!(NAMES.is_sorted_by_key(|e| e.0));
        assert_eq!(col("#fff"), Some(Color::WHITE));
        assert_eq!(col("rgb(255 0 0 / 50%)"), Some(Color::rgba(255, 0, 0, 128)));
        assert_eq!(col("rgba(1,2,3,.5)"), Some(Color::rgba(1, 2, 3, 128)));
        assert_eq!(col("hsl(120, 100%, 25%)"), Some(Color::rgb(0, 128, 0)));
        assert_eq!(col("rebeccapurple"), Some(Color::hex(0x663399)));
        assert_eq!(col("oklch(1 0 0)"), Some(Color::WHITE));
        assert_eq!(col("#é"), None);
    }
}
