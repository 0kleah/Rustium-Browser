# Rustium

An experimental web browser with its own engine, written in Rust. HTML parsing, CSS, layout, painting and the DOM are all implemented in this repository.

Rustium is organised like Chromium and borrows its module names, but it is **not a port**: it contains no Chromium code, is not affiliated with Google, and supports only a small part of what Chromium does.

![The demo page rendered by Rustium](docs/demo.png)

> **No sandbox.** Every page runs in one process with your user rights. Do not use Rustium for banking, email or anything sensitive.

## Run it

You need [Rust](https://rustup.rs). On Windows, also install the Visual Studio C++ build tools.

```
cargo run --release
cargo run --release -- examples/demo.html
cargo run --release -- --screenshot page.png https://example.com
```

Always use `--release`; debug builds are slow. Development and testing happen on Windows 11. Linux and macOS are untested.

## What works

- Tabs, back/forward, reload, bookmarks, history, zoom, address completion, web search
- HTML with error recovery; CSS cascade, variables, nesting, layers, media queries, pseudo-elements
- Block, inline, float, flex, grid, table and positioned layout
- PNG, JPEG, GIF (first frame), WebP, BMP, ICO and SVG images; gradients, shadows, rounded corners, icon masks
- JavaScript through [Boa](https://boajs.dev), with DOM, events, timers, `fetch`, XHR, storage and observers
- JavaScript modules, import maps and `import()`
- Web components: custom elements, Shadow DOM, slots and constructed stylesheets
- Web fonts: WOFF2, WOFF, TrueType and OpenType, including variable weights and `unicode-range`
- Forms, cookies, redirects, CORS, HTTPS with certificate checks

## What does not

- Video, audio, canvas, WebGL, iframes, web workers, WebSockets, service workers
- Icon fonts that rely on ligatures, CSS animations and transitions, scaling and rotation transforms, `position: sticky`, dark mode
- Right-to-left and joined scripts such as Arabic display incorrectly
- File downloads and uploads, text selection on pages, find in page, printing, extensions
- Large web apps such as YouTube or Gmail. Some sites also block unknown browsers

Cookies and site storage last until the browser closes. Bookmarks and history are stored in `%LOCALAPPDATA%\Rustium`.

## Speed and memory

Style and layout only redo the parts of a page that changed, pictures are decoded when they come into view, and prepared stylesheets are shared between components. `third_party/` holds patched copies of the Boa JavaScript engine; its README lists the changes.

These headless flags help when measuring:

- `--stats` prints load time, time spent per stage, and memory
- `--archive DIR` records responses the first time and replays them afterwards
- `--verify` compares the incremental result with a full recalculation

## Shortcuts

| Keys | Action |
|---|---|
| Ctrl+T / Ctrl+W / Ctrl+Tab | New, close, next tab |
| Ctrl+L | Address bar |
| Ctrl+D / Ctrl+H | Bookmark, history |
| Ctrl+R or F5 | Reload |
| Alt+Left / Alt+Right | Back, forward |
| Ctrl + / - / 0 | Zoom |
| Middle-click or Ctrl+click | Open link in a new tab |

## Code map

| Crate | Role |
|---|---|
| `gfx` | Geometry, colour, fonts, images |
| `net` | HTTP, cookies, CORS, charsets |
| `blink` | HTML, DOM, CSS, layout, display lists |
| `compositor` | Display lists to pixels |
| `bindings` | DOM API for JavaScript |
| `content` | Tabs, navigation, loading, input, forms |
| `chrome` | The window and command line |

See [docs/DESIGN.md](docs/DESIGN.md) for the design. Run the tests with `cargo test --release --workspace`.
