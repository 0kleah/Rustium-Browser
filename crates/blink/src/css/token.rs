//! CSS tokenizer. Blocks and functions are matched into nested component values.
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Ident(Rc<str>),
    AtWord(Rc<str>),
    /// (name, is a valid identifier)
    Hash(Rc<str>),
    Str(Rc<str>),
    Url(Rc<str>),
    Num(f32),
    Pct(f32),
    Dim(f32, Rc<str>),
    Func(Rc<str>, Rc<Vec<Tok>>),
    /// `(`, `[` or `{` with its contents.
    Block(char, Rc<Vec<Tok>>),
    Delim(char),
    Ws,
}

impl Tok {
    pub fn ident(&self) -> Option<&str> { match self { Tok::Ident(s) => Some(s), _ => None } }
    pub fn is(&self, c: char) -> bool { matches!(self, Tok::Delim(d) if *d == c) }
}

/// Returns a shared copy of a name. Stylesheets repeat the same few thousand names endlessly.
pub fn intern(s: &str) -> Rc<str> {
    thread_local!(static NAMES: std::cell::RefCell<std::collections::HashSet<Rc<str>>> = Default::default());
    if s.len() > 40 { return s.into(); }
    NAMES.with_borrow_mut(|n| {
        if let Some(r) = n.get(s) { return r.clone(); }
        // Drop names that no stylesheet uses any more before the table gets large.
        if n.len() == n.capacity() && n.len() > 4096 { n.retain(|r| Rc::strong_count(r) > 1); }
        let r: Rc<str> = s.into();
        n.insert(r.clone());
        r
    })
}

struct Lexer<'a> { s: &'a [u8], src: &'a str, i: usize, depth: usize, in_range: bool }

pub fn tokenize(src: &str) -> Vec<Tok> { Lexer { s: src.as_bytes(), src, i: 0, depth: 0, in_range: false }.list(None) }

fn name_start(b: u8) -> bool { b.is_ascii_alphabetic() || b == b'_' || b >= 0x80 }
fn name_char(b: u8) -> bool { name_start(b) || b.is_ascii_digit() || b == b'-' }

