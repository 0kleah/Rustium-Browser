//! Turns tokens into a DOM tree, recovering from malformed markup.
use super::tokenizer::{Token, Tokenizer};
use crate::dom::{Document, Element, NodeData, NodeId, ROOT, VOID};

/// Elements nested deeper than this are attached to the deepest allowed ancestor.
const MAX_DEPTH: usize = 512;

const HEAD_TAGS: &[&str] = &["base", "link", "meta", "title", "script", "style", "noscript", "template", "bgsound", "noframes"];
const FORMATTING: &[&str] = &["a", "b", "big", "code", "em", "font", "i", "nobr", "s", "small", "strike", "strong", "tt", "u"];
const CLOSES_P: &[&str] = &["address", "article", "aside", "blockquote", "center", "details", "dialog", "dir", "div", "dl", "fieldset", "figcaption",
    "figure", "footer", "form", "h1", "h2", "h3", "h4", "h5", "h6", "header", "hgroup", "hr", "li", "dd", "dt", "listing", "main", "menu", "nav", "ol",
    "p", "plaintext", "pre", "search", "section", "summary", "table", "ul", "xmp"];
const SCOPE_STOP: &[&str] = &["applet", "caption", "html", "table", "td", "th", "marquee", "object", "template", "foreignobject"];
const SPECIAL: &[&str] = &["address", "article", "aside", "blockquote", "body", "button", "caption", "center", "col", "colgroup", "dd", "details", "dir",
    "div", "dl", "dt", "fieldset", "figcaption", "figure", "footer", "form", "h1", "h2", "h3", "h4", "h5", "h6", "head", "header", "hgroup", "html", "iframe",
    "li", "listing", "main", "marquee", "menu", "nav", "object", "ol", "p", "pre", "section", "select", "summary", "table", "tbody", "td", "template",
    "textarea", "tfoot", "th", "thead", "tr", "ul"];
const HEADINGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];
const TABLE_CTX: &[&str] = &["table", "tbody", "tfoot", "thead", "tr"];

enum Fmt { Marker, El(NodeId) }

pub struct Builder<'d> {
    doc: &'d mut Document,
    open: Vec<NodeId>,
    formatting: Vec<Fmt>,
    head: Option<NodeId>,
    body: Option<NodeId>,
    html: Option<NodeId>,
    fragment: bool,
    form: Option<NodeId>,
}

impl<'d> Builder<'d> {
    /// `fragment` is the node that receives the content when parsing a fragment.
    pub fn new(doc: &'d mut Document, fragment: Option<NodeId>) -> Self {
        let mut b = Builder { doc, open: vec![], formatting: vec![], head: None, body: None, html: None, fragment: fragment.is_some(), form: None };
        if let Some(f) = fragment { b.open.push(f); b.html = Some(f); b.body = Some(f); }
        b
    }

    fn tag(&self, id: NodeId) -> &str { self.doc.tag(id) }
    fn cur(&self) -> NodeId { self.open.last().copied().unwrap_or(ROOT) }
    fn cur_tag(&self) -> &str { self.doc.tag(self.cur()) }
    fn is_open(&self, tag: &str) -> bool { self.open.iter().any(|n| self.tag(*n) == tag) }
    fn in_foreign(&self) -> bool {
        self.open.iter().rev().map(|n| self.tag(*n)).find(|t| matches!(*t, "svg" | "math" | "foreignobject" | "desc")).is_some_and(|t| matches!(t, "svg" | "math"))
    }

    fn in_scope(&self, tags: &[&str], extra_stop: &[&str]) -> bool {
        for n in self.open.iter().rev() {
            let t = self.tag(*n);
            if tags.contains(&t) { return true; }
            if SCOPE_STOP.contains(&t) || extra_stop.contains(&t) { return false; }
        }
        false
    }
    fn pop_until(&mut self, tags: &[&str]) {
        while self.open.len() > 1 { let n = self.open.pop().unwrap(); if tags.contains(&self.tag(n)) { break; } }
    }
    fn pop_to_context(&mut self, tags: &[&str]) {
        while self.open.len() > 1 && !tags.contains(&self.cur_tag()) && self.cur_tag() != "html" { self.open.pop(); }
    }
    fn imply_end(&mut self, except: &str) {
        while self.open.len() > 1 && matches!(self.cur_tag(), "dd" | "dt" | "li" | "optgroup" | "option" | "p" | "rb" | "rp" | "rt" | "rtc") && self.cur_tag() != except { self.open.pop(); }
    }
    fn close_p(&mut self) { if self.in_scope(&["p"], &["button"]) { self.imply_end("p"); self.pop_until(&["p"]); } }

