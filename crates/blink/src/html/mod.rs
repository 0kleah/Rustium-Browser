//! HTML parsing: a tokenizer and a tree builder with error recovery.
mod entities;
mod tokenizer;
mod tree;

use crate::dom::{Document, NodeData, NodeId};

pub fn parse_document(src: &str) -> Document {
    let mut doc = Document::new();
    tree::Builder::new(&mut doc, None).run(src);
    doc
}

/// Parses `src` as element contents and returns a fragment node.
pub fn parse_fragment(doc: &mut Document, src: &str) -> NodeId {
    let frag = doc.create(NodeData::Fragment);
    tree::Builder::new(doc, Some(frag)).run(src);
    frag
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::ROOT;
    fn body(src: &str) -> String { let d = parse_document(src); d.inner_html(d.find_tag("body").unwrap()) }

    #[test] fn implied_structure() {
        let d = parse_document("<title>x</title>hi");
        assert_eq!(d.inner_html(ROOT), "<html><head><title>x</title></head><body>hi</body></html>");
        assert!(d.quirks);
        assert!(!parse_document("<!DOCTYPE html><p>a").quirks);
    }
    #[test] fn auto_closing() {
        assert_eq!(body("<p>a<p>b<div>c</div>"), "<p>a</p><p>b</p><div>c</div>");
        assert_eq!(body("<ul><li>a<li>b<ul><li>c</ul></ul>"), "<ul><li>a</li><li>b<ul><li>c</li></ul></li></ul>");
        assert_eq!(body("<dl><dt>a<dd>b<dt>c</dl>"), "<dl><dt>a</dt><dd>b</dd><dt>c</dt></dl>");
        assert_eq!(body("<select><option>a<option>b</select>"), "<select><option>a</option><option>b</option></select>");
    }
    #[test] fn tables() {
        assert_eq!(body("<table><tr><td>a<td>b<tr><td>c</table>"),
            "<table><tbody><tr><td>a</td><td>b</td></tr><tr><td>c</td></tr></tbody></table>");
        assert_eq!(body("<table>oops<tr><td>a</table>"), "oops<table><tbody><tr><td>a</td></tr></tbody></table>");
        assert_eq!(body("<table><tr><td><table><tr><td>x</table>y</table>z"),
            "<table><tbody><tr><td><table><tbody><tr><td>x</td></tr></tbody></table>y</td></tr></tbody></table>z");
    }
    #[test] fn misnested_formatting() {
        assert_eq!(body("<b>1<i>2</b>3</i>4"), "<b>1<i>2</i></b><i>3</i>4");
        assert_eq!(body("<p><b>x<p>y"), "<p><b>x</b></p><p><b>y</b></p>");
        assert_eq!(body("<b>1<p>2</b>3</p>"), "<b>1</b><p><b>2</b>3</p>");
        assert_eq!(body("<a href=1>x<a href=2>y"), "<a href=\"1\">x</a><a href=\"2\">y</a>");
    }
    #[test] fn raw_text_and_entities() {
        let d = parse_document("<script>if (a<b && c) '</div>'</script><p>&lt;&amp;&#65;&#x42;&copy &zzreal; a&b");
        assert_eq!(d.text(d.find_tag("script").unwrap()), "if (a<b && c) '</div>'");
        assert_eq!(d.text(d.find_tag("p").unwrap()), "<&AB\u{a9} &zzreal; a&b");
        let d = parse_document("<a href='?a=1&copy=2&amp;b'>");
        assert_eq!(d.attr(d.find_tag("a").unwrap(), "href"), Some("?a=1&copy=2&b"));
    }
    #[test] fn comments_and_junk() {
        assert_eq!(body("a<!-- x -- y -->b<!bogus>c</nope>d< e"), "a<!-- x -- y -->b<!--bogus-->cd&lt; e");
        for junk in ["<", "<!--", "<a b", "</", "&#xffffffffff;", "<a b=", "<é", "<![CDATA["] { parse_document(junk); }
    }
    #[test] fn deep_nesting_is_bounded() {
        let d = parse_document(&"<div>".repeat(20_000));
        let mut n = d.nodes.len() - 1;
        let mut depth = 0;
        while let Some(p) = d.parent(n) { n = p; depth += 1; }
        assert!(depth <= 520, "{depth}");
    }
    #[test] fn fragments() {
        let mut d = Document::new();
        let f = parse_fragment(&mut d, "<td>1<td>2");
        assert_eq!(d.inner_html(f), "<td>1</td><td>2</td>");
        let f = parse_fragment(&mut d, "<li>a</li>b<script>1</script>");
        assert_eq!(d.inner_html(f), "<li>a</li>b<script>1</script>");
    }
}