impl Lexer<'_> {
    fn at(&self, k: usize) -> u8 { self.s.get(self.i + k).copied().unwrap_or(0) }

    fn list(&mut self, close: Option<u8>) -> Vec<Tok> {
        let mut out = vec![];
        self.depth += 1;
        while self.i < self.s.len() {
            if Some(self.at(0)) == close { self.i += 1; break; }
            if let Some(t) = self.next() {
                if t == Tok::Ws && matches!(out.last(), Some(Tok::Ws)) { continue; }
                out.push(t);
            }
        }
        self.depth -= 1;
        out.shrink_to_fit();
        out
    }

    fn starts_ident(&self, k: usize) -> bool {
        match self.at(k) {
            b'-' => name_start(self.at(k + 1)) || self.at(k + 1) == b'-' || (self.at(k + 1) == b'\\' && self.at(k + 2) != b'\n'),
            b'\\' => self.at(k + 1) != b'\n' && self.i + k + 1 < self.s.len(),
            b => name_start(b),
        }
    }
    fn starts_num(&self) -> bool {
        let k = matches!(self.at(0), b'+' | b'-') as usize;
        self.at(k).is_ascii_digit() || (self.at(k) == b'.' && self.at(k + 1).is_ascii_digit())
    }

    fn escape(&mut self, out: &mut String) {
        // Called just after the backslash.
        let len = (0..6).take_while(|k| self.at(*k).is_ascii_hexdigit()).count();
        if len > 0 {
            let n = u32::from_str_radix(&self.src[self.i..self.i + len], 16).unwrap_or(0);
            out.push(if n == 0 { '\u{fffd}' } else { char::from_u32(n).unwrap_or('\u{fffd}') });
            self.i += len;
            if self.at(0).is_ascii_whitespace() { self.i += 1; }
        } else if let Some(c) = self.src[self.i..].chars().next() {
            out.push(c);
            self.i += c.len_utf8();
        }
    }
    fn name(&mut self) -> String {
        let mut out = String::new();
        loop {
            let start = self.i;
            while self.i < self.s.len() && name_char(self.s[self.i]) { self.i += 1; }
            out.push_str(&self.src[start..self.i]);
            if self.at(0) == b'\\' && self.at(1) != b'\n' && self.i + 1 < self.s.len() { self.i += 1; self.escape(&mut out); } else { return out; }
        }
    }
    fn string(&mut self, q: u8) -> String {
        let mut out = String::new();
        self.i += 1;
        while self.i < self.s.len() {
            let start = self.i;
            while self.i < self.s.len() && self.s[self.i] != q && self.s[self.i] != b'\\' && self.s[self.i] != b'\n' { self.i += 1; }
            out.push_str(&self.src[start..self.i]);
            match self.at(0) {
                b'\\' => { self.i += 1; if self.at(0) == b'\n' { self.i += 1; } else { self.escape(&mut out); } }
                b'\n' => return out,
                _ => { self.i = (self.i + 1).min(self.s.len()); return out; }
            }
        }
        out
    }
    fn number(&mut self) -> f32 {
        let start = self.i;
        if matches!(self.at(0), b'+' | b'-') { self.i += 1; }
        while self.at(0).is_ascii_digit() { self.i += 1; }
        if self.at(0) == b'.' && self.at(1).is_ascii_digit() { self.i += 1; while self.at(0).is_ascii_digit() { self.i += 1; } }
        if matches!(self.at(0), b'e' | b'E') && (self.at(1).is_ascii_digit() || (matches!(self.at(1), b'+' | b'-') && self.at(2).is_ascii_digit())) {
            self.i += 2;
            while self.at(0).is_ascii_digit() { self.i += 1; }
        }
        self.src[start..self.i].parse().unwrap_or(0.0)
    }
    fn block(&mut self, close: u8) -> Rc<Vec<Tok>> {
        // Hostile input can nest without limit; give up on anything absurd.
        if self.depth > 64 { self.i = self.s.len(); return Rc::new(vec![]); }
        Rc::new(self.list(Some(close)))
    }

    fn next(&mut self) -> Option<Tok> {
        let b = self.at(0);
        if b.is_ascii_whitespace() { while self.at(0).is_ascii_whitespace() { self.i += 1; } return Some(Tok::Ws); }
        if b == b'/' && self.at(1) == b'*' {
            self.i = self.src[self.i + 2..].find("*/").map_or(self.s.len(), |e| self.i + e + 4);
            return None;
        }
        if self.src[self.i..].starts_with("<!--") { self.i += 4; return None; }
        if self.src[self.i..].starts_with("-->") { self.i += 3; return None; }
        if b == b'"' || b == b'\'' { return Some(Tok::Str(self.string(b).into())); }
        if matches!(b, b';' | b'}') { self.in_range = false; }
        // `U+0025-00FF` only means a range inside unicode-range; `u+a` is also a valid selector.
        if self.in_range && matches!(b, b'u' | b'U') && self.at(1) == b'+' {
            let start = self.i;
            self.i += 2;
            while self.at(0).is_ascii_hexdigit() || matches!(self.at(0), b'?' | b'-') { self.i += 1; }
            return Some(Tok::Ident(self.src[start..self.i].into()));
        }
        if self.starts_num() {
            let n = self.number();
            if self.at(0) == b'%' { self.i += 1; return Some(Tok::Pct(n)); }
            if self.starts_ident(0) { return Some(Tok::Dim(n, intern(&self.name().to_ascii_lowercase()))); }
            return Some(Tok::Num(n));
        }
        if b == b'#' && (name_char(self.at(1)) || self.at(1) == b'\\') { self.i += 1; return Some(Tok::Hash(intern(&self.name()))); }
        if b == b'@' && self.starts_ident(1) { self.i += 1; return Some(Tok::AtWord(intern(&self.name().to_ascii_lowercase()))); }
        if self.starts_ident(0) {
            let n = self.name();
            if n.eq_ignore_ascii_case("unicode-range") { self.in_range = true; }
            if self.at(0) != b'(' { return Some(Tok::Ident(intern(&n))); }
            self.i += 1;
            let lower = n.to_ascii_lowercase();
            if lower == "url" {
                while self.at(0).is_ascii_whitespace() { self.i += 1; }
                let u = if matches!(self.at(0), b'"' | b'\'') { self.string(self.at(0)) } else {
                    let mut u = String::new();
                    while self.i < self.s.len() && self.at(0) != b')' && !self.at(0).is_ascii_whitespace() {
                        if self.at(0) == b'\\' { self.i += 1; self.escape(&mut u); continue; }
                        let c = self.src[self.i..].chars().next().unwrap();
                        u.push(c);
                        self.i += c.len_utf8();
                    }
                    u
                };
                while self.i < self.s.len() && self.at(0) != b')' { self.i += 1; }
                self.i = (self.i + 1).min(self.s.len());
                return Some(Tok::Url(u.into()));
            }
            return Some(Tok::Func(intern(&lower), self.block(b')')));
        }
        self.i += 1;
        Some(match b {
            b'(' => Tok::Block('(', self.block(b')')),
            b'[' => Tok::Block('[', self.block(b']')),
            b'{' => Tok::Block('{', self.block(b'}')),
            _ => Tok::Delim(b as char),
        })
    }
}

/// Splits on a top-level delimiter and trims whitespace from each part.
pub fn split(toks: &[Tok], d: char) -> Vec<&[Tok]> { toks.split(|t| t.is(d)).map(trim).collect() }

pub fn trim(mut t: &[Tok]) -> &[Tok] {
    while let [Tok::Ws, r @ ..] = t { t = r; }
    while let [r @ .., Tok::Ws] = t { t = r; }
    t
}

/// Turns tokens back into CSS text, for `getPropertyValue` and custom properties.
pub fn to_css(toks: &[Tok]) -> String {
    let mut s = String::new();
    for t in toks {
        match t {
            Tok::Ident(i) => s.push_str(i),
            Tok::AtWord(i) => { s.push('@'); s.push_str(i) }
            Tok::Hash(i) => { s.push('#'); s.push_str(i) }
            Tok::Str(i) => { s.push('"'); s.push_str(&i.replace('"', "\\\"")); s.push('"') }
            Tok::Url(i) => { s.push_str("url(\""); s.push_str(i); s.push_str("\")") }
            Tok::Num(n) => s.push_str(&n.to_string()),
            Tok::Pct(n) => { s.push_str(&n.to_string()); s.push('%') }
            Tok::Dim(n, u) => { s.push_str(&n.to_string()); s.push_str(u) }
            Tok::Func(n, a) => { s.push_str(n); s.push('('); s.push_str(&to_css(a)); s.push(')') }
            Tok::Block(c, a) => { s.push(*c); s.push_str(&to_css(a)); s.push(match c { '(' => ')', '[' => ']', _ => '}' }) }
            Tok::Delim(c) => s.push(*c),
            Tok::Ws => s.push(' '),
        }
    }
    s
}
