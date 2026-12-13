//! Splits HTML source into tags, text and comments.
use super::entities::decode;

#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    Doctype { name: String, quirks: bool },
    Start { name: String, attrs: Vec<(String, String)>, self_closing: bool },
    End(String),
    Text(String),
    Comment(String),
}

pub struct Tokenizer<'a> { src: &'a str, pos: usize }

impl<'a> Tokenizer<'a> {
    pub fn new(src: &'a str) -> Self { Tokenizer { src, pos: 0 } }
    fn rest(&self) -> &'a str { &self.src[self.pos..] }
    fn peek(&self) -> Option<u8> { self.src.as_bytes().get(self.pos).copied() }
    fn skip_ws(&mut self) { while self.peek().is_some_and(|b| b.is_ascii_whitespace()) { self.pos += 1; } }
    fn take_while(&mut self, f: impl Fn(u8) -> bool) -> &'a str {
        let start = self.pos;
        while self.peek().is_some_and(&f) { self.pos += 1; }
        &self.src[start..self.pos]
    }

    /// Reads raw text up to the matching `</tag`, leaving the end tag unread.
    pub fn raw_text(&mut self, tag: &str, decode_refs: bool) -> String {
        let rest = self.rest();
        let b = rest.as_bytes();
        let mut end = rest.len();
        let mut i = 0;
        while let Some(j) = rest[i..].find("</") {
            let s = i + j + 2;
            let e = s + tag.len();
            if e <= b.len() && b[s..e].eq_ignore_ascii_case(tag.as_bytes()) && b.get(e).is_none_or(|c| c.is_ascii_whitespace() || matches!(c, b'>' | b'/')) {
                end = i + j;
                break;
            }
            i = s;
        }
        self.pos += end;
        if decode_refs { decode(&rest[..end], false) } else { rest[..end].to_string() }
    }
    pub fn take_rest(&mut self) -> String { let s = self.rest().to_string(); self.pos = self.src.len(); s }

    fn until(&mut self, pat: &str) -> &'a str {
        let rest = self.rest();
        match rest.find(pat) {
            Some(i) => { self.pos += i + pat.len(); &rest[..i] }
            None => { self.pos = self.src.len(); rest }
        }
    }

    fn markup(&mut self) -> Token {
        let rest = self.rest();
        if rest.starts_with("<!--") {
            self.pos += 4;
            for short in [">", "->"] { if self.rest().starts_with(short) { self.pos += short.len(); return Token::Comment(String::new()); } }
            return Token::Comment(self.until("-->").to_string());
        }
        if rest.len() >= 9 && rest.as_bytes()[..9].eq_ignore_ascii_case(b"<!doctype") {
            self.pos += 9;
            let body = self.until(">").trim().to_ascii_lowercase();
            let name = body.split_ascii_whitespace().next().unwrap_or("").to_string();
            let old = ["html 3.2", "html 4.0 transitional", "html 4.0 frameset", "html 2.0"].iter().any(|o| body.contains(o))
                || (body.contains("html 4.01") && (body.contains("transitional") || body.contains("frameset")) && !body.contains("http://"));
            return Token::Doctype { quirks: name != "html" || old, name };
        }
        if rest.starts_with("<![CDATA[") { self.pos += 9; return Token::Text(self.until("]]>").to_string()); }
        self.pos += if rest.starts_with("</") || rest.starts_with("<!") { 2 } else { 1 };
        Token::Comment(self.until(">").to_string())
    }

    fn attrs(&mut self) -> (Vec<(String, String)>, bool) {
        let mut attrs: Vec<(String, String)> = vec![];
        loop {
            self.skip_ws();
            match self.peek() {
                None => return (attrs, false),
                Some(b'>') => { self.pos += 1; return (attrs, false); }
                Some(b'/') => {
                    self.pos += 1;
                    if self.peek() == Some(b'>') { self.pos += 1; return (attrs, true); }
                    continue;
                }
                _ => {}
            }
            let start = self.pos;
            if self.peek() == Some(b'=') { self.pos += 1; }
            self.take_while(|b| !b.is_ascii_whitespace() && !matches!(b, b'=' | b'>' | b'/'));
            let name = self.src[start..self.pos].to_ascii_lowercase();
            self.skip_ws();
            let mut value = String::new();
            if self.peek() == Some(b'=') {
                self.pos += 1;
                self.skip_ws();
                value = match self.peek() {
                    Some(q @ (b'"' | b'\'')) => {
                        self.pos += 1;
                        let v = self.take_while(|b| b != q);
                        self.pos = (self.pos + 1).min(self.src.len());
                        decode(v, true)
                    }
                    _ => decode(self.take_while(|b| !b.is_ascii_whitespace() && b != b'>'), true),
                };
            }
            if !attrs.iter().any(|(n, _)| *n == name) { attrs.push((name, value)); }
        }
    }
}

impl Iterator for Tokenizer<'_> {
    type Item = Token;
    fn next(&mut self) -> Option<Token> {
        let rest = self.rest();
        let b = rest.as_bytes();
        if b.is_empty() { return None; }
        if b[0] == b'<' {
            match b.get(1) {
                Some(c) if c.is_ascii_alphabetic() => {
                    self.pos += 1;
                    let name = self.take_while(|b| !b.is_ascii_whitespace() && !matches!(b, b'>' | b'/')).to_ascii_lowercase();
                    let (attrs, self_closing) = self.attrs();
                    return Some(Token::Start { name, attrs, self_closing });
                }
                Some(b'/') if b.get(2).is_some_and(|c| c.is_ascii_alphabetic()) => {
                    self.pos += 2;
                    let name = self.take_while(|b| !b.is_ascii_whitespace() && !matches!(b, b'>' | b'/')).to_ascii_lowercase();
                    self.attrs();
                    return Some(Token::End(name));
                }
                Some(b'!' | b'?') => return Some(self.markup()),
                Some(b'/') if b.len() > 2 => return Some(self.markup()),
                _ => {}
            }
        }
        // Text runs to the next '<' that can start markup.
        let mut i = 1;
        while i < b.len() && !(b[i] == b'<' && b.get(i + 1).is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, b'/' | b'!' | b'?'))) { i += 1; }
        while !rest.is_char_boundary(i) { i += 1; }
        self.pos += i;
        Some(Token::Text(decode(&rest[..i], false)))
    }
}
