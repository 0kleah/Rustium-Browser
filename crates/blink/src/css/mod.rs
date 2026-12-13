//! Stylesheet parsing: rules, media queries, `@supports`, `@layer`, `@import` and nesting.
pub mod selector;
pub mod token;
pub mod values;

use selector::Selector;
use std::rc::Rc;
use token::{split, tokenize, trim, Tok};

#[derive(Debug, Clone)]
pub struct Decl { pub name: Rc<str>, pub value: Rc<Vec<Tok>>, pub important: bool }

#[derive(Debug, Clone)]
pub struct Rule { pub selectors: Box<[Rc<Selector>]>, pub decls: Rc<Vec<Decl>>, pub media: Box<[Rc<Vec<Tok>>]>, pub layer: Option<u32> }

#[derive(Debug, Clone, Default)]
pub struct Sheet { pub rules: Vec<Rule>, pub imports: Vec<String>, pub layers: Vec<String>, pub fonts: Vec<FontFace> }

/// An `@font-face` rule.
#[derive(Debug, Clone, PartialEq)]
pub struct FontFace { pub family: String, pub url: String, pub weight: (u16, u16), pub italic: bool, pub ranges: Vec<(u32, u32)> }

/// What media queries are evaluated against.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Media { pub width: f32, pub height: f32, pub dark: bool }

struct Ctx { sheet: Sheet, layers: Vec<String> }

pub fn parse_sheet(src: &str) -> Sheet {
    let mut cx = Ctx { sheet: Sheet::default(), layers: vec![] };
    rules(&tokenize(src), &mut cx, None, &[], "");
    cx.sheet.layers = cx.layers;
    cx.sheet.rules.shrink_to_fit();
    cx.sheet
}

pub fn parse_decls(src: &str) -> Vec<Decl> { body(&tokenize(src)).0 }

fn layer_id(cx: &mut Ctx, name: String) -> u32 {
    match cx.layers.iter().position(|l| *l == name) { Some(i) => i as u32, None => { cx.layers.push(name); cx.layers.len() as u32 - 1 } }
}

