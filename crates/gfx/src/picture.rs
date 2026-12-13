//! Pictures that stay compressed until they are drawn.
//!
//! A decoded photo takes ten to fifty times the memory of its file, and most pictures on a page are
//! off screen or shown smaller than they are. So a `Picture` keeps the file and decodes it on
//! demand, at the size it is displayed. Decoded copies that have not been drawn lately are dropped.
use crate::image::{decode, decode_svg, dimensions, shrink, Bitmap};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, Weak};

enum Source { File(Arc<Vec<u8>>, String), Svg(Arc<Vec<u8>>), Ready }

pub struct Picture { pub width: u32, pub height: u32, source: Source, decoded: Mutex<Option<Arc<Bitmap>>>, last_drawn: AtomicU64, busy: AtomicBool, broken: AtomicBool }

/// Decoded pictures beyond this many bytes are dropped, least recently drawn first.
const BUDGET: usize = 48 << 20;

static CLOCK: AtomicU64 = AtomicU64::new(1);
/// When the current frame started, in `CLOCK` time.
static FRAME: AtomicU64 = AtomicU64::new(0);
static HELD: AtomicUsize = AtomicUsize::new(0);
static ALL: Mutex<Vec<Weak<Picture>>> = Mutex::new(Vec::new());

/// Called before a window is drawn; pictures drawn after this count as visible.
pub fn begin_frame() { FRAME.store(CLOCK.load(Relaxed), Relaxed); }

impl std::fmt::Debug for Picture { fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { write!(f, "Picture({}x{})", self.width, self.height) } }

impl Picture {
    fn new(width: u32, height: u32, source: Source, first: Option<Arc<Bitmap>>) -> Picture {
        Picture { width, height, source, decoded: Mutex::new(first), last_drawn: AtomicU64::new(0), busy: AtomicBool::new(false), broken: AtomicBool::new(false) }
    }

    /// Reads the size from the file header. Runs on a worker thread.
    pub fn open(bytes: Arc<Vec<u8>>, mime: &str) -> Option<Arc<Picture>> {
        let head = &bytes[..bytes.len().min(1024)];
        let svg = mime.contains("svg") || String::from_utf8_lossy(head).contains("<svg");
        let p = if svg {
            let b = decode_svg(&bytes, None)?;
            Picture::new(b.width, b.height, Source::Svg(bytes), Some(b))
        } else {
            let (w, h) = dimensions(&bytes)?;
            // Tiny pictures are cheap to keep and often needed at once.
            let first = if w * h <= 64 * 64 { Some(decode(&bytes, mime)?) } else { None };
            Picture::new(w, h, Source::File(bytes, mime.to_string()), first)
        };
        if let Some(b) = &*p.decoded.lock().unwrap() { HELD.fetch_add(b.data.len(), Relaxed); }
        Some(Self::register(p))
    }
    fn register(p: Picture) -> Arc<Picture> {
        let p = Arc::new(p);
        let mut all = ALL.lock().unwrap();
        if all.len() == all.capacity() { all.retain(|w| w.strong_count() > 0); }
        all.push(Arc::downgrade(&p));
        drop(all);
        p
    }
    /// An SVG that will be shown at a known size. Nothing is drawn until it comes into view.
    pub fn svg(source: String, width: u32, height: u32) -> Arc<Picture> { Self::register(Picture::new(width, height, Source::Svg(Arc::new(source.into_bytes())), None)) }
    pub fn from_bitmap(b: Arc<Bitmap>) -> Arc<Picture> { Arc::new(Picture::new(b.width, b.height, Source::Ready, Some(b))) }

    /// The decoded picture for drawing at `w` x `h` pixels, and whether a better one should be decoded.
    pub fn at(&self, w: u32, h: u32) -> (Option<Arc<Bitmap>>, bool) {
        self.last_drawn.store(CLOCK.fetch_add(1, Relaxed), Relaxed);
        let d = self.decoded.lock().unwrap().clone();
        let good = d.as_ref().is_some_and(|b| match self.source {
            Source::Ready => true,
            // An SVG can always be drawn sharper; a photo cannot exceed its natural size.
            Source::Svg(_) => b.width >= w.min(4096) && b.height >= h.min(4096),
            Source::File(..) => b.width >= w.min(self.width) && b.height >= h.min(self.height),
        });
        (d, !good && !self.broken.load(Relaxed))
    }
    /// Claims the job of decoding, so that only one worker does it.
    pub fn claim(&self) -> bool { !self.busy.swap(true, Relaxed) }

    /// Decodes for display at `w` x `h`. Slow; runs on a worker thread.
    pub fn decode_for(&self, w: u32, h: u32) {
        let b = match &self.source {
            Source::Ready => None,
            Source::Svg(s) => decode_svg(s, Some((w.clamp(1, 4096) as f32, h.clamp(1, 4096) as f32))),
            Source::File(f, mime) => decode(f, mime).map(|b| {
                // Keep some spare resolution so that small size changes do not need another decode.
                let (tw, th) = ((w * 5 / 4).clamp(1, b.width), (h * 5 / 4).clamp(1, b.height));
                if tw * 4 < b.width * 3 && th * 4 < b.height * 3 { shrink(&b, tw, th) } else { b }
            }),
        };
        match b {
            Some(b) => {
                HELD.fetch_add(b.data.len(), Relaxed);
                if let Some(old) = self.decoded.lock().unwrap().replace(b) { HELD.fetch_sub(old.data.len(), Relaxed); }
            }
            None => self.broken.store(true, Relaxed),
        }
        self.busy.store(false, Relaxed);
        trim();
    }
    fn release(&self) { if !matches!(self.source, Source::Ready) { if let Some(b) = self.decoded.lock().unwrap().take() { HELD.fetch_sub(b.data.len(), Relaxed); } } }
}

impl Drop for Picture { fn drop(&mut self) { self.release(); } }

fn trim() {
    if HELD.load(Relaxed) <= BUDGET { return; }
    let mut live: Vec<Arc<Picture>> = ALL.lock().unwrap().iter().filter_map(Weak::upgrade).collect();
    live.sort_by_key(|p| p.last_drawn.load(Relaxed));
    let frame = FRAME.load(Relaxed);
    for p in live {
        if HELD.load(Relaxed) <= BUDGET { break; }
        // Dropping what is on screen would only force another decode.
        if p.last_drawn.load(Relaxed) < frame { p.release(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test] fn decodes_at_display_size() {
        let path = std::env::temp_dir().join(format!("rustium-pic-{}.png", std::process::id()));
        let rgb: Vec<u8> = (0..800 * 600).flat_map(|i| [if i % 800 < 400 { 255 } else { 0 }, 0, 0]).collect();
        crate::image::save_png(path.to_str().unwrap(), 800, 600, &rgb).unwrap();
        let p = Picture::open(Arc::new(std::fs::read(&path).unwrap()), "image/png").unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!((p.width, p.height), (800, 600));
        assert!(matches!(p.at(100, 75), (None, true)), "nothing is decoded up front");
        assert!(p.claim() && !p.claim());
        p.decode_for(100, 75);
        let (b, more) = p.at(100, 75);
        let b = b.unwrap();
        assert_eq!((b.width, b.height, more), (125, 93, false));
        assert_eq!((b.data[0], b.data[124 * 4]), (255, 0));
        assert!(p.at(400, 300).1, "a larger display size asks for more detail");
        assert!(Picture::open(Arc::new(b"<html>".to_vec()), "image/png").is_none());
    }
}
