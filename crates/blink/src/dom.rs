//! An arena-allocated DOM tree.
pub type NodeId = usize;

#[derive(Clone, Debug, Default)]
pub struct Element {
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    /// Live form state, separate from the `value`/`checked` attributes.
    pub value: Option<String>,
    pub checked: Option<bool>,
    pub scroll_top: f32,
    pub popover_open: bool,
    /// The element's shadow root, a `Fragment` listed in `Document::hosts`.
    pub shadow: Option<NodeId>,
}

impl Element {
    pub fn attr(&self, name: &str) -> Option<&str> { self.attrs.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str()) }
    pub fn classes(&self) -> impl Iterator<Item = &str> { self.attr("class").unwrap_or("").split_ascii_whitespace() }
}

#[derive(Clone, Debug)]
pub enum NodeData { Document, Fragment, Doctype(String), Element(Element), Text(String), Comment(String) }

#[derive(Clone, Debug)]
pub struct Node { pub parent: Option<NodeId>, pub children: Vec<NodeId>, pub data: NodeData }

pub struct Document {
    pub nodes: Vec<Node>,
    pub quirks: bool,
    pub version: u64,
    /// Shadow roots and the elements they belong to.
    pub hosts: std::collections::HashMap<NodeId, NodeId>,
    pub changes: Changes,
    /// Bumped when a <style>, <link> or <base> may have changed.
    pub sheets_version: u64,
}

/// A recorded edit, used to restyle and lay out only what it can affect.
#[derive(Clone, Debug)]
pub enum Change {
    /// `old` is kept for `class` and `id` only.
    Attr { node: NodeId, name: String, old: Option<String> },
    /// Live state changed in a way that selectors on the named attributes can see.
    State(NodeId, &'static [&'static str]),
    Children(NodeId),
    /// This node left its place in the tree; it may have been put back elsewhere.
    Moved(NodeId),
    /// The slots of this host's shadow tree changed, so its children may show up elsewhere or not at all.
    Slots(NodeId),
    /// Text inside this element changed.
    Text(NodeId),
}

/// The edits since the last style update.
#[derive(Default)]
pub struct Changes { pub list: Vec<Change>, /// Too much changed to list, or nothing was tracked yet.
    pub everything: bool }

pub const ROOT: NodeId = 0;

pub const VOID: &[&str] = &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr", "bgsound", "frame"];

impl Default for Document { fn default() -> Self { Self::new() } }

impl Document {
    pub fn new() -> Self {
        Document { nodes: vec![Node { parent: None, children: vec![], data: NodeData::Document }], quirks: false, version: 0, hosts: Default::default(), changes: Changes { list: vec![], everything: true }, sheets_version: 0 }
    }
    /// Notes a change below `id` that may involve stylesheets.
    fn touch_sheets(&mut self, id: NodeId) {
        if !self.hosts.is_empty() && !self.changes.everything {
            if let Some(h) = self.shadow_root_of(id).map(|r| self.hosts[&r]) {
                if self.tag(id) == "slot" || self.descendants(id).into_iter().any(|n| self.tag(n) == "slot") { self.touch(h, || Change::Slots(h)); }
            }
        }
        let hit = |d: &Self, n: NodeId| matches!(d.tag(n), "style" | "link" | "base");
        if self.changes.everything || hit(self, id) || self.composed_descendants(id).into_iter().any(|n| hit(self, n)) { self.sheets_version += 1; }
    }
    pub fn create(&mut self, data: NodeData) -> NodeId {
        self.nodes.push(Node { parent: None, children: vec![], data });
        self.nodes.len() - 1
    }
    pub fn create_element(&mut self, tag: &str) -> NodeId {
        self.create(NodeData::Element(Element { tag: tag.to_string(), ..Default::default() }))
    }
    pub fn el(&self, id: NodeId) -> Option<&Element> { match &self.nodes[id].data { NodeData::Element(e) => Some(e), _ => None } }
    pub fn el_mut(&mut self, id: NodeId) -> Option<&mut Element> { match &mut self.nodes[id].data { NodeData::Element(e) => Some(e), _ => None } }
    pub fn tag(&self, id: NodeId) -> &str { self.el(id).map_or("", |e| e.tag.as_str()) }
    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> { self.el(id)?.attr(name) }
    pub fn parent(&self, id: NodeId) -> Option<NodeId> { self.nodes[id].parent }
    pub fn children(&self, id: NodeId) -> &[NodeId] { &self.nodes[id].children }

