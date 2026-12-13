//! Mouse and keyboard handling inside a page.
use crate::{quote, Event, Tab};
use blink::dom::{NodeId, ROOT};
use blink::style::Cursor;
use gfx::Rect;
use url::Url;

#[derive(Default)]
pub(crate) struct InputState { pub scrolled: bool, pub jumped: bool, down: Option<NodeId>, focus_value: String, mouse: (f32, f32) }

/// An open drop-down list.
#[derive(Clone, Debug)]
pub struct Popup { pub select: NodeId, pub rect: Rect, pub options: Vec<(NodeId, String)>, pub selected: Option<usize> }

#[derive(Clone, Debug, PartialEq)]
pub enum Key { Text(String), Backspace, Delete, Left, Right, Up, Down, Home, End, Enter, Tab(bool), Escape, PageUp, PageDown }

impl Key {
    fn name(&self) -> (&str, u32) {
        match self {
            Key::Text(t) => (t, t.chars().next().map_or(0, |c| c.to_ascii_uppercase() as u32)), Key::Backspace => ("Backspace", 8), Key::Delete => ("Delete", 46), Key::Left => ("ArrowLeft", 37), Key::Right => ("ArrowRight", 39), Key::Up => ("ArrowUp", 38), Key::Down => ("ArrowDown", 40),
            Key::Home => ("Home", 36), Key::End => ("End", 35), Key::Enter => ("Enter", 13), Key::Tab(_) => ("Tab", 9), Key::Escape => ("Escape", 27), Key::PageUp => ("PageUp", 33), Key::PageDown => ("PageDown", 34),
        }
    }
}

impl Tab {
    fn hit(&self, x: f32, y: f32) -> Option<NodeId> { self.frame.borrow().node_at(x, y + self.scroll, (0.0, self.scroll)) }
    fn mouse_init(&self, x: f32, y: f32) -> String { format!("{{\"bubbles\":true,\"cancelable\":true,\"clientX\":{x},\"clientY\":{y},\"pageX\":{x},\"pageY\":{}}}", y + self.scroll) }

    /// Moves the pointer (viewport coordinates). Returns the cursor and the link under it.
    pub fn mouse_move(&mut self, x: f32, y: f32) -> (Cursor, Option<Url>) {
        self.input.mouse = (x, y);
        let n = self.hit(x, y);
        let old = std::mem::replace(&mut self.frame.borrow_mut().state.hover, n);
        if old != n {
            let init = self.mouse_init(x, y);
            if let Some(o) = old { self.fire(Some(o), "mouseout", &init); }
            if let Some(n) = n { self.fire(Some(n), "mouseover", &init); }
        }
        let Some(n) = n else { return (Cursor::Default, None) };
        let f = self.frame.borrow();
        let link = f.link_at(n).map(|l| l.1);
        let cursor = match f.cursor(n) { Cursor::Auto if link.is_some() => Cursor::Pointer, Cursor::Auto => Cursor::Default, c => c };
        (cursor, link)
    }
    pub fn mouse_leave(&mut self) { self.frame.borrow_mut().state.hover = None; }

    pub fn mouse_down(&mut self, x: f32, y: f32) {
        if self.popup.take().is_some() { return; }
        let n = self.hit(x, y);
        self.input.down = n;
        self.frame.borrow_mut().state.active = n;
        let init = self.mouse_init(x, y);
        if let Some(n) = n { if !self.fire(Some(n), "mousedown", &init) { return; } }
        let target = n.and_then(|n| self.focusable(n));
        self.set_focus(target);
        if let Some(t) = target { if self.frame.borrow().is_text_field(t) { self.caret_from_point(t, x, y); } }
    }