    /// Where new content goes; content misplaced inside a table goes in front of it.
    fn place(&self, foster: bool) -> (NodeId, Option<NodeId>) {
        if foster && TABLE_CTX.contains(&self.cur_tag()) {
            if let Some(i) = self.open.iter().rposition(|n| self.tag(*n) == "table") {
                if let Some(p) = self.doc.parent(self.open[i]) { return (p, Some(self.open[i])); }
                if i > 0 { return (self.open[i - 1], None); }
            }
        }
        (self.open[self.open.len().clamp(1, MAX_DEPTH) - 1], None)
    }
    fn insert_node(&mut self, node: NodeId, foster: bool) {
        if self.open.is_empty() { self.doc.append(ROOT, node); return; }
        let (p, before) = self.place(foster);
        self.doc.insert(p, node, before);
    }
    fn element(&mut self, name: &str, attrs: Vec<(String, String)>) -> NodeId {
        self.doc.create(NodeData::Element(Element { tag: name.to_string(), attrs, ..Default::default() }))
    }
    fn push(&mut self, name: &str, attrs: Vec<(String, String)>, foster: bool) -> NodeId {
        let n = self.element(name, attrs);
        self.insert_node(n, foster);
        self.open.push(n);
        n
    }
    fn ensure_html(&mut self) {
        if self.html.is_none() {
            let n = self.element("html", vec![]);
            self.doc.append(ROOT, n);
            self.open = vec![n];
            self.html = Some(n);
        }
    }
    fn ensure_head(&mut self) {
        self.ensure_html();
        if self.head.is_none() && !self.fragment { self.head = Some(self.push("head", vec![], false)); }
    }
    fn ensure_body(&mut self) {
        if self.body.is_some() { return; }
        self.ensure_head();
        self.open.truncate(1);
        self.body = Some(self.push("body", vec![], false));
    }
    fn in_head(&self) -> bool { self.body.is_none() }

    fn text(&mut self, t: &str) {
        if t.is_empty() { return; }
        let blank = t.bytes().all(|b| b.is_ascii_whitespace());
        if self.in_head() {
            if blank { return; }
            self.ensure_body();
        }
        if TABLE_CTX.contains(&self.cur_tag()) && blank { return; }
        if !blank { self.reconstruct(); }
        let (p, before) = self.place(true);
        let kids = self.doc.children(p);
        let prev = match before { Some(b) => kids.iter().position(|c| *c == b).and_then(|i| i.checked_sub(1)).map(|i| kids[i]), None => kids.last().copied() };
        if let Some(NodeData::Text(s)) = prev.map(|n| &mut self.doc.nodes[n].data) { s.push_str(t); return; }
        let n = self.doc.create(NodeData::Text(t.to_string()));
        self.doc.insert(p, n, before);
    }

    /// Reopens formatting elements that were closed implicitly, e.g. `<p><b>x<p>y`.
    fn reconstruct(&mut self) {
        let mut i = self.formatting.len();
        while i > 0 {
            match &self.formatting[i - 1] { Fmt::El(n) if !self.open.contains(n) => i -= 1, _ => break }
        }
        for k in i..self.formatting.len() {
            if let Fmt::El(n) = self.formatting[k] {
                let c = self.doc.clone_node(n, false);
                self.insert_node(c, true);
                self.open.push(c);
                self.formatting[k] = Fmt::El(c);
            }
        }
    }
    fn fmt_pos(&self, node: NodeId) -> Option<usize> { self.formatting.iter().rposition(|f| matches!(f, Fmt::El(n) if *n == node)) }
    fn find_fmt(&self, tag: &str) -> Option<NodeId> {
        for f in self.formatting.iter().rev() {
            match f { Fmt::Marker => return None, Fmt::El(n) if self.tag(*n) == tag => return Some(*n), _ => {} }
        }
        None
    }
    fn clear_to_marker(&mut self) { while let Some(f) = self.formatting.pop() { if matches!(f, Fmt::Marker) { break; } } }

