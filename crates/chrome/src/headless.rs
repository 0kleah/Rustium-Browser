//! Loads a page without a window, for screenshots and automated checks.
use crate::profile::{parse_address, Profile};
use compositor::Canvas;
use content::{Event, Shared, Tab};
use gfx::Rect;
use std::sync::Arc;
use std::time::{Duration, Instant};

const HELP: &str = "Usage: rustium [ADDRESS]
       rustium [--screenshot FILE.png] [--dump-text] [--eval JS] [--console] [--size WxH] [--full] [--scale N] [--timeout SECONDS] [--stats] [--archive DIR] ADDRESS";

/// Private memory of this process, now and at its highest, in megabytes.
fn memory() -> (usize, usize) {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct Counters { cb: u32, faults: u32, sizes: [usize; 8] }
        #[link(name = "kernel32")]
        extern "system" { fn GetCurrentProcess() -> isize; fn K32GetProcessMemoryInfo(p: isize, c: *mut Counters, n: u32) -> i32; }
        let mut c = Counters { cb: std::mem::size_of::<Counters>() as u32, faults: 0, sizes: [0; 8] };
        // SAFETY: `c` matches PROCESS_MEMORY_COUNTERS and its size is passed along.
        if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) } != 0 { return (c.sizes[6] >> 20, c.sizes[7] >> 20); }
    }
    (0, 0)
}

fn js_string(s: &str) -> String { format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\r', "")) }

pub fn run(args: &[String]) -> i32 {
    let (mut shot, mut text, mut console, mut full, mut eval, mut addr) = (None, false, false, false, None, None);
    let (mut stats, mut archive, mut verify) = (false, None, false);
    let (mut w, mut h, mut scale, mut timeout) = (1280.0f32, 800.0f32, 1.0f32, 20.0f32);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--version" => { println!("Rustium {}", env!("CARGO_PKG_VERSION")); return 0; }
            "--help" => { println!("{HELP}"); return 0; }
            "--screenshot" => shot = it.next().cloned(),
            "--dump-text" => text = true,
            "--console" => console = true,
            "--full" => full = true,
            "--stats" => stats = true,
            "--verify" => verify = true,
            "--archive" => archive = it.next().cloned(),
            "--eval" => eval = it.next().cloned(),
            "--scale" => scale = it.next().and_then(|s| s.parse().ok()).unwrap_or(1.0f32).clamp(0.5, 4.0),
            "--timeout" => timeout = it.next().and_then(|s| s.parse().ok()).unwrap_or(20.0f32).clamp(0.0, 600.0),
            "--size" => if let Some((a, b)) = it.next().and_then(|s| s.split_once('x')).and_then(|(a, b)| Some((a.parse::<f32>().ok()?, b.parse::<f32>().ok()?))) { w = a.clamp(50.0, 8000.0); h = b.clamp(50.0, 8000.0); },
            a if a.starts_with("--") => { eprintln!("Unknown option {a}\n{HELP}"); return 2; }
            a => addr = parse_address(a),
        }
    }
    let Some(url) = addr else { eprintln!("{HELP}"); return 2 };
    let profile = Profile::default();
    let mut tab = Tab::new(Shared::with_client(archive.map_or_else(net::Client::new, |d| net::Client::with_archive(&d)), Arc::new(|| {}), Box::new(move |u| profile.page(u))), (w, h));
    tab.open(url);
    let start = Instant::now();
    let mut quiet = None;
    // Let short timers finish after the page settles.
    loop {
        tab.update();
        for e in tab.take_events() { if let (true, Event::Console(l, m)) = (console, e) { eprintln!("[{l}] {m}"); } }
        if tab.settled() { if quiet.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(400) { break; } } else { quiet = None; }
        if start.elapsed() > Duration::from_secs_f32(timeout) { eprintln!("Timed out; using what has loaded so far. {}", tab.describe()); break; }
        std::thread::sleep(Duration::from_millis(5));
    }
    if stats { let (now, peak) = memory(); println!("{} | memory {now} MB, peak {peak} MB", tab.stats()); }
    if verify { if let Err(e) = tab.frame.borrow_mut().verify() { eprintln!("VERIFY {e}"); } }
    if let Some(js) = eval {
        // Promises are awaited for a few seconds.
        let first = tab.eval(&format!("globalThis.__result = undefined; var __v = (0, eval)({}); if (__v instanceof Promise) __v.then(v => {{ __result = String(v) }}, e => {{ __result = 'error: ' + e }}); else __result = String(__v); __result", js_string(&js)));
        let mut out = first;
        let start = Instant::now();
        while out == "undefined" && start.elapsed() < Duration::from_secs(5) { tab.update(); out = tab.eval("__result"); std::thread::sleep(Duration::from_millis(5)); }
        println!("{out}");
        tab.update();
    }
    if text { println!("{}", tab.eval("document.body ? document.body.innerText : ''")); }
    if let Some(path) = shot {
        let f = tab.frame.borrow();
        let height = if full { f.page_size.1.clamp(h, 16_000.0) } else { h };
        let (pw, ph) = ((w * scale) as usize, (height * scale) as usize);
        let mut c = Canvas::new(pw, ph);
        // Decode whatever the first pass lacked, then draw for real.
        for _ in 0..2 {
            c.clear(gfx::Color::WHITE);
            c.draw(&f.list.items, Rect::new(0.0, 0.0, pw as f32, ph as f32), (0.0, tab.scroll), scale);
            for (p, w, h) in std::mem::take(&mut c.missing) { if p.claim() { p.decode_for(w, h); } }
        }
        let rgb: Vec<u8> = c.px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
        if let Err(e) = gfx::image::save_png(&path, pw as u32, ph as u32, &rgb) { eprintln!("Could not write {path}: {e}"); return 1; }
    }
    0
}
