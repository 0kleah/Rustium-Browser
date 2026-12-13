//! The browser window: owns the tabs and routes operating system events.
use crate::profile::{display, parse_address, Profile};
use crate::ui::{Chrome, Editor, TabInfo, Target, TOP};
use blink::style::Cursor;
use compositor::Canvas;
use content::{Event, Key, Shared, Tab};
use gfx::{Color, Rect};
use std::cell::RefCell;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key as WKey, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Window, WindowId};

type Surface = softbuffer::Surface<Rc<Window>, Rc<Window>>;

const ZOOMS: [f32; 11] = [0.5, 0.67, 0.75, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 3.0];

struct App {
    window: Option<Rc<Window>>,
    surface: Option<Surface>,
    canvas: Canvas,
    shared: Rc<Shared>,
    profile: Rc<RefCell<Profile>>,
    tabs: Vec<Tab>,
    active: usize,
    start: Option<String>,
    address: Editor,
    suggestion: Option<String>,
    notice: Option<String>,
    status: Option<String>,
    hover: Target,
    popup_first: usize,
    mouse: (f32, f32),
    mods: ModifiersState,
    zoom: usize,
    /// Dragging the page scrollbar: pointer offset within the thumb.
    drag: Option<f32>,
    title: String,
    dirty: bool,
}

pub fn run(start: Option<String>) -> Result<(), String> {
    let el = EventLoop::<()>::with_user_event().build().map_err(|e| e.to_string())?;
    let proxy = el.create_proxy();
    let profile = Rc::new(RefCell::new(Profile::load()));
    let p = profile.clone();
    let shared = Shared::new(Arc::new(move || { let _ = proxy.send_event(()); }), Box::new(move |u| p.borrow().page(u)));
    let mut app = App {
        window: None, surface: None, canvas: Canvas::new(1, 1), shared, profile, tabs: vec![], active: 0, start, address: Editor::default(), suggestion: None, notice: None, status: None, hover: Target::None, popup_first: 0,
        mouse: (0.0, 0.0), mods: ModifiersState::empty(), zoom: 4, drag: None, title: String::new(), dirty: true,
    };
    el.run_app(&mut app).map_err(|e| e.to_string())
}

impl App {
    fn scale(&self) -> f32 { self.window.as_ref().map_or(1.0, |w| w.scale_factor() as f32) }
    fn zoomed(&self) -> f32 { ZOOMS[self.zoom] }
    /// Window size in logical pixels.
    fn size(&self) -> (f32, f32) { let s = self.window.as_ref().map(|w| w.inner_size()).unwrap_or_default(); (s.width as f32 / self.scale(), s.height as f32 / self.scale()) }
    /// Page area in page pixels.
    fn viewport(&self) -> (f32, f32) { let (w, h) = self.size(); ((w / self.zoomed()).max(50.0), ((h - TOP) / self.zoomed()).max(50.0)) }
    fn tab(&mut self) -> &mut Tab { &mut self.tabs[self.active] }
    /// The pointer in page viewport coordinates.
    fn page_pos(&self) -> (f32, f32) { (self.mouse.0 / self.zoomed(), (self.mouse.1 - TOP) / self.zoomed()) }