    /// Repairs misnested formatting such as `<b>1<p>2</b>3</p>` (the "adoption agency").
    fn adopt(&mut self, tag: &str) {
        for _ in 0..8 {
            let Some(fe) = self.find_fmt(tag) else { self.generic_end(tag); return };
            let Some(fi) = self.open.iter().position(|n| *n == fe) else { self.formatting.remove(self.fmt_pos(fe).unwrap()); return };
            if !self.in_scope(&[tag], &[]) { return; }
            let Some(bi) = (fi + 1..self.open.len()).find(|i| SPECIAL.contains(&self.tag(self.open[*i]))) else {
                self.open.truncate(fi);
                self.formatting.remove(self.fmt_pos(fe).unwrap());
                return;
            };
            let block = self.open[bi];
            let common = if fi > 0 { self.open[fi - 1] } else { ROOT };
            let mut bookmark = self.fmt_pos(fe).unwrap();
            let mut last = block;
            let mut i = bi;
            let mut count = 0;
            while i > fi + 1 {
                i -= 1;
                count += 1;
                let node = self.open[i];
                let Some(p) = self.fmt_pos(node) else { self.open.remove(i); continue };
                if count > 3 {
                    self.formatting.remove(p);
                    if p < bookmark { bookmark -= 1; }
                    self.open.remove(i);
                    continue;
                }
                let c = self.doc.clone_node(node, false);
                self.formatting[p] = Fmt::El(c);
                self.open[i] = c;
                if last == block { bookmark = p + 1; }
                self.doc.append(c, last);
                last = c;
            }
            let table = if TABLE_CTX.contains(&self.tag(common)) {
                let t = self.open.iter().rposition(|n| self.tag(*n) == "table").map(|i| self.open[i]);
                t.and_then(|t| self.doc.parent(t).map(|p| (p, t)))
            } else { None };
            match table {
                Some((p, t)) => { self.doc.insert(p, last, Some(t)); }
                None => { self.doc.append(common, last); }
            }
            let c = self.doc.clone_node(fe, false);
            for k in self.doc.children(block).to_vec() { self.doc.append(c, k); }
            self.doc.append(block, c);
            let old = self.fmt_pos(fe).unwrap();
            self.formatting.remove(old);
            if old < bookmark { bookmark -= 1; }
            self.formatting.insert(bookmark.min(self.formatting.len()), Fmt::El(c));
            self.open.retain(|n| *n != fe);
            let at = self.open.iter().position(|n| *n == block).unwrap() + 1;
            self.open.insert(at, c);
        }
    }
    fn generic_end(&mut self, tag: &str) {
        for i in (1..self.open.len()).rev() {
            let t = self.tag(self.open[i]);
            if t == tag { self.open.truncate(i); return; }
            if SPECIAL.contains(&t) { return; }
        }
    }

    pub fn run(mut self, src: &str) {
        // Newlines are normalised before tokenising; a leading BOM is dropped.
        let src = src.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n").replace('\0', "");
        let mut tk = Tokenizer::new(&src);
        if !self.fragment { self.doc.quirks = true; }
        let mut skip_newline = false;
        while let Some(t) = tk.next() {
            let skip = std::mem::take(&mut skip_newline);
            match t {
                Token::Doctype { name, quirks } => if self.html.is_none() {
                    self.doc.quirks = quirks;
                    let n = self.doc.create(NodeData::Doctype(name));
                    self.doc.append(ROOT, n);
                },
                Token::Comment(c) => {
                    let n = self.doc.create(NodeData::Comment(c));
                    self.insert_node(n, false);
                }
                Token::Text(s) => self.text(if skip { s.strip_prefix('\n').unwrap_or(&s) } else { &s }),
                Token::End(n) => self.end(&n),
                Token::Start { name, attrs, self_closing } => {
                    let name = if name == "image" { "img".to_string() } else { name };
                    self.start(&name, attrs, self_closing);
                    if self.cur_tag() != name || self.in_foreign() { continue; }
                    let raw = match name.as_str() {
                        "script" | "style" | "xmp" | "iframe" | "noembed" | "noframes" => Some(false),
                        "title" | "textarea" => Some(true),
                        _ => None,
                    };
                    if let Some(refs) = raw {
                        let t = tk.raw_text(&name, refs);
                        if !t.is_empty() {
                            let n = self.doc.create(NodeData::Text(t));
                            let p = self.cur();
                            self.doc.append(p, n);
                        }
                    } else if name == "plaintext" {
                        let t = tk.take_rest();
                        self.text(&t);
                    }
                    skip_newline = matches!(name.as_str(), "pre" | "listing");
                }
            }
        }
        if !self.fragment { self.ensure_body(); }
    }