    /// Releases the button. `new_tab` opens a clicked link in another tab.
    pub fn mouse_up(&mut self, x: f32, y: f32, new_tab: bool) {
        let n = self.hit(x, y);
        self.frame.borrow_mut().state.active = None;
        let down = self.input.down.take();
        let Some(n) = n else { return };
        let init = self.mouse_init(x, y);
        self.fire(Some(n), "mouseup", &init);
        // A click needs press and release on the same element or a shared ancestor.
        let Some(d) = down else { return };
        let target = { let f = self.frame.borrow(); let mut t = Some(n); while let Some(c) = t { if f.doc.is_ancestor(c, d) { break; } t = f.doc.parent(c); } t };
        let Some(t) = target.filter(|t| *t != ROOT) else { return };
        if self.disabled(t) { return; }
        if self.fire(Some(t), "click", &init) { self.activate(t, new_tab); }
    }

    fn disabled(&self, n: NodeId) -> bool { let f = self.frame.borrow(); f.doc.closest(n, &["button", "input", "select", "textarea"]).is_some_and(|c| f.doc.attr(c, "disabled").is_some()) }

    /// Carries out the default action of a click.
    pub(crate) fn activate(&mut self, n: NodeId, new_tab: bool) {
        let (t, tag) = {
            let f = self.frame.borrow();
            let Some(t) = f.doc.closest(n, &["a", "area", "button", "input", "select", "label", "summary"]) else { return };
            (t, f.doc.tag(t).to_string())
        };
        let ty = self.frame.borrow().doc.attr(t, "type").unwrap_or("").to_ascii_lowercase();
        match tag.as_str() {
            "a" | "area" => {
                let Some((url, blank)) = ({ let f = self.frame.borrow(); f.link_at(t).map(|l| (l.1, f.doc.attr(t, "target").is_some_and(|v| v.eq_ignore_ascii_case("_blank")))) }) else { return };
                if (new_tab || blank) && url.scheme() != "javascript" { let from = self.url(); self.events.push(Event::OpenTab(url, from)); } else { self.follow(url, false); }
            }
            "label" => {
                let c = { let f = self.frame.borrow(); match f.doc.attr(t, "for") { Some(i) => f.doc.by_id(i), None => f.doc.descendants(t).into_iter().find(|d| matches!(f.doc.tag(*d), "input" | "select" | "textarea" | "button")) } };
                let Some(c) = c.filter(|c| !self.disabled(*c)) else { return };
                self.set_focus(Some(c));
                if self.fire(Some(c), "click", "{\"bubbles\":true,\"cancelable\":true}") && self.frame.borrow().doc.tag(c) != "label" { self.activate(c, false); }
            }
            "summary" => {
                let d = self.frame.borrow().doc.parent(t).filter(|p| self.frame.borrow().doc.tag(*p) == "details");
                if let Some(d) = d {
                    { let mut f = self.frame.borrow_mut(); if f.doc.attr(d, "open").is_some() { f.doc.remove_attr(d, "open"); } else { f.doc.set_attr(d, "open", ""); } }
                    self.fire(Some(d), "toggle", "{}");
                }
            }
            "select" => {
                let p = {
                    let f = self.frame.borrow();
                    let r = f.rect_of(t).unwrap_or_default();
                    let sel = f.doc.selected_option(t);
                    let options: Vec<_> = f.doc.options(t).into_iter().filter(|o| f.doc.attr(*o, "disabled").is_none()).map(|o| (o, f.doc.attr(o, "label").map(str::to_string).unwrap_or_else(|| f.doc.text(o).split_whitespace().collect::<Vec<_>>().join(" ")))).collect();
                    Popup { select: t, rect: r.offset(0.0, -self.scroll), selected: options.iter().position(|o| Some(o.0) == sel), options }
                };
                if !p.options.is_empty() { self.popup = Some(p); }
            }
            "input" if matches!(ty.as_str(), "checkbox" | "radio") => {
                { let mut f = self.frame.borrow_mut(); let on = ty == "radio" || !f.doc.is_checked(t); if ty == "radio" && f.doc.is_checked(t) { return; } f.doc.set_checked(t, on); }
                self.changed(t);
            }
            "button" | "input" => {
                let kind = if tag == "button" && !matches!(ty.as_str(), "button" | "reset") { "submit" } else { ty.as_str() };
                let pop = { let f = self.frame.borrow(); f.doc.attr(t, "popovertarget").and_then(|i| f.doc.by_id(i)).map(|p| (p, f.doc.attr(t, "popovertargetaction").unwrap_or("toggle").to_string())) };
                if let Some((p, action)) = pop {
                    let mut f = self.frame.borrow_mut();
                    let open = match action.as_str() { "show" => true, "hide" => false, _ => !f.doc.el(p).is_some_and(|e| e.popover_open) };
                    f.doc.set_popover(p, open);
                    return;
                }
                let form = self.form_of(t);
                match (kind, form) {
                    ("submit" | "image", Some(f)) => self.submit(f, Some(t), true),
                    ("reset", Some(form)) => {
                        let mut f = self.frame.borrow_mut();
                        f.doc.version += 1;
                        for d in f.doc.descendants(form) { if let Some(e) = f.doc.el_mut(d) { e.value = None; e.checked = None; } }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn form_of(&self, n: NodeId) -> Option<NodeId> { let f = self.frame.borrow(); match f.doc.attr(n, "form") { Some(i) => f.doc.by_id(i), None => f.doc.closest(n, &["form"]) } }
    fn changed(&mut self, n: NodeId) { self.fire(Some(n), "input", "{\"bubbles\":true}"); self.fire(Some(n), "change", "{\"bubbles\":true}"); }

    /// Picks an entry of the open drop-down list, or closes it with `None`.
    pub fn choose(&mut self, i: Option<usize>) {
        let Some(p) = self.popup.take() else { return };
        let Some((o, _)) = i.and_then(|i| p.options.get(i)) else { return };
        if self.frame.borrow().doc.selected_option(p.select) == Some(*o) { return; }
        self.frame.borrow_mut().doc.select_option(p.select, Some(*o));
        self.changed(p.select);
    }

    fn focusable(&self, n: NodeId) -> Option<NodeId> {
        let f = self.frame.borrow();
        let mut c = Some(n);
        while let Some(x) = c {
            if let Some(e) = f.doc.el(x) {
                if matches!(e.tag.as_str(), "input" | "select" | "textarea" | "button") { return e.attr("disabled").is_none().then_some(x); }
                if e.attr("tabindex").is_some() || (e.tag == "a" && e.attr("href").is_some()) { return Some(x); }
            }
            c = f.doc.parent(x);
        }
        None
    }

    pub(crate) fn set_focus(&mut self, n: Option<NodeId>) {
        let old = self.frame.borrow().state.focus;
        if old == n { return; }
        if let Some(o) = old {
            let edited = { let f = self.frame.borrow(); f.is_text_field(o) && f.doc.control_value(o) != self.input.focus_value };
            self.frame.borrow_mut().state.focus = None;
            if edited { self.fire(Some(o), "change", "{\"bubbles\":true}"); }
            self.fire(Some(o), "blur", "{}");
            self.fire(Some(o), "focusout", "{\"bubbles\":true}");
        }
        let Some(n) = n else { return };
        {
            let mut f = self.frame.borrow_mut();
            f.state.focus = Some(n);
            if f.is_text_field(n) { self.input.focus_value = f.doc.control_value(n); f.caret = self.input.focus_value.chars().count(); }
        }
        self.fire(Some(n), "focus", "{}");
        self.fire(Some(n), "focusin", "{\"bubbles\":true}");
    }

    fn caret_from_point(&mut self, n: NodeId, x: f32, y: f32) {
        let mut f = self.frame.borrow_mut();
        f.update();
        let (px, py) = (x, y + self.scroll);
        let value = f.doc.control_value(n);
        let Some(root) = &f.root else { return };
        let Some((b, bx, by)) = root.find(n, root.x, root.y) else { return };
        let scrolled = f.doc.el(n).map_or(0.0, |e| e.scroll_top);
        let (lx, ly) = (px - bx, py - by + scrolled);
        // Walk the text line by line, tracking how many characters precede each one.
        let chars: Vec<char> = value.chars().collect();
        let mut at = chars.len();
        let mut i = 0;
        for fr in &b.frags {
            let blink::layout::Frag::Text { text, style, rect, .. } = fr else { continue };
            while i < chars.len() && chars[i] == '\n' { i += 1; }
            let len = text.chars().count();
            if ly < rect.bottom() || fr_is_last(b, fr) {
                let mut w = rect.x;
                at = i + len;
                for (k, c) in text.chars().enumerate() {
                    let cw = gfx::font::measure(&style.font(), style.i.font_size, c.encode_utf8(&mut [0; 4]));
                    if lx < w + cw / 2.0 { at = i + k; break; }
                    w += cw;
                }
                break;
            }
            i += len;
        }
        f.caret = at.min(chars.len());
    }

    /// Scrolls by `dy` pixels, preferring a scrollable element under the pointer.
    pub fn wheel(&mut self, dy: f32) {
        let (x, y) = self.input.mouse;
        if let Some(n) = self.hit(x, y) { if self.frame.borrow_mut().scroll_element(n, dy) { return; } }
        self.popup = None;
        self.scroll_to(self.scroll + dy);
    }

    /// Text that pasting or typing goes into, if a text field has focus.
    pub fn editing(&self) -> bool { let f = self.frame.borrow(); f.state.focus.is_some_and(|n| f.is_text_field(n)) }
    pub fn focused_value(&self) -> Option<String> {
        let f = self.frame.borrow();
        let n = f.state.focus.filter(|n| f.is_text_field(*n))?;
        // Passwords must not reach the clipboard.
        (!f.doc.attr(n, "type").is_some_and(|t| t.eq_ignore_ascii_case("password"))).then(|| f.doc.control_value(n))
    }

    pub fn key(&mut self, k: Key) {
        if let Some(p) = &mut self.popup {
            let n = p.options.len();
            match k {
                Key::Up => p.selected = Some(p.selected.unwrap_or(0).saturating_sub(1)),
                Key::Down => p.selected = Some(p.selected.map_or(0, |i| (i + 1).min(n - 1))),
                Key::Enter => { let s = p.selected; self.choose(s); }
                _ => self.popup = None,
            }
            return;
        }
        let focus = self.frame.borrow().state.focus;
        let target = focus.or_else(|| self.frame.borrow().doc.find_tag("body"));
        let (name, code) = k.name();
        let init = format!("{{\"bubbles\":true,\"cancelable\":true,\"key\":{},\"code\":{},\"keyCode\":{code},\"which\":{code}}}", quote(name), quote(name));
        if target.is_some() && !self.fire(target, "keydown", &init) { return; }
        self.default_key(&k, focus);
        if target.is_some() { self.fire(target, "keyup", &init); }
    }

    fn default_key(&mut self, k: &Key, focus: Option<NodeId>) {
        let line = 48.0;
        if let Key::Tab(back) = k { self.focus_next(*back); return; }
        let Some(n) = focus.filter(|n| self.frame.borrow().is_text_field(*n)) else {
            match (k, focus) {
                (Key::Enter, Some(n)) => { if self.fire(Some(n), "click", "{\"bubbles\":true,\"cancelable\":true}") { self.activate(n, false); } }
                (Key::Text(t), Some(n)) if t == " " && !matches!(self.frame.borrow().doc.tag(n), "a") => { if self.fire(Some(n), "click", "{\"bubbles\":true,\"cancelable\":true}") { self.activate(n, false); } }
                (Key::Up, _) => self.scroll_to(self.scroll - line),
                (Key::Down, _) => self.scroll_to(self.scroll + line),
                (Key::PageUp, _) => self.scroll_to(self.scroll - self.viewport.1 * 0.9),
                (Key::PageDown, _) => self.scroll_to(self.scroll + self.viewport.1 * 0.9),
                (Key::Text(t), _) if t == " " => self.scroll_to(self.scroll + self.viewport.1 * 0.9),
                (Key::Home, _) => self.scroll_to(0.0),
                (Key::End, _) => self.scroll_to(f32::MAX),
                (Key::Escape, _) => self.set_focus(None),
                _ => {}
            }
            return;
        };
        let (mut v, mut c, area, max) = {
            let f = self.frame.borrow();
            let v: Vec<char> = f.doc.control_value(n).chars().collect();
            let c = f.caret.min(v.len());
            (v, c, f.doc.tag(n) == "textarea", f.doc.attr(n, "maxlength").and_then(|m| m.parse::<usize>().ok()).unwrap_or(usize::MAX))
        };
        let start = v[..c].iter().rposition(|x| *x == '\n').map_or(0, |i| i + 1);
        let end = v[c..].iter().position(|x| *x == '\n').map_or(v.len(), |i| c + i);
        let mut edited = false;
        match k {
            Key::Text(t) => for ch in t.chars().filter(|x| !x.is_control() || (*x == '\n' && area)) { if v.len() >= max { break; } v.insert(c, ch); c += 1; edited = true; },
            Key::Enter if area => { v.insert(c, '\n'); c += 1; edited = true; }
            Key::Enter => { self.implicit_submit(n); return; }
            Key::Backspace if c > 0 => { c -= 1; v.remove(c); edited = true; }
            Key::Delete if c < v.len() => { v.remove(c); edited = true; }
            Key::Left => c = c.saturating_sub(1),
            Key::Right => c = (c + 1).min(v.len()),
            Key::Home => c = start,
            Key::End => c = end,
            Key::Up if start > 0 => { let p = v[..start - 1].iter().rposition(|x| *x == '\n').map_or(0, |i| i + 1); c = (p + (c - start)).min(start - 1); }
            Key::Down if end < v.len() => { let e = v[end + 1..].iter().position(|x| *x == '\n').map_or(v.len(), |i| end + 1 + i); c = (end + 1 + (c - start)).min(e); }
            Key::Escape => { self.set_focus(None); return; }
            _ => {}
        }
        {
            let mut f = self.frame.borrow_mut();
            f.caret = c;
            if edited { f.doc.version += 1; f.doc.el_mut(n).unwrap().value = Some(v.into_iter().collect()); }
        }
        if edited { self.fire(Some(n), "input", "{\"bubbles\":true}"); }
    }

    /// Enter in a text field submits its form through the form's first submit button.
    fn implicit_submit(&mut self, n: NodeId) {
        let Some(form) = self.form_of(n) else { return };
        let button = { let f = self.frame.borrow(); f.doc.descendants(form).into_iter().find(|d| match f.doc.tag(*d) { "button" => !matches!(f.doc.attr(*d, "type"), Some("button" | "reset")), "input" => matches!(f.doc.attr(*d, "type"), Some("submit" | "image")), _ => false }) };
        match button {
            Some(b) => if !self.disabled(b) && self.fire(Some(b), "click", "{\"bubbles\":true,\"cancelable\":true}") { self.submit(form, Some(b), true); },
            None => self.submit(form, None, true),
        }
    }

    fn focus_next(&mut self, back: bool) {
        let next = {
            let mut f = self.frame.borrow_mut();
            f.update();
            let mut v: Vec<NodeId> = f.doc.descendants(ROOT).into_iter().filter(|n| {
                let Some(e) = f.doc.el(*n) else { return false };
                let natural = (matches!(e.tag.as_str(), "input" | "select" | "textarea" | "button") && e.attr("disabled").is_none() && e.attr("type") != Some("hidden")) || (e.tag == "a" && e.attr("href").is_some());
                let index = e.attr("tabindex").and_then(|t| t.parse::<i32>().ok());
                index.map_or(natural, |i| i >= 0) && f.rect_of(*n).is_some()
            }).collect();
            if back { v.reverse(); }
            let at = f.state.focus.and_then(|c| v.iter().position(|n| *n == c));
            let n = v.get(at.map_or(0, |i| i + 1)).or(v.first()).copied();
            n.map(|n| (n, f.rect_of(n).unwrap_or_default()))
        };
        let Some((n, r)) = next else { return };
        self.set_focus(Some(n));
        if r.y < self.scroll || r.bottom() > self.scroll + self.viewport.1 { self.scroll_to(r.y - self.viewport.1 / 3.0); }
    }
}

fn fr_is_last(b: &blink::layout::LBox, f: &blink::layout::Frag) -> bool { b.frags.last().is_some_and(|l| std::ptr::eq(l, f)) }