fn rules(toks: &[Tok], cx: &mut Ctx, parent: Option<&[Tok]>, media: &[Rc<Vec<Tok>>], layer: &str) {
    let mut start = 0;
    let mut i = 0;
    while i < toks.len() {
        let at = matches!(trim(&toks[start..=i]).first(), Some(Tok::AtWord(_)));
        match &toks[i] {
            Tok::Delim(';') if at => { statement(trim(&toks[start..i]), cx, layer); start = i + 1; }
            Tok::Block('{', b) => {
                let prelude = trim(&toks[start..i]);
                if at { at_rule(prelude, b, cx, parent, media, layer); } else { style_rule(prelude, b, cx, parent, media, layer); }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
}

fn statement(p: &[Tok], cx: &mut Ctx, layer: &str) {
    let Some(Tok::AtWord(n)) = p.first() else { return };
    match &**n {
        "import" => {
            let rest = trim(&p[1..]);
            if let Some(Tok::Str(u) | Tok::Url(u)) = rest.first() {
                let cond: Vec<Tok> = rest[1..].iter().filter(|t| !matches!(t, Tok::Func(n, _) if &**n == "layer") && t.ident() != Some("layer")).cloned().collect();
                // Conditional imports for other media are dropped; the rest load unconditionally.
                if trim(&cond).is_empty() || !token::to_css(&cond).contains("print") { cx.sheet.imports.push(u.to_string()); }
            }
        }
        "layer" => for l in split(&p[1..], ',') { layer_id(cx, qualify(layer, &token::to_css(l))); },
        _ => {}
    }
}

fn qualify(outer: &str, name: &str) -> String { if outer.is_empty() { name.to_string() } else { format!("{outer}.{name}") } }

fn at_rule(p: &[Tok], b: &[Tok], cx: &mut Ctx, parent: Option<&[Tok]>, media: &[Rc<Vec<Tok>>], layer: &str) {
    let Some(Tok::AtWord(n)) = p.first() else { return };
    let cond = trim(&p[1..]);
    // Inside a nested rule, bare declarations belong to the parent selector.
    let inner = |cx: &mut Ctx, media: &[Rc<Vec<Tok>>], layer: &str| match parent {
        Some(sel) => style_rule(sel, b, cx, None, media, layer),
        None => rules(b, cx, None, media, layer),
    };
    match &**n {
        "media" => {
            let mut m = media.to_vec();
            m.push(Rc::new(cond.to_vec()));
            inner(cx, &m, layer);
        }
        "supports" => if supports(cond) { inner(cx, media, layer); },
        "layer" => {
            let name = if cond.is_empty() { format!("<anon{}>", cx.layers.len()) } else { token::to_css(cond) };
            let full = qualify(layer, &name);
            layer_id(cx, full.clone());
            inner(cx, media, &full);
        }
        "font-face" => if let Some(f) = font_face(&body(b).0) { cx.sheet.fonts.push(f); },
        "scope" | "starting-style" | "container" => {}
        _ => {}
    }
}

fn font_face(d: &[Decl]) -> Option<FontFace> {
    // Later declarations win; an older browser's `src` usually comes first.
    let get = |n: &str| d.iter().rev().find(|d| &*d.name == n).map(|d| d.value.as_slice());
    let family = match get("font-family")? { [Tok::Str(s)] => s.to_string(), t => t.iter().filter_map(|t| t.ident()).collect::<Vec<_>>().join(" ") };
    let usable = |part: &&[Tok]| -> bool {
        let format = part.iter().find_map(|t| match t { Tok::Func(n, a) if &**n == "format" => Some(token::to_css(a).to_ascii_lowercase()), _ => None });
        format.is_none_or(|f| ["woff", "truetype", "opentype"].iter().any(|k| f.contains(k)))
    };
    let url = split(get("src")?, ',').into_iter().filter(usable).find_map(|p| match p.first()? { Tok::Url(u) if !u.contains(".eot") && !u.contains(".svg") => Some(u.to_string()), _ => None })?;
    let w: Vec<u16> = get("font-weight").unwrap_or(&[]).iter().filter_map(|t| match t { Tok::Num(n) => Some(*n as u16), Tok::Ident(i) if &**i == "bold" => Some(700), Tok::Ident(i) if &**i == "normal" => Some(400), _ => None }).collect();
    let weight = match w.as_slice() { [] => (400, 400), [a] => (*a, *a), [a, b, ..] => (*a.min(b), *a.max(b)) };
    let italic = get("font-style").and_then(|t| t.first()?.ident()).is_some_and(|i| i == "italic" || i == "oblique");
    Some(FontFace { family, url, weight, italic, ranges: get("unicode-range").map(|t| unicode_ranges(&token::to_css(t))).unwrap_or_default() })
}

/// Parses `U+0-FF, U+4??`.
fn unicode_ranges(s: &str) -> Vec<(u32, u32)> {
    s.split(',').filter_map(|p| {
        let p = p.trim().strip_prefix(['u', 'U'])?.trim_start_matches('+');
        let hex = |s: &str| u32::from_str_radix(s, 16).ok();
        match p.split_once('-') { Some((a, b)) => Some((hex(a)?, hex(b)?)), None => Some((hex(&p.replace('?', "0"))?, hex(&p.replace('?', "F"))?)) }
    }).collect()
}

fn style_rule(prelude: &[Tok], b: &[Tok], cx: &mut Ctx, parent: Option<&[Tok]>, media: &[Rc<Vec<Tok>>], layer: &str) {
    let full: Vec<Tok> = match parent { Some(p) => nest(p, prelude), None => prelude.to_vec() };
    let (mut decls, nested) = body(b);
    if let Some(selectors) = selector::parse_list(&full) {
        if !decls.is_empty() {
            let layer = if layer.is_empty() { None } else { Some(layer_id(cx, layer.to_string())) };
            decls.shrink_to_fit();
            cx.sheet.rules.push(Rule { selectors: selectors.into_iter().map(Rc::new).collect(), decls: Rc::new(decls), media: media.into(), layer });
        }
    }
    if full.len() > 4000 { return; } // Nested `&` can grow exponentially.
    for (p, b) in nested {
        if matches!(p.first(), Some(Tok::AtWord(_))) { at_rule(p, b, cx, Some(&full), media, layer); } else { style_rule(p, b, cx, Some(&full), media, layer); }
    }
}

/// Expands a nested selector: `&` becomes `:is(parent)`, and without one it is a descendant.
fn nest(parent: &[Tok], child: &[Tok]) -> Vec<Tok> {
    let is = [Tok::Delim(':'), Tok::Func("is".into(), Rc::new(parent.to_vec()))];
    fn replace(t: &[Tok], is: &[Tok], found: &mut bool) -> Vec<Tok> {
        t.iter().flat_map(|t| match t {
            Tok::Delim('&') => { *found = true; is.to_vec() }
            Tok::Func(n, a) => vec![Tok::Func(n.clone(), Rc::new(replace(a, is, found)))],
            t => vec![t.clone()],
        }).collect()
    }
    let mut out = vec![];
    for (i, part) in split(child, ',').into_iter().enumerate() {
        if i > 0 { out.push(Tok::Delim(',')); }
        let mut found = false;
        let r = replace(part, &is, &mut found);
        if !found { out.extend(is.clone()); out.push(Tok::Ws); }
        out.extend(r);
    }
    out
}

type Nested<'a> = Vec<(&'a [Tok], &'a [Tok])>;

/// Splits a rule body into declarations and nested rules.
fn body(toks: &[Tok]) -> (Vec<Decl>, Nested<'_>) {
    let mut decls = vec![];
    let mut nested = vec![];
    let mut start = 0;
    let mut i = 0;
    while i <= toks.len() {
        let end = i == toks.len();
        if end || toks[i].is(';') {
            if let Some(d) = decl(trim(&toks[start..i])) { decls.push(d); }
            start = i + 1;
        } else if let Tok::Block('{', b) = &toks[i] {
            let p = trim(&toks[start..i]);
            let custom = p.first().and_then(|t| t.ident()).is_some_and(|n| n.starts_with("--")) && p.get(1).is_some_and(|t| t.is(':'));
            if !custom { nested.push((p, b.as_slice())); start = i + 1; }
        }
        i += 1;
    }
    (decls, nested)
}

fn decl(t: &[Tok]) -> Option<Decl> {
    let name = t.first()?.ident()?;
    let mut k = 1;
    if t.get(k) == Some(&Tok::Ws) { k += 1; }
    if !t.get(k)?.is(':') { return None; }
    let mut v = trim(&t[k + 1..]);
    let mut important = false;
    if let [rest @ .., Tok::Ident(i)] = v {
        if i.eq_ignore_ascii_case("important") {
            if let [r @ .., Tok::Delim('!')] = trim(rest) { v = trim(r); important = true; }
        }
    }
    let custom = name.starts_with("--");
    if v.is_empty() && !custom { return None; }
    Some(Decl { name: if custom { token::intern(name) } else { token::intern(&name.to_ascii_lowercase()) }, value: Rc::new(v.to_vec()), important })
}

/// Evaluates `and` / `or` / `not` chains over parenthesised conditions.
fn condition(t: &[Tok], leaf: &dyn Fn(&Tok) -> bool) -> bool {
    let t = trim(t);
    let mut result: Option<bool> = None;
    let mut op_or = false;
    let mut neg = false;
    for tok in t {
        let v = match tok {
            Tok::Ws => continue,
            Tok::Ident(i) if i.eq_ignore_ascii_case("not") => { neg = !neg; continue }
            Tok::Ident(i) if i.eq_ignore_ascii_case("and") => { op_or = false; continue }
            Tok::Ident(i) if i.eq_ignore_ascii_case("or") => { op_or = true; continue }
            Tok::Ident(i) if i.eq_ignore_ascii_case("only") => continue,
            Tok::Block('(', b) if b.iter().any(|t| matches!(t, Tok::Block('(', _))) && !b.iter().any(|t| t.is(':')) => condition(b, leaf),
            t => leaf(t),
        };
        let v = v != std::mem::take(&mut neg);
        result = Some(match result { None => v, Some(r) => if op_or { r || v } else { r && v } });
    }
    result.unwrap_or(true)
}

fn supports(t: &[Tok]) -> bool {
    condition(t, &|t| match t {
        Tok::Block('(', b) => {
            let Some(d) = decl(trim(b)) else { return false };
            let v = token::to_css(&d.value);
            d.name.starts_with("--") || (crate::style::is_supported(&d.name) && !matches!(v.as_str(), "subgrid" | "masonry"))
        }
        Tok::Func(n, a) if &**n == "selector" => selector::parse_list(a).is_some(),
        _ => false,
    })
}

pub fn media_matches(t: &[Tok], m: &Media) -> bool {
    split(t, ',').into_iter().any(|q| condition(q, &|t| match t {
        Tok::Ident(i) => matches!(i.to_ascii_lowercase().as_str(), "all" | "screen"),
        Tok::Block('(', b) => feature(trim(b), m),
        _ => false,
    }))
}

fn px(t: &[Tok]) -> Option<f32> {
    match trim(t) {
        [Tok::Num(n)] => Some(*n),
        [Tok::Dim(n, u)] => Some(match &**u { "px" => *n, "em" | "rem" => n * 16.0, "pt" => n * 4.0 / 3.0, "dppx" | "x" => *n, "dpi" => n / 96.0, "cm" => n * 37.795, _ => return None }),
        [Tok::Func(n, _)] if &**n == "calc" => values::Len::parse(t, &values::Units { em: 16.0, rem: 16.0, vw: 0.0, vh: 0.0 })?.px_only(),
        [Tok::Num(a), Tok::Ws, Tok::Delim('/'), Tok::Ws, Tok::Num(b)] | [Tok::Num(a), Tok::Delim('/'), Tok::Num(b)] => Some(a / b),
        _ => None,
    }
}

fn feature(b: &[Tok], m: &Media) -> bool {
    let value = |name: &str| match name { "width" | "device-width" => m.width, "height" | "device-height" => m.height, "resolution" => 1.0, "aspect-ratio" => m.width / m.height.max(1.0), _ => f32::NAN };
    if let Some(c) = b.iter().position(|t| t.is(':')) {
        let Some(name) = trim(&b[..c]).first().and_then(|t| t.ident()).map(str::to_ascii_lowercase) else { return false };
        let v = trim(&b[c + 1..]);
        let kw = v.first().and_then(|t| t.ident()).unwrap_or("").to_ascii_lowercase();
        if let Some(n) = name.strip_prefix("min-") { return px(v).is_some_and(|x| value(n) >= x); }
        if let Some(n) = name.strip_prefix("max-") { return px(v).is_some_and(|x| value(n) <= x); }
        return match name.as_str() {
            "prefers-color-scheme" => (kw == "dark") == m.dark,
            "prefers-reduced-motion" => kw == "reduce",
            "hover" | "any-hover" => kw == "hover",
            "pointer" | "any-pointer" => kw == "fine",
            "orientation" => (kw == "landscape") == (m.width >= m.height),
            "display-mode" => kw == "browser",
            "scripting" => kw == "enabled",
            "forced-colors" => kw == "none",
            _ => px(v).is_some_and(|x| (value(&name) - x).abs() < 0.01),
        };
    }
    // Range syntax: (width >= 600px), (400px <= width <= 700px)
    if b.iter().any(|t| matches!(t, Tok::Delim('<' | '>' | '='))) {
        let mut sides: Vec<f32> = vec![];
        let mut ops: Vec<(char, bool)> = vec![];
        let mut start = 0;
        let mut i = 0;
        let side = |t: &[Tok]| match trim(t) { [Tok::Ident(n)] => value(&n.to_ascii_lowercase()), t => px(t).unwrap_or(f32::NAN) };
        while i < b.len() {
            if let Tok::Delim(c @ ('<' | '>' | '=')) = b[i] {
                sides.push(side(&b[start..i]));
                let eq = c == '=' || b.get(i + 1).is_some_and(|t| t.is('='));
                if c != '=' && eq { i += 1; }
                ops.push((c, eq));
                start = i + 1;
            }
            i += 1;
        }
        sides.push(side(&b[start..]));
        return ops.iter().enumerate().all(|(i, (c, eq))| {
            let (x, y) = (sides[i], sides[i + 1]);
            match c { '<' => x < y || (*eq && x == y), '>' => x > y || (*eq && x == y), _ => x == y }
        });
    }
    matches!(b.first().and_then(|t| t.ident()), Some("hover" | "any-hover" | "pointer" | "color" | "width" | "height"))
}

#[cfg(test)]
mod tests {
    use super::selector::{parse_list, MatchState};
    use super::*;
    use crate::html::parse_document;

    fn count(html: &str, sel: &str) -> usize {
        let d = parse_document(html);
        let s = parse_list(&tokenize(sel)).unwrap_or_else(|| panic!("invalid {sel}"));
        d.descendants(0).into_iter().filter(|n| s.iter().any(|s| s.matches(&d, *n, &MatchState::default()))).count()
    }

    #[test] fn selectors() {
        let h = "<div id=a class='x y'><p>1<p class=z>2<span data-k='foo-bar'>3</span></div><p>4";
        for (s, n) in [("p", 3), ("div p", 2), ("div > span", 0), ("#a.x.y", 1), ("p + p", 1), ("div ~ p", 1), ("[data-k^=foo]", 1), ("[data-k|=foo]", 1),
            ("p:nth-child(2n+1)", 1), ("p:not(.z)", 2), ("div p, span", 3), (":is(.z, .x) span", 1), ("div:has(> .z)", 1), ("p:last-child", 2), ("p:nth-child(-n + 1)", 1), ("*|*", 99)] {
            if n == 99 { assert!(parse_list(&tokenize(s)).is_none()); continue; }
            assert_eq!(count(h, s), n, "{s}");
        }
    }
    #[test] fn specificity() {
        let s = |t: &str| parse_list(&tokenize(t)).unwrap()[0].specificity;
        assert!(s("#a") > s(".a.b.c") && s(".a") > s("div p a") && s(":where(#a)") == 0 && s(":not(#a)") == s("#a"));
    }
    #[test] fn sheets() {
        let s = parse_sheet("@import 'a.css'; p{color:red;;bad;margin:0 !important} @media print{a{b:c}} @font-face{src:x} b{x:y}");
        assert_eq!((s.rules.len(), s.imports.len()), (3, 1));
        assert_eq!(s.rules[0].decls.len(), 2);
        assert!(s.rules[0].decls[1].important);
        for junk in ["", "}", "a{", "a{b", "a{b:", "@", "/*", "\"", "\\", "a{b:url(", "é{é:é}", &"(".repeat(10_000)] { parse_sheet(junk); }
    }
    #[test] fn font_faces() {
        let s = parse_sheet("@font-face{font-family:'A B';src:url(a.eot);src:local(x),url(a.eot?#iefix) format('embedded-opentype'),url(a.woff2) format('woff2'),url(a.ttf);font-weight:100 900;font-style:italic;unicode-range:U+0000-00FF, U+0131, U+4??,u+1e00-1E9f,U+0025-00FF}\
            @font-face{font-family:C;src:url(data:font/woff2;base64,AAA=);font-weight:bold} @font-face{font-family:D;src:local(d)}");
        assert_eq!(s.fonts.len(), 2);
        assert_eq!(s.fonts[0], FontFace { family: "A B".into(), url: "a.woff2".into(), weight: (100, 900), italic: true, ranges: vec![(0, 0xff), (0x131, 0x131), (0x400, 0x4ff), (0x1e00, 0x1e9f), (0x25, 0xff)] });
        assert_eq!((s.fonts[1].weight, s.fonts[1].ranges.len()), ((700, 700), 0));
    }
    #[test] fn nesting() {
        let s = parse_sheet(".a { color: red; &:hover { color: blue } .b { x: y } @media (min-width: 1px) { z: w } }");
        assert_eq!(s.rules.len(), 4);
        assert_eq!(s.rules[3].media.len(), 1);
    }
    #[test] fn media() {
        let m = Media { width: 800.0, height: 600.0, dark: false };
        for (q, want) in [("screen", true), ("print", false), ("(min-width: 700px)", true), ("(max-width: 700px)", false), ("screen and (min-width:50em)", true),
            ("not print", true), ("(prefers-color-scheme: dark)", false), ("(400px <= width < 800px)", false), ("(width >= 800px)", true), ("print, screen", true), ("not all and (min-width:1px)", false)] {
            assert_eq!(media_matches(&tokenize(q), &m), want, "{q}");
        }
    }
}
