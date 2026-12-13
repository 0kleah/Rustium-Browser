//! Image decoding. Pixels are straight-alpha RGBA.
use std::sync::Arc;

#[derive(Debug)]
pub struct Bitmap { pub width: u32, pub height: u32, pub data: Vec<u8> }

const MAX_DIM: u32 = 8192;

pub fn decode(bytes: &[u8], mime: &str) -> Option<Arc<Bitmap>> {
    let head = &bytes[..bytes.len().min(1024)];
    let looks_svg = mime.contains("svg") || String::from_utf8_lossy(head).contains("<svg");
    if looks_svg { return decode_svg(bytes, None); }
    let mut reader = ::image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = ::image::Limits::default();
    limits.max_image_width = Some(MAX_DIM);
    limits.max_image_height = Some(MAX_DIM);
    limits.max_alloc = Some(512 << 20);
    reader.limits(limits);
    let img = reader.decode().ok()?.to_rgba8();
    Some(Arc::new(Bitmap { width: img.width(), height: img.height(), data: img.into_raw() }))
}

/// Rasterises an SVG at its natural size, or scaled to `size` when given.
pub fn decode_svg(bytes: &[u8], size: Option<(f32, f32)>) -> Option<Arc<Bitmap>> {
    use resvg::{tiny_skia, usvg};
    // SVGs come from the web; the nested variant never reads image files off the disk.
    let tree = usvg::Tree::from_data_nested(bytes, &usvg::Options::default(), &usvg::Resolvers::default()).ok()?;
    let natural = tree.size();
    let (w, h) = size.unwrap_or((natural.width(), natural.height()));
    let (pw, ph) = ((w.ceil() as u32).clamp(1, 4096), (h.ceil() as u32).clamp(1, 4096));
    let mut pm = tiny_skia::Pixmap::new(pw, ph)?;
    let t = tiny_skia::Transform::from_scale(pw as f32 / natural.width(), ph as f32 / natural.height());
    resvg::render(&tree, t, &mut pm.as_mut());
    let mut data = Vec::with_capacity((pw * ph * 4) as usize);
    for p in pm.pixels() {
        let c = p.demultiply();
        data.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    Some(Arc::new(Bitmap { width: pw, height: ph, data }))
}

/// Writes 8-bit RGB pixels as a PNG file.
pub fn save_png(path: &str, w: u32, h: u32, rgb: &[u8]) -> Result<(), String> {
    ::image::save_buffer_with_format(path, rgb, w, h, ::image::ExtendedColorType::Rgb8, ::image::ImageFormat::Png).map_err(|e| e.to_string())
}
