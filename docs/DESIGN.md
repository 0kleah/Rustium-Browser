# Rustium design

## Intent
A desktop web browser whose engine is written from scratch in Rust, organised the way Chromium is.
It is an original implementation: no Chromium source is copied or translated.

## Approaches considered
1. **Own engine from scratch (chosen).** Everything from HTML parsing to pixels is Rust in this repo. Complex web apps will not work.
2. Rust shell on Servo. Better compatibility, but the engine would not be ours.
3. Rust shell on real Chromium. Best compatibility, but the engine stays C++.

## Non-goals
Parity with Chromium, a process sandbox, video/audio, WebGL, extensions.

## Crates
| Crate | Role | Chromium counterpart |
|---|---|---|
| `gfx` | geometry, colour, fonts, image decoding | `ui/gfx` |
| `net` | HTTP(S), cookies, charset decoding | `net` |
| `blink` | HTML, DOM, CSS, style, layout, display lists | `third_party/blink` |
| `compositor` | display list to pixels | `cc` |
| `bindings` | DOM API for JavaScript | `blink/bindings` |
| `content` | navigation, resource loading, tabs, forms | `content` |
| `chrome` | window, tabs, address bar, bookmarks, history | `chrome` |

Third-party crates cover TLS/HTTP, font files, image codecs, SVG, the JavaScript engine (Boa) and the OS window.

## Pipeline
bytes -> `net` decode -> HTML tokenizer -> tree builder -> DOM -> CSS cascade -> box tree -> layout ->
display list -> raster -> window. Network runs on worker threads; everything else runs on the main thread.

## Stages
1. HTML, DOM, CSS. 2. Layout, paint, networking. 3. JavaScript and the window. 4. Forms and cookies. 5. Real-page checks.

## Security rules
- `http(s)` pages may not load or link to `file:` URLs.
- `fetch`/XHR enforce the same-origin policy and CORS. Cookies are not sent on cross-site subresource requests.
- TLS certificates are always validated.
- There is **no sandbox**: all pages share one process.