    fn chrome(&self) -> Chrome<'_> {
        let (w, h) = self.size();
        let t = &self.tabs[self.active];
        let z = self.zoomed();
        Chrome {
            w, h, scale: self.scale(), tabs: self.tabs.iter().map(|t| TabInfo { title: t.title(), loading: t.loading() }).collect(), active: self.active, address: &self.address, suggestion: self.suggestion.as_deref(),
            back: t.can_go(-1), forward: t.can_go(1), bookmarked: self.profile.borrow().is_bookmarked(&t.url()), insecure: t.url().scheme() == "http", notice: self.notice.as_deref(), status: self.status.as_deref(),
            popup: t.popup.as_ref().map(|p| (Rect::new(p.rect.x * z, p.rect.y * z + TOP, p.rect.w * z, p.rect.h * z), p.options.iter().map(|o| o.1.clone()).collect(), p.selected)),
            popup_first: self.popup_first, hover: self.hover,
        }
    }

    fn new_tab(&mut self, url: Option<(Url, Option<Url>)>, focus: bool) {
        let mut t = Tab::new(self.shared.clone(), self.viewport());
        let blank = url.is_none();
        match url {
            Some((u, Some(from))) => t.open_from(u, from),
            Some((u, None)) => t.open(u),
            None => t.open(Url::parse("rustium://newtab").unwrap()),
        }
        let at = if self.tabs.is_empty() { 0 } else { self.active + 1 };
        self.tabs.insert(at, t);
        if focus { self.switch(at); }
        if blank { self.address.set(String::new()); self.address.focus(); }
        self.dirty = true;
    }
    fn switch(&mut self, i: usize) { self.active = i.min(self.tabs.len() - 1); let v = self.viewport(); self.tab().resize(v); self.address.focused = false; self.status = None; self.sync_address(); self.dirty = true; }
    fn close(&mut self, i: usize, el: &ActiveEventLoop) {
        self.tabs.remove(i);
        if self.tabs.is_empty() { el.exit(); return; }
        let next = if self.active > i || self.active >= self.tabs.len() { self.active - 1 } else { self.active };
        self.switch(next);
    }
    fn sync_address(&mut self) {
        self.suggestion = None;
        if !self.address.focused { let u = self.tabs[self.active].shown_url(); self.address.set(display(u.as_str())); }
    }
    fn blur_address(&mut self) { self.address.focused = false; self.sync_address(); self.dirty = true; }
    fn go(&mut self, text: &str) {
        let Some(u) = parse_address(text) else { return };
        self.tab().open(u);
        self.blur_address();
    }
    fn toggle_bookmark(&mut self) { let (u, t) = (self.tabs[self.active].url(), self.tabs[self.active].title()); self.profile.borrow_mut().toggle_bookmark(&u, &t); self.dirty = true; }
    fn set_zoom(&mut self, z: usize) { self.zoom = z.min(ZOOMS.len() - 1); let v = self.viewport(); self.tab().resize(v); self.dirty = true; }

    /// Lets every tab make progress; returns when to wake next.
    fn pump(&mut self) -> Option<Instant> {
        let mut next: Option<Instant> = None;
        let mut open = vec![];
        for i in 0..self.tabs.len() {
            let loading = self.tabs[i].loading();
            let changed = self.tabs[i].update();
            if changed && i == self.active || loading != self.tabs[i].loading() { self.dirty = true; }
            for e in self.tabs[i].take_events() {
                match e {
                    Event::OpenTab(u, from) => open.push((u, from)),
                    Event::Alert(m) => { self.notice = Some(format!("{} says: {m}", self.tabs[i].url().host_str().unwrap_or("This page"))); self.dirty = true; }
                    Event::Committed => { if i == self.active { self.sync_address(); self.status = None; } self.dirty = true; }
                    Event::Console(..) => {}
                }
            }
            // Record the visit once the title is known.
            if loading && !self.tabs[i].loading() { let (u, t) = (self.tabs[i].url(), self.tabs[i].title()); self.profile.borrow_mut().visit(&u, &t); }
            if let Some(w) = self.tabs[i].wake_at() { next = Some(next.map_or(w, |n| n.min(w))); }
        }
        if open.len() > 3 { open.truncate(3); } // A page cannot flood the window with tabs.
        for (u, from) in open { self.new_tab(Some((u, Some(from))), true); }
        next
    }

    fn scrollbar(&self) -> Option<(Rect, f32)> {
        let t = &self.tabs[self.active];
        let max = t.max_scroll();
        if max <= 0.0 { return None; }
        let (w, h) = self.size();
        let track = h - TOP;
        let view = track / self.zoomed();
        let th = (track * view / (view + max)).max(32.0).min(track);
        Some((Rect::new(w - 11.0, TOP + t.scroll / max * (track - th), 9.0, th), max / (track - th).max(1.0)))
    }

    fn draw(&mut self) {
        let Some(w) = self.window.clone() else { return };
        let s = w.inner_size();
        let (Some(pw), Some(ph)) = (NonZeroU32::new(s.width), NonZeroU32::new(s.height)) else { return };
        if (self.canvas.w, self.canvas.h) != (s.width as usize, s.height as usize) { self.canvas = Canvas::new(s.width as usize, s.height as usize); }
        let scale = self.scale();
        let mut c = std::mem::replace(&mut self.canvas, Canvas::new(0, 0));
        c.clear(Color::WHITE);
        gfx::picture::begin_frame();
        {
            let t = &self.tabs[self.active];
            let f = t.frame.borrow();
            let view = Rect::new(0.0, TOP * scale, s.width as f32, (s.height as f32 - TOP * scale).max(0.0));
            c.draw(&f.list.items, view, (0.0, t.scroll), scale * self.zoomed());
        }
        self.tabs[self.active].decode(std::mem::take(&mut c.missing));
        if let Some((r, _)) = self.scrollbar() { c.fill(Rect::new(r.x * scale, r.y * scale, r.w * scale, r.h * scale), Color::rgba(90, 70, 60, if self.drag.is_some() { 170 } else { 100 }), [4.5 * scale; 4]); }
        self.chrome().draw(&mut c);
        if let Some(sf) = &mut self.surface {
            if sf.resize(pw, ph).is_ok() { if let Ok(mut b) = sf.buffer_mut() { if b.len() == c.px.len() { b.copy_from_slice(&c.px); let _ = b.present(); } } }
        }
        self.canvas = c;
        let title = format!("{} - Rustium", self.tabs[self.active].title());
        if title != self.title { w.set_title(&title); self.title = title; }
    }

    fn moved(&mut self) {
        if let Some(off) = self.drag {
            if let Some((_, ratio)) = self.scrollbar() { let y = (self.mouse.1 - TOP - off) * ratio; self.tab().scroll_to(y); self.dirty = true; }
            return;
        }
        let t = self.chrome().target(self.mouse.0, self.mouse.1);
        if t != self.hover { self.hover = t; self.dirty = true; }
        let mut cursor = CursorIcon::Default;
        let mut status = None;
        if t == Target::Page {
            let (x, y) = self.page_pos();
            let (c, link) = self.tab().mouse_move(x, y);
            cursor = match c { Cursor::Pointer => CursorIcon::Pointer, Cursor::Text => CursorIcon::Text, _ => CursorIcon::Default };
            status = link.map(|l| l.to_string());
        } else {
            self.tab().mouse_leave();
            if t == Target::Address { cursor = CursorIcon::Text; }
        }
        if status != self.status { self.status = status; self.dirty = true; }
        if let Some(w) = &self.window { w.set_cursor(cursor); }
    }

    fn pressed(&mut self, b: MouseButton, el: &ActiveEventLoop) {
        self.dirty = true;
        let t = self.chrome().target(self.mouse.0, self.mouse.1);
        if b == MouseButton::Middle {
            match t { Target::Tab(i) | Target::CloseTab(i) => self.close(i, el), Target::Page => { let (x, y) = self.page_pos(); self.tab().mouse_down(x, y); } _ => {} }
            return;
        }
        match b { MouseButton::Back => { self.tab().go(-1); return; } MouseButton::Forward => { self.tab().go(1); return; } MouseButton::Left => {} _ => return }
        if t != Target::Address && self.address.focused { self.blur_address(); }
        if !matches!(t, Target::Option(_) | Target::Page) { self.tab().choose(None); }
        match t {
            Target::Tab(i) => self.switch(i),
            Target::CloseTab(i) => self.close(i, el),
            Target::NewTab => self.new_tab(None, true),
            Target::Back => self.tab().go(-1),
            Target::Forward => self.tab().go(1),
            Target::Reload => if self.tab().loading() { self.tab().stop() } else { self.tab().reload() },
            Target::Bookmark => self.toggle_bookmark(),
            Target::Address => if self.address.focused { let c = self.chrome().caret_at(self.mouse.0); self.address.move_to(c); } else { self.focus_address(); },
            Target::Notice => self.notice = None,
            Target::Option(i) => { self.tab().choose(Some(i)); self.popup_first = 0; }
            Target::Page => {
                if let Some((r, ratio)) = self.scrollbar() {
                    if self.mouse.0 >= r.x - 2.0 {
                        if !r.contains(r.x, self.mouse.1) { let y = (self.mouse.1 - TOP - r.h / 2.0) * ratio; self.tab().scroll_to(y); }
                        let top = self.scrollbar().map_or(0.0, |s| s.0.y);
                        self.drag = Some(self.mouse.1 - top);
                        return;
                    }
                }
                let (x, y) = self.page_pos();
                self.tab().mouse_down(x, y);
            }
            Target::None => {}
        }
    }
    fn released(&mut self, b: MouseButton) {
        self.dirty = true;
        if self.drag.take().is_some() || !matches!(b, MouseButton::Left | MouseButton::Middle) { return; }
        if self.chrome().target(self.mouse.0, self.mouse.1) != Target::Page { return; }
        let (x, y) = self.page_pos();
        let new = b == MouseButton::Middle || self.mods.control_key();
        self.tab().mouse_up(x, y, new);
        // Show the selected entry when a long list opens.
        self.popup_first = 0;
        if let (Some(sel), Some((_, rows))) = (self.tabs[self.active].popup.as_ref().and_then(|p| p.selected), self.chrome().popup_rect()) { self.popup_first = (sel + 1).saturating_sub(rows); }
    }

    fn focus_address(&mut self) { let u = self.tabs[self.active].shown_url(); let u = if u.scheme() == "rustium" && u.host_str() == Some("newtab") { String::new() } else { u.to_string() }; self.address.set(u); self.address.focus(); self.dirty = true; }

    fn clipboard(text: Option<String>) -> Option<String> {
        let mut c = arboard::Clipboard::new().ok()?;
        match text { Some(t) => { c.set_text(t).ok()?; None } None => c.get_text().ok() }
    }

    fn key(&mut self, k: &WKey, text: Option<&str>, el: &ActiveEventLoop) {
        self.dirty = true;
        let (ctrl, alt, shift) = (self.mods.control_key(), self.mods.alt_key(), self.mods.shift_key());
        if let (true, false, WKey::Character(c)) = (ctrl, alt, k) {
            let n = self.tabs.len();
            match c.to_lowercase().as_str() {
                "t" => self.new_tab(None, true),
                "w" => self.close(self.active, el),
                "l" => self.focus_address(),
                "r" => self.tab().reload(),
                "d" => self.toggle_bookmark(),
                "h" => self.new_tab(Some((Url::parse("rustium://history").unwrap(), None)), true),
                "=" | "+" => self.set_zoom(self.zoom + 1),
                "-" => self.set_zoom(self.zoom.saturating_sub(1)),
                "0" => self.set_zoom(4),
                "a" if self.address.focused => self.address.all = true,
                "c" | "x" => {
                    let t = if self.address.focused { self.address.all.then(|| self.address.text.clone()) } else { self.tabs[self.active].focused_value() };
                    if let Some(t) = t { Self::clipboard(Some(t)); if c.eq_ignore_ascii_case("x") && self.address.focused { self.address.delete(true); } }
                }
                "v" => if let Some(t) = Self::clipboard(None) { if self.address.focused { self.address.insert(&t); } else if self.tab().editing() { self.tab().key(Key::Text(t.replace('\r', ""))); } },
                d => if let Ok(i) = d.parse::<usize>() { if (1..=9).contains(&i) { self.switch(if i == 9 { n - 1 } else { (i - 1).min(n - 1) }); } },
            }
            return;
        }
        let WKey::Named(nk) = k else {
            if let (Some(t), false) = (text, ctrl && !alt) { self.typed(t); }
            return;
        };
        match nk {
            NamedKey::Tab if ctrl => { let n = self.tabs.len(); self.switch((self.active + if shift { n - 1 } else { 1 }) % n); return; }
            NamedKey::F5 => { self.tab().reload(); return; }
            NamedKey::F6 => { self.focus_address(); return; }
            NamedKey::ArrowLeft if alt => { self.tab().go(-1); return; }
            NamedKey::ArrowRight if alt => { self.tab().go(1); return; }
            _ => {}
        }
        if self.address.focused {
            match nk {
                NamedKey::Enter => { let t = self.suggestion.take().unwrap_or_else(|| self.address.text.clone()); self.go(&t); }
                NamedKey::Escape => self.blur_address(),
                NamedKey::Backspace => { self.address.delete(true); self.suggestion = None; }
                NamedKey::Delete => { self.address.delete(false); self.suggestion = None; }
                NamedKey::ArrowLeft => self.address.step(false),
                NamedKey::ArrowRight => match self.suggestion.take() { Some(s) => self.address.set(s), None => self.address.step(true) },
                NamedKey::Home => self.address.move_to(0),
                NamedKey::End => self.address.move_to(usize::MAX),
                NamedKey::Space => self.typed(" "),
                _ => {}
            }
            return;
        }
        let key = match nk {
            NamedKey::Enter => Key::Enter, NamedKey::Backspace => Key::Backspace, NamedKey::Delete => Key::Delete, NamedKey::ArrowLeft => Key::Left, NamedKey::ArrowRight => Key::Right, NamedKey::ArrowUp => Key::Up, NamedKey::ArrowDown => Key::Down,
            NamedKey::Home => Key::Home, NamedKey::End => Key::End, NamedKey::PageUp => Key::PageUp, NamedKey::PageDown => Key::PageDown, NamedKey::Tab => Key::Tab(shift), NamedKey::Escape => Key::Escape, NamedKey::Space => Key::Text(" ".into()),
            _ => return,
        };
        self.tab().key(key);
    }
    fn typed(&mut self, t: &str) {
        if t.chars().any(char::is_control) { return; }
        if self.address.focused { self.address.insert(t); self.suggestion = self.profile.borrow().suggest(&self.address.text); } else { self.tab().key(Key::Text(t.into())); }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() { return; }
        let attrs = Window::default_attributes().with_title("Rustium").with_inner_size(LogicalSize::new(1200.0, 800.0)).with_min_inner_size(LogicalSize::new(420.0, 300.0));
        let w = match el.create_window(attrs) { Ok(w) => Rc::new(w), Err(e) => { eprintln!("could not open a window: {e}"); el.exit(); return; } };
        self.surface = softbuffer::Context::new(w.clone()).and_then(|c| Surface::new(&c, w.clone())).ok();
        self.window = Some(w);
        let start = self.start.take().and_then(|s| parse_address(&s));
        self.new_tab(start.map(|u| (u, None)), true);
        if self.address.text.is_empty() { self.address.focus(); }
    }
    fn user_event(&mut self, _: &ActiveEventLoop, _: ()) {}

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, e: WindowEvent) {
        if self.tabs.is_empty() { return; }
        match e {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => { let v = self.viewport(); self.tab().resize(v); self.dirty = true; }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::CursorMoved { position, .. } => { let s = self.scale(); self.mouse = (position.x as f32 / s, position.y as f32 / s); self.moved(); }
            WindowEvent::CursorLeft { .. } => { self.hover = Target::None; self.status = None; self.tab().mouse_leave(); self.dirty = true; }
            WindowEvent::MouseInput { state, button, .. } => if state == ElementState::Pressed { self.pressed(button, el) } else { self.released(button) },
            WindowEvent::MouseWheel { delta, .. } => {
                let dy = match delta { MouseScrollDelta::LineDelta(_, y) => -y * 100.0, MouseScrollDelta::PixelDelta(p) => -p.y as f32 / self.scale() };
                if self.mods.control_key() { let z = if dy < 0.0 { self.zoom + 1 } else { self.zoom.saturating_sub(1) }; self.set_zoom(z); return; }
                let list = self.tabs[self.active].popup.as_ref().map(|p| p.options.len());
                match (list, self.chrome().popup_rect()) {
                    (Some(n), Some((_, rows))) => self.popup_first = (self.popup_first as f32 + dy.signum() * 3.0).clamp(0.0, n.saturating_sub(rows) as f32) as usize,
                    _ => { let z = self.zoomed(); self.tab().wheel(dy / z); }
                }
                self.dirty = true;
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => self.key(&event.logical_key, event.text.as_deref(), el),
            WindowEvent::DroppedFile(p) => if let Ok(u) = Url::from_file_path(p) { self.tab().open(u); },
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if self.tabs.is_empty() { return; }
        let next = self.pump();
        if std::mem::take(&mut self.dirty) { if let Some(w) = &self.window { w.request_redraw(); } }
        el.set_control_flow(match next { Some(t) => ControlFlow::WaitUntil(t.max(Instant::now() + Duration::from_millis(4))), None => ControlFlow::Wait });
    }
}