    /// Records a change that can affect rendering; edits to detached nodes cannot.
    fn touch(&mut self, id: NodeId, change: impl FnOnce() -> Change) {
        if self.changes.everything { self.version += 1; return; }
        if !self.is_connected(id) { return; }
        self.version += 1;
        let c = change();
        let repeat = match (self.changes.list.last(), &c) { (Some(Change::Children(a)), Change::Children(b)) | (Some(Change::Text(a)), Change::Text(b)) => a == b, _ => false };
        if !repeat { self.changes.list.push(c); }
        if self.changes.list.len() > 50_000 { self.changes = Changes { list: vec![], everything: true }; }
    }
    /// Reports a change to a control's live state.
    pub fn touch_state(&mut self, id: NodeId, names: &'static [&'static str]) { self.touch(id, || Change::State(id, names)); }
    pub fn set_value(&mut self, id: NodeId, value: Option<String>) {
        if let Some(e) = self.el_mut(id) { if e.value == value { return; } e.value = value; }
        self.touch_state(id, &["value"]);
    }
    /// Restores a form's controls to their initial state.
    pub fn reset_form(&mut self, form: NodeId) {
        for d in self.descendants(form) {
            let Some(e) = self.el_mut(d) else { continue };
            if e.value.take().is_some() | e.checked.take().is_some() { self.touch_state(d, &["value", "checked"]); }
        }
    }

    pub fn set_attr(&mut self, id: NodeId, name: &str, value: &str) {
        if self.attr(id, name) == Some(value) { return; }
        let old = if matches!(name, "class" | "id") { self.attr(id, name).map(str::to_string) } else { None };
        if matches!(self.tag(id), "style" | "link" | "base") { self.sheets_version += 1; }
        self.touch(id, || Change::Attr { node: id, name: name.to_string(), old });
        if let Some(e) = self.el_mut(id) {
            match e.attrs.iter_mut().find(|(n, _)| n == name) {
                Some(a) => a.1 = value.to_string(),
                None => e.attrs.push((name.to_string(), value.to_string())),
            }
        }
    }
    pub fn remove_attr(&mut self, id: NodeId, name: &str) {
        if self.attr(id, name).is_none() { return; }
        let old = if matches!(name, "class" | "id") { self.attr(id, name).map(str::to_string) } else { None };
        if matches!(self.tag(id), "style" | "link" | "base") { self.sheets_version += 1; }
        self.touch(id, || Change::Attr { node: id, name: name.to_string(), old });
        if let Some(e) = self.el_mut(id) { e.attrs.retain(|(n, _)| n != name); }
    }

    pub fn detach(&mut self, id: NodeId) {
        if let Some(p) = self.nodes[id].parent { self.touch(id, || Change::Moved(id)); self.touch(id, || Change::Children(p)); self.touch_sheets(id); }
        if let Some(p) = self.nodes[id].parent.take() { self.nodes[p].children.retain(|c| *c != id); }
    }
    pub fn is_ancestor(&self, anc: NodeId, mut id: NodeId) -> bool {
        loop {
            if id == anc { return true; }
            match self.composed_parent(id) { Some(p) => id = p, None => return false }
        }
    }
    /// The parent, stepping from a shadow root to its host.
    pub fn composed_parent(&self, id: NodeId) -> Option<NodeId> { self.nodes[id].parent.or_else(|| self.hosts.get(&id).copied()) }

    pub fn attach_shadow(&mut self, host: NodeId) -> NodeId {
        if let Some(r) = self.el(host).and_then(|e| e.shadow) { return r; }
        let r = self.create(NodeData::Fragment);
        if let Some(e) = self.el_mut(host) { e.shadow = Some(r); self.hosts.insert(r, host); self.touch(host, || Change::Children(host)); self.sheets_version += 1; }
        r
    }
    /// The shadow root that contains `id`, if any.
    pub fn shadow_root_of(&self, mut id: NodeId) -> Option<NodeId> {
        while let Some(p) = self.nodes[id].parent { id = p; }
        self.hosts.contains_key(&id).then_some(id)
    }
    /// Light children of the host that a `<slot>` displays.
    pub fn assigned(&self, slot: NodeId) -> Vec<NodeId> {
        let Some(root) = self.shadow_root_of(slot) else { return vec![] };
        let name = self.attr(slot, "name").unwrap_or("");
        self.children(self.hosts[&root]).iter().copied().filter(|c| match &self.nodes[*c].data { NodeData::Element(e) => e.attr("slot").unwrap_or("") == name, NodeData::Text(_) => name.is_empty(), _ => false }).collect()
    }
    /// Children as displayed: shadow content replaces a host's own, and slots show what is assigned to them.
    pub fn flat_children(&self, id: NodeId) -> std::borrow::Cow<'_, [NodeId]> {
        if let Some(e) = self.el(id) {
            if let Some(r) = e.shadow { return self.children(r).into(); }
            if e.tag == "slot" && !self.hosts.is_empty() { let a = self.assigned(id); if !a.is_empty() { return a.into(); } }
        }
        self.children(id).into()
    }
    /// Like `descendants`, but also enters shadow trees.
    pub fn composed_descendants(&self, id: NodeId) -> Vec<NodeId> {
        if self.hosts.is_empty() { return self.descendants(id); }
        let mut out = vec![];
        let mut stack = vec![id];
        while let Some(n) = stack.pop() {
            if n != id { out.push(n); }
            stack.extend(self.nodes[n].children.iter().rev());
            if let Some(r) = self.el(n).and_then(|e| e.shadow) { stack.extend(self.nodes[r].children.iter().rev()); }
        }
        out
    }
    /// Turns `<template shadowrootmode>` into shadow roots.
    pub fn attach_declarative_shadows(&mut self) {
        for t in self.descendants(ROOT) {
            if self.tag(t) != "template" || self.attr(t, "shadowrootmode").is_none() { continue; }
            let Some(host) = self.parent(t).filter(|p| self.el(*p).is_some_and(|e| e.shadow.is_none())) else { continue };
            let r = self.attach_shadow(host);
            for c in self.children(t).to_vec() { self.append(r, c); }
            self.detach(t);
        }
    }
    /// Inserts `child` into `parent` before `before` (or last). Returns false if that would form a cycle.
    pub fn insert(&mut self, parent: NodeId, child: NodeId, before: Option<NodeId>) -> bool {
        if child == ROOT || self.is_ancestor(child, parent) { return false; }
        if before == Some(child) { return true; }
        if matches!(self.nodes[child].data, NodeData::Fragment) {
            for c in self.nodes[child].children.clone() { self.insert(parent, c, before); }
            return true;
        }
        self.detach(child);
        let kids = &mut self.nodes[parent].children;
        let at = before.and_then(|b| kids.iter().position(|c| *c == b)).unwrap_or(kids.len());
        kids.insert(at, child);
        self.nodes[child].parent = Some(parent);
        self.touch(parent, || Change::Children(parent));
        self.touch_sheets(child);
        if self.tag(parent) == "style" { self.sheets_version += 1; }
        true
    }
    pub fn append(&mut self, parent: NodeId, child: NodeId) -> bool { self.insert(parent, child, None) }

    /// Document-order descendants, excluding `id` itself.
    pub fn descendants(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = vec![];
        let mut stack: Vec<NodeId> = self.nodes[id].children.iter().rev().copied().collect();
        while let Some(n) = stack.pop() {
            out.push(n);
            stack.extend(self.nodes[n].children.iter().rev());
        }
        out
    }
    pub fn find_tag(&self, tag: &str) -> Option<NodeId> { self.descendants(ROOT).into_iter().find(|n| self.tag(*n) == tag) }
    pub fn by_id(&self, id: &str) -> Option<NodeId> { self.descendants(ROOT).into_iter().find(|n| self.attr(*n, "id") == Some(id)) }
    pub fn is_connected(&self, id: NodeId) -> bool { self.is_ancestor(ROOT, id) }
    pub fn closest(&self, mut id: NodeId, tags: &[&str]) -> Option<NodeId> {
        loop {
            if tags.contains(&self.tag(id)) { return Some(id); }
            id = self.composed_parent(id)?;
        }
    }

    pub fn text(&self, id: NodeId) -> String {
        match &self.nodes[id].data {
            NodeData::Text(t) | NodeData::Comment(t) => return t.clone(),
            _ => {}
        }
        let mut s = String::new();
        for n in self.descendants(id) { if let NodeData::Text(t) = &self.nodes[n].data { s.push_str(t); } }
        s
    }
    pub fn set_text(&mut self, id: NodeId, text: &str) {
        let leaf = matches!(self.nodes[id].data, NodeData::Text(_) | NodeData::Comment(_));
        let parent = self.nodes[id].parent.unwrap_or(id);
        self.touch(id, || if leaf { Change::Text(parent) } else { Change::Children(id) });
        if leaf { if self.tag(parent) == "style" { self.sheets_version += 1; } } else { self.touch_sheets(id); }
        if let NodeData::Text(t) | NodeData::Comment(t) = &mut self.nodes[id].data { *t = text.to_string(); return; }
        for c in std::mem::take(&mut self.nodes[id].children) { self.nodes[c].parent = None; }
        if !text.is_empty() {
            let t = self.create(NodeData::Text(text.to_string()));
            self.append(id, t);
        }
    }
    pub fn clone_node(&mut self, id: NodeId, deep: bool) -> NodeId {
        let mut data = self.nodes[id].data.clone();
        if let NodeData::Element(e) = &mut data { e.shadow = None; }
        let copy = self.create(data);
        if deep {
            for c in self.nodes[id].children.clone() {
                let k = self.clone_node(c, true);
                self.nodes[k].parent = Some(copy);
                self.nodes[copy].children.push(k);
            }
        }
        copy
    }

    /// The current value of a form control.
    pub fn control_value(&self, id: NodeId) -> String {
        let Some(e) = self.el(id) else { return String::new() };
        match e.tag.as_str() {
            "textarea" => e.value.clone().unwrap_or_else(|| { let t = self.text(id); t.strip_prefix('\n').map(str::to_string).unwrap_or(t) }),
            "select" => self.selected_option(id).map(|o| self.option_value(o)).unwrap_or_default(),
            "option" => self.option_value(id),
            _ => e.value.clone().unwrap_or_else(|| e.attr("value").unwrap_or(
                if matches!(e.attr("type"), Some("checkbox" | "radio")) { "on" } else { "" }).to_string()),
        }
    }
    pub fn option_value(&self, o: NodeId) -> String { self.attr(o, "value").map(str::to_string).unwrap_or_else(|| self.text(o).trim().to_string()) }
    pub fn options(&self, select: NodeId) -> Vec<NodeId> { self.descendants(select).into_iter().filter(|n| self.tag(*n) == "option").collect() }
    pub fn selected_option(&self, select: NodeId) -> Option<NodeId> {
        let opts = self.options(select);
        opts.iter().copied().find(|o| self.el(*o).unwrap().checked == Some(true))
            .or_else(|| opts.iter().copied().find(|o| self.attr(*o, "selected").is_some()))
            .or_else(|| opts.first().copied())
    }
    pub fn is_checked(&self, id: NodeId) -> bool { self.el(id).is_some_and(|e| e.checked.unwrap_or(e.attr("checked").is_some())) }
    pub fn set_checked(&mut self, id: NodeId, on: bool) {
        self.touch_state(id, &["checked"]);
        if on && self.attr(id, "type").is_some_and(|t| t.eq_ignore_ascii_case("radio")) {
            let name = self.attr(id, "name").map(str::to_string);
            let scope = self.closest(id, &["form"]).unwrap_or(ROOT);
            if name.is_some() {
                for n in self.descendants(scope) {
                    if n != id && self.attr(n, "type") == Some("radio") && self.attr(n, "name") == name.as_deref() { self.el_mut(n).unwrap().checked = Some(false); self.touch_state(n, &["checked"]); }
                }
            }
        }
        if let Some(e) = self.el_mut(id) { e.checked = Some(on); }
    }
    /// Shows or hides a `popover` element. Returns false if nothing changed.
    pub fn set_popover(&mut self, id: NodeId, open: bool) -> bool {
        if self.attr(id, "popover").is_none() || self.el(id).is_some_and(|e| e.popover_open == open) { return false; }
        self.touch_state(id, &["popover"]);
        if let Some(e) = self.el_mut(id) { e.popover_open = open; }
        true
    }
    pub fn select_option(&mut self, select: NodeId, option: Option<NodeId>) {
        self.touch_state(select, &["checked", "value"]);
        for o in self.options(select) { self.el_mut(o).unwrap().checked = Some(Some(o) == option); }
    }

    pub fn inner_html(&self, id: NodeId) -> String {
        let mut s = String::new();
        for c in self.children(id) { self.serialize(*c, &mut s); }
        s
    }
    pub fn outer_html(&self, id: NodeId) -> String { let mut s = String::new(); self.serialize(id, &mut s); s }
    fn serialize(&self, id: NodeId, out: &mut String) {
        let esc = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('\u{a0}', "&nbsp;");
        match &self.nodes[id].data {
            NodeData::Text(t) => {
                let raw = self.parent(id).is_some_and(|p| matches!(self.tag(p), "script" | "style" | "xmp" | "iframe" | "noembed" | "noframes"));
                if raw { out.push_str(t) } else { out.push_str(&esc(t)) }
            }
            NodeData::Comment(t) => { out.push_str("<!--"); out.push_str(t); out.push_str("-->"); }
            NodeData::Doctype(n) => { out.push_str("<!DOCTYPE "); out.push_str(n); out.push('>'); }
            NodeData::Element(e) => {
                out.push('<');
                out.push_str(&e.tag);
                for (n, v) in &e.attrs {
                    out.push_str(&format!(" {n}=\"{}\"", v.replace('&', "&amp;").replace('"', "&quot;").replace('\u{a0}', "&nbsp;")));
                }
                out.push('>');
                if VOID.contains(&e.tag.as_str()) { return; }
                for c in self.children(id) { self.serialize(*c, out); }
                out.push_str("</");
                out.push_str(&e.tag);
                out.push('>');
            }
            NodeData::Document | NodeData::Fragment => for c in self.children(id) { self.serialize(*c, out); },
        }
    }
}