    fn start(&mut self, name: &str, attrs: Vec<(String, String)>, self_closing: bool) {
        if self.in_foreign() {
            // HTML block content ends a foreign subtree.
            if CLOSES_P.contains(&name) || matches!(name, "body" | "img" | "span" | "br" | "head") {
                while self.in_foreign() && self.open.len() > 1 { self.open.pop(); }
            } else {
                self.push(name, attrs, false);
                if self_closing { self.open.pop(); }
                return;
            }
        }
        match name {
            "html" | "body" => {
                if self.fragment { return; }
                if name == "html" { self.ensure_html(); } else { self.ensure_body(); }
                let n = if name == "html" { self.html } else { self.body }.unwrap();
                for (k, v) in attrs { if self.doc.attr(n, &k).is_none() { self.doc.set_attr(n, &k, &v); } }
                return;
            }
            "head" => {
                if self.in_head() {
                    self.ensure_head();
                    if let Some(h) = self.head { for (k, v) in attrs { self.doc.set_attr(h, &k, &v); } }
                }
                return;
            }
            "frameset" | "frame" => return,
            _ => {}
        }
        if self.in_head() {
            if HEAD_TAGS.contains(&name) || self.is_open("noscript") || self.is_open("template") {
                self.ensure_head();
                self.push(name, attrs, false);
                if VOID.contains(&name) { self.open.pop(); }
                return;
            }
            self.ensure_body();
        }
        if self.cur_tag() == "option" && matches!(name, "option" | "optgroup") { self.open.pop(); }
        if self.cur_tag() == "optgroup" && name == "optgroup" { self.open.pop(); }

        match name {
            "caption" | "colgroup" | "tbody" | "thead" | "tfoot" => {
                if self.is_open("table") { self.pop_to_context(&["table"]); self.formatting_boundary(); }
                else if !self.fragment { return; }
                self.push(name, attrs, false);
                if name == "caption" { self.formatting.push(Fmt::Marker); }
                return;
            }
            "tr" => {
                if self.is_open("table") {
                    self.pop_to_context(&["table", "tbody", "thead", "tfoot"]);
                    self.formatting_boundary();
                    if self.cur_tag() == "table" { self.push("tbody", vec![], false); }
                } else if !self.fragment { return; }
                self.push(name, attrs, false);
                return;
            }
            "td" | "th" => {
                if self.is_open("table") {
                    self.pop_to_context(&["table", "tbody", "thead", "tfoot", "tr"]);
                    self.formatting_boundary();
                    if self.cur_tag() == "table" { self.push("tbody", vec![], false); }
                    if self.cur_tag() != "tr" { self.push("tr", vec![], false); }
                } else if self.fragment {
                    if let Some(i) = self.open.iter().rposition(|n| matches!(self.tag(*n), "td" | "th")) { self.open.truncate(i); self.formatting_boundary(); }
                } else { return; }
                self.push(name, attrs, false);
                self.formatting.push(Fmt::Marker);
                return;
            }
            "col" => {
                if self.is_open("table") && self.cur_tag() != "colgroup" { self.pop_to_context(&["table"]); self.push("colgroup", vec![], false); }
                self.push(name, attrs, false);
                self.open.pop();
                return;
            }
            "table" if self.cur_tag() == "table" => { self.open.pop(); }
            "form" => {
                if self.form.is_some_and(|f| self.open.contains(&f)) { return; }
                self.close_p();
                let in_table = TABLE_CTX.contains(&self.cur_tag());
                let n = self.push(name, attrs, false);
                self.form = Some(n);
                // `<table><form><tr>` is common; the form must not swallow the rows.
                if in_table { self.open.pop(); }
                return;
            }
            "input" if TABLE_CTX.contains(&self.cur_tag()) && attrs.iter().any(|(k, v)| k == "type" && v.eq_ignore_ascii_case("hidden")) => {
                self.push(name, attrs, false);
                self.open.pop();
                return;
            }
            "script" | "style" | "template" | "link" | "meta" => {
                self.push(name, attrs, false);
                if VOID.contains(&name) { self.open.pop(); }
                return;
            }
            _ => {}
        }

        if CLOSES_P.contains(&name) && !(name == "table" && self.doc.quirks) { self.close_p(); }
        match name {
            "li" | "dd" | "dt" => {
                let same: &[&str] = if name == "li" { &["li"] } else { &["dd", "dt"] };
                for i in (1..self.open.len()).rev() {
                    let t = self.tag(self.open[i]).to_string();
                    if same.contains(&t.as_str()) { self.open.truncate(i); break; }
                    if SPECIAL.contains(&t.as_str()) && !matches!(t.as_str(), "address" | "div" | "p") { break; }
                }
            }
            "button" if self.in_scope(&["button"], &[]) => { self.imply_end(""); self.pop_until(&["button"]); }
            "rb" | "rt" | "rp" | "rtc" => self.imply_end("rtc"),
            "a" => if let Some(a) = self.find_fmt("a") {
                self.adopt("a");
                if let Some(p) = self.fmt_pos(a) { self.formatting.remove(p); }
                self.open.retain(|n| *n != a);
            },
            "nobr" if self.in_scope(&["nobr"], &[]) => self.adopt("nobr"),
            _ if HEADINGS.contains(&name) && HEADINGS.contains(&self.cur_tag()) => { self.open.pop(); }
            _ => {}
        }
        if !CLOSES_P.contains(&name) { self.reconstruct(); }
        let n = self.push(name, attrs, true);
        if VOID.contains(&name) || (self_closing && matches!(name, "svg" | "math")) { self.open.pop(); }
        else if FORMATTING.contains(&name) { self.formatting.push(Fmt::El(n)); }
        else if matches!(name, "button" | "object" | "marquee" | "applet") { self.formatting.push(Fmt::Marker); }
    }

