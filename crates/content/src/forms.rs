//! Form submission.
use crate::{Event, Mode, Tab};
use bindings::form_data;
use blink::dom::NodeId;
use net::{Purpose, Request};

impl Tab {
    /// Submits a form. `events` is false when a script called `form.submit()`, which skips the submit event.
    pub(crate) fn submit(&mut self, form: NodeId, submitter: Option<NodeId>, events: bool) {
        if events {
            let init = format!("{{\"bubbles\":true,\"cancelable\":true,\"submitter\":{}}}", submitter.map_or("null".into(), |n| n.to_string()));
            if !self.fire(Some(form), "submit", &init) { return; }
        }
        let cur = self.url();
        let (url, post, multipart, blank, data) = {
            let f = self.frame.borrow();
            // The clicked button can override the form's own settings.
            let attr = |n: &str| submitter.and_then(|b| f.doc.attr(b, &format!("form{n}"))).or_else(|| f.doc.attr(form, n)).unwrap_or("").trim().to_string();
            let action = attr("action");
            let Some(url) = (if action.is_empty() { Some(cur.clone()) } else { f.resolve(&action) }) else { return };
            let method = attr("method").to_ascii_lowercase();
            if method == "dialog" { return; }
            (url, method == "post", attr("enctype").eq_ignore_ascii_case("multipart/form-data"), attr("target").eq_ignore_ascii_case("_blank"), form_data(&f, form, submitter))
        };
        let encoded = || { let mut s = url::form_urlencoded::Serializer::new(String::new()); for (k, v) in &data { s.append_pair(k, &v.replace("\r\n", "\n").replace('\n', "\r\n")); } s.finish() };
        let mut req = Request::get(url, Purpose::FromPage(cur.clone()));
        if post {
            let (ty, body) = if multipart {
                // The boundary must not appear in any value.
                let mut b = String::from("----RustiumForm");
                while data.iter().any(|(_, v)| v.contains(&b)) { b.push('x'); }
                let name = |n: &str| n.replace('"', "%22").replace('\r', "%0D").replace('\n', "%0A");
                let mut s: String = data.iter().map(|(k, v)| format!("--{b}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{v}\r\n", name(k))).collect();
                s.push_str(&format!("--{b}--\r\n"));
                (format!("multipart/form-data; boundary={b}"), s)
            } else { ("application/x-www-form-urlencoded".into(), encoded()) };
            req.method = "POST".into();
            req.headers.push(("Content-Type".into(), ty));
            req.body = Some(body.into_bytes());
        } else {
            req.url.set_query(Some(&encoded()));
            req.url.set_fragment(None);
            if blank { self.events.push(Event::OpenTab(req.url, cur)); return; }
        }
        self.navigate(req, Mode::Push);
    }
}
