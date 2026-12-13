//! Rustium: a JSON reader that creates JavaScript values without going through the script parser.
use crate::{
    Context, JsObject, JsResult, JsString, JsValue, builtins::Array, property::PropertyKey,
};
use rustc_hash::FxHashMap;

/// Deeper input is left to the general parser, which reports its own limits.
const MAX_DEPTH: usize = 1000;

struct Reader<'a> {
    text: &'a str,
    at: usize,
    /// Keys repeat in arrays of records, so their strings are shared.
    keys: FxHashMap<&'a str, PropertyKey>,
}

/// Parses `text`. Returns `None` for anything invalid or unusual, which the caller then handles the slow way.
pub(super) fn parse(text: &str, context: &mut Context) -> JsResult<Option<JsValue>> {
    let mut r = Reader {
        text,
        at: 0,
        keys: FxHashMap::default(),
    };
    let Some(v) = r.value(0, context)? else {
        return Ok(None);
    };
    r.space();
    Ok((r.at == text.len()).then_some(v))
}

impl<'a> Reader<'a> {
    fn peek(&self) -> u8 {
        self.text.as_bytes().get(self.at).copied().unwrap_or(0)
    }
    fn space(&mut self) {
        while matches!(self.peek(), b' ' | b'\n' | b'\r' | b'\t') {
            self.at += 1;
        }
    }
    fn word(&mut self, w: &str) -> bool {
        let ok = self.text[self.at..].starts_with(w);
        if ok {
            self.at += w.len();
        }
        ok
    }

    fn value(&mut self, depth: usize, context: &mut Context) -> JsResult<Option<JsValue>> {
        if depth > MAX_DEPTH {
            return Ok(None);
        }
        self.space();
        Ok(match self.peek() {
            b'"' => match self.string() {
                Some((raw, false)) => Some(JsString::from(raw).into()),
                Some((raw, true)) => unescape(raw).map(|s| JsString::from(&s[..]).into()),
                None => None,
            },
            b'{' => {
                self.at += 1;
                let object = JsObject::with_object_proto(context.intrinsics());
                self.space();
                if self.peek() == b'}' {
                    self.at += 1;
                    return Ok(Some(object.into()));
                }
                loop {
                    self.space();
                    let Some((raw, escaped)) = self.string() else {
                        return Ok(None);
                    };
                    let key = if escaped {
                        let Some(s) = unescape(raw) else {
                            return Ok(None);
                        };
                        PropertyKey::from(JsString::from(&s[..]))
                    } else {
                        self.keys
                            .entry(raw)
                            .or_insert_with(|| PropertyKey::from(JsString::from(raw)))
                            .clone()
                    };
                    self.space();
                    if self.peek() != b':' {
                        return Ok(None);
                    }
                    self.at += 1;
                    let Some(v) = self.value(depth + 1, context)? else {
                        return Ok(None);
                    };
                    object.create_data_property_or_throw(key, v, context)?;
                    self.space();
                    self.at += 1;
                    match self.text.as_bytes().get(self.at - 1) {
                        Some(b',') => {}
                        Some(b'}') => return Ok(Some(object.into())),
                        _ => return Ok(None),
                    }
                }
            }
            b'[' => {
                self.at += 1;
                let mut items = vec![];
                self.space();
                if self.peek() == b']' {
                    self.at += 1;
                    return Ok(Some(Array::create_array_from_list(items, context).into()));
                }
                loop {
                    let Some(v) = self.value(depth + 1, context)? else {
                        return Ok(None);
                    };
                    items.push(v);
                    self.space();
                    self.at += 1;
                    match self.text.as_bytes().get(self.at - 1) {
                        Some(b',') => {}
                        Some(b']') => {
                            return Ok(Some(Array::create_array_from_list(items, context).into()));
                        }
                        _ => return Ok(None),
                    }
                }
            }
            b't' => self.word("true").then(|| true.into()),
            b'f' => self.word("false").then(|| false.into()),
            b'n' => self.word("null").then(JsValue::null),
            _ => self.number(),
        })
    }

    /// Reads a quoted string, returning its raw contents and whether they contain escapes.
    fn string(&mut self) -> Option<(&'a str, bool)> {
        if self.peek() != b'"' {
            return None;
        }
        self.at += 1;
        let (start, mut escaped) = (self.at, false);
        loop {
            match self.text.as_bytes().get(self.at)? {
                b'"' => {
                    self.at += 1;
                    return Some((&self.text[start..self.at - 1], escaped));
                }
                b'\\' => {
                    escaped = true;
                    self.at += 2;
                }
                0..=0x1f => return None,
                _ => self.at += 1,
            }
        }
    }

    fn number(&mut self) -> Option<JsValue> {
        let start = self.at;
        let digits = |r: &mut Self| {
            let from = r.at;
            while r.peek().is_ascii_digit() {
                r.at += 1;
            }
            r.at - from
        };
        if self.peek() == b'-' {
            self.at += 1;
        }
        let leading_zero = self.peek() == b'0';
        let n = digits(self);
        if n == 0 || (leading_zero && n > 1) {
            return None;
        }
        let mut whole = true;
        if self.peek() == b'.' {
            whole = false;
            self.at += 1;
            if digits(self) == 0 {
                return None;
            }
        }
        if matches!(self.peek(), b'e' | b'E') {
            whole = false;
            self.at += 1;
            if matches!(self.peek(), b'+' | b'-') {
                self.at += 1;
            }
            if digits(self) == 0 {
                return None;
            }
        }
        let t = &self.text[start..self.at];
        if whole && t != "-0" {
            if let Ok(i) = t.parse::<i32>() {
                return Some(i.into());
            }
        }
        t.parse::<f64>().ok().map(JsValue::from)
    }
}

/// Resolves the escapes in a string's raw contents. `None` if one is invalid.
fn unescape(raw: &str) -> Option<Vec<u16>> {
    let mut out = Vec::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(i) = rest.find('\\') {
        out.extend(rest[..i].encode_utf16());
        let c = *rest.as_bytes().get(i + 1)?;
        let mut used = 2;
        out.push(match c {
            b'"' | b'\\' | b'/' => u16::from(c),
            b'b' => 8,
            b'f' => 12,
            b'n' => 10,
            b'r' => 13,
            b't' => 9,
            b'u' => {
                let hex = rest.get(i + 2..i + 6)?;
                if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return None;
                }
                used = 6;
                u16::from_str_radix(hex, 16).ok()?
            }
            _ => return None,
        });
        rest = &rest[i + used..];
    }
    out.extend(rest.encode_utf16());
    Some(out)
}