    /// Drops formatting entries of cells and captions that are no longer open.
    fn formatting_boundary(&mut self) {
        let cells = self.open.iter().filter(|n| matches!(self.tag(**n), "td" | "th" | "caption" | "button" | "object" | "marquee" | "applet")).count();
        while self.formatting.iter().filter(|f| matches!(f, Fmt::Marker)).count() > cells { self.clear_to_marker(); }
    }

    fn end(&mut self, name: &str) {
        if self.in_foreign() && self.open.iter().rev().take_while(|n| self.tag(**n) != "foreignobject").any(|n| self.tag(*n) == name) {
            while self.open.len() > 1 { let n = self.open.pop().unwrap(); if self.tag(n) == name { break; } }
            return;
        }
        if self.in_head() {
            if name == "head" { self.open.truncate(1); }
            else if matches!(name, "body" | "html" | "br") { self.ensure_body(); if name == "br" { self.start("br", vec![], false); } }
            else if let Some(i) = self.open.iter().rposition(|n| self.tag(*n) == name) { if i > 1 { self.open.truncate(i); } }
            return;
        }
        match name {
            "html" | "body" | "head" => {}
            "br" => self.start("br", vec![], false),
            "p" => {
                if !self.in_scope(&["p"], &["button"]) { self.start("p", vec![], false); }
                self.close_p();
            }
            "li" => if self.in_scope(&["li"], &["ol", "ul"]) { self.imply_end("li"); self.pop_until(&["li"]); },
            "dd" | "dt" => if self.in_scope(&[name], &[]) { self.imply_end(name); self.pop_until(&[name]); },
            "table" | "tbody" | "thead" | "tfoot" | "tr" | "td" | "th" | "caption" => {
                // Only elements of the innermost table may be closed.
                let inner = self.open.iter().rposition(|n| self.tag(*n) == "table").unwrap_or(0);
                if let Some(i) = self.open.iter().rposition(|n| self.tag(*n) == name) {
                    if i >= inner.max(1) { self.open.truncate(i); self.formatting_boundary(); }
                }
            }
            "form" => {
                let f = self.form.take();
                if let Some(i) = f.and_then(|f| self.open.iter().position(|n| *n == f)) {
                    self.imply_end("");
                    if i < self.open.len() { self.open.remove(i); }
                }
            }
            _ if FORMATTING.contains(&name) => self.adopt(name),
            _ if HEADINGS.contains(&name) => if self.in_scope(HEADINGS, &[]) { self.imply_end(""); self.pop_until(HEADINGS); },
            "button" | "object" | "marquee" | "applet" => if self.in_scope(&[name], &[]) { self.pop_until(&[name]); self.clear_to_marker(); },
            _ if SPECIAL.contains(&name) || CLOSES_P.contains(&name) => if self.in_scope(&[name], &[]) { self.imply_end(name); self.pop_until(&[name]); },
            _ => self.generic_end(name),
        }
    }
}
