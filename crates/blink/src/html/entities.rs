//! Character references such as `&amp;` and `&#65;`.
#[path = "entity_table.rs"]
mod entity_table;
use entity_table::NAMED;

fn lookup(name: &str) -> Option<&'static (&'static str, &'static str, bool)> {
    NAMED.binary_search_by(|e| e.0.cmp(name)).ok().map(|i| &NAMED[i])
}

fn numeric(n: u32) -> char {
    // Legacy pages use Windows-1252 code points in numeric references.
    const C1: [u32; 32] = [0x20AC, 0x81, 0x201A, 0x192, 0x201E, 0x2026, 0x2020, 0x2021, 0x2C6, 0x2030, 0x160, 0x2039, 0x152, 0x8D, 0x17D, 0x8F,
        0x90, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x2DC, 0x2122, 0x161, 0x203A, 0x153, 0x9D, 0x17E, 0x178];
    let n = if (0x80..0xA0).contains(&n) { C1[(n - 0x80) as usize] } else { n };
    if n == 0 { '\u{fffd}' } else { char::from_u32(n).unwrap_or('\u{fffd}') }
}

/// Replaces character references in `s`.
pub fn decode(s: &str, in_attr: bool) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        if let Some(num) = rest.strip_prefix('#') {
            let (digits, radix) = match num.strip_prefix(['x', 'X']) { Some(h) => (h, 16), None => (num, 10) };
            let len = digits.bytes().take_while(|b| (*b as char).is_digit(radix)).count();
            if len > 0 {
                let n = digits[..len].chars().fold(0u32, |a, c| a.saturating_mul(radix).saturating_add(c.to_digit(radix).unwrap()));
                out.push(numeric(n));
                rest = &digits[len..];
                rest = rest.strip_prefix(';').unwrap_or(rest);
                continue;
            }
        }
        let len = rest.bytes().take_while(|b| b.is_ascii_alphanumeric()).count();
        if rest[len..].starts_with(';') {
            if let Some(e) = lookup(&rest[..len]) { out.push_str(e.1); rest = &rest[len + 1..]; continue; }
        }
        let legacy = (2..=len.min(6)).rev().find_map(|l| lookup(&rest[..l]).filter(|e| e.2).map(|e| (l, e.1)));
        match legacy {
            Some((l, t)) if !(in_attr && (l < len || rest[l..].starts_with('='))) => { out.push_str(t); rest = &rest[l..]; }
            _ => out.push('&'),
        }
    }
    out.push_str(rest);
    out
}
