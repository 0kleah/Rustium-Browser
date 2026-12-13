use super::*;
use crate::css::selector::MatchState;
use crate::css::{parse_sheet, Media};
use crate::dom::Document;
use crate::html::parse_document;
use crate::style::{Compiled, Engine};

fn picture() -> Arc<Picture> { Picture::from_bitmap(Arc::new(gfx::image::Bitmap { width: 100, height: 50, data: vec![0; 20_000] })) }

struct T { doc: Document, root: LBox }

fn lay(html: &str) -> T {
    let doc = parse_document(&format!("<!DOCTYPE html>{html}"));
    let mut css = String::from("body{margin:0;font-size:10px;line-height:20px}");
    for n in doc.descendants(0) { if doc.tag(n) == "style" { css.push_str(&doc.text(n)); } }
    let styles = { let m = Media { width: 800.0, height: 600.0, dark: false }; Engine::new(&[Compiled::new(&[Rc::new(parse_sheet(&css))], m)], m) }.style_tree(&doc, &MatchState::default(), 0, &Default::default());
    let mut root = build(&BuildInput { doc: &doc, styles: &styles, image: &|_| Some(picture()), old: Default::default() }).unwrap();
    layout_root(&mut root, 800.0, 600.0);
    T { doc, root }
}
impl T {
    /// (x, y, w, h) of the element with this id.
    fn r(&self, id: &str) -> (f32, f32, f32, f32) {
        let r = self.root.rect_of(self.doc.by_id(id).unwrap(), self.root.x, self.root.y).unwrap_or_else(|| panic!("no box for {id}"));
        let f = |v: f32| (v * 10.0).round() / 10.0;
        (f(r.x), f(r.y), f(r.w), f(r.h))
    }
}

#[test] fn block_widths_and_margins() {
    let t = lay("<div id=a style='margin:10px 20px;padding:5px;border:1px solid'><div id=b style='width:50%;height:10px;margin:0 auto'></div></div><div id=c style='margin-top:30px;height:5px'></div>");
    assert_eq!(t.r("a"), (20.0, 10.0, 760.0, 22.0));
    assert_eq!(t.r("b"), (213.0, 16.0, 374.0, 10.0));
    assert_eq!(t.r("c").1, 62.0);
}
#[test] fn margins_collapse_through_parents() {
    let t = lay("<div id=a><p id=b style='margin:15px 0;height:10px'></p></div><div id=c style='margin-top:5px;height:1px'></div>");
    assert_eq!((t.r("a").1, t.r("b").1, t.r("c").1), (15.0, 15.0, 40.0));
}
#[test] fn bottom_margins_of_flex_and_tables() {
    let t = lay("<div style='display:flex;margin-bottom:10px'><i style='height:5px'></i></div><table cellspacing=0 style='margin-bottom:7px;height:9px'><tr><td></table><p id=a style='margin:0'>x");
    assert_eq!(t.r("a").1, 31.0);
}
#[test] fn border_box() {
    let t = lay("<div id=a style='box-sizing:border-box;width:100px;padding:10px;height:50px'></div>");
    assert_eq!((t.r("a").2, t.r("a").3), (100.0, 50.0));
}
#[test] fn lines_wrap() {
    let t = lay("<div id=a style='width:60px'>aaaa bbbb cccc dddd eeee</div><div id=b style='width:60px;white-space:nowrap'>aaaa bbbb cccc dddd</div><div id=c>x<br>y<br></div>");
    assert!(t.r("a").3 >= 40.0);
    assert_eq!((t.r("b").3, t.r("c").3), (20.0, 40.0));
}
#[test] fn floats() {
    let t = lay("<div id=a style='float:left;width:100px;height:50px'></div><div id=b style='float:right;width:100px;height:30px'></div><div id=c style='overflow:hidden;height:10px'></div><div id=d style='clear:both;height:10px'></div>");
    assert_eq!((t.r("a").0, t.r("b").0), (0.0, 700.0));
    assert_eq!(t.r("c"), (100.0, 0.0, 600.0, 10.0));
    assert_eq!(t.r("d").1, 50.0);
    let t = lay("<div id=a style='overflow:hidden'><div style='float:left;width:9px;height:33px'></div></div>");
    assert_eq!(t.r("a").3, 33.0);
}
#[test] fn absolute() {
    let t = lay("<div style='position:relative;margin-left:100px;width:200px;height:100px;border:1px solid'><div id=a style='position:absolute;right:0;bottom:0;width:10px;height:10px'></div>\
        <div id=b style='position:absolute;inset:0'></div><div id=c style='position:absolute;top:50%;left:50%;width:20px;height:20px;transform:translate(-50%,-50%)'></div></div><div id=d style='position:fixed;bottom:0;left:0;right:0;height:10px'></div>");
    assert_eq!(t.r("a"), (291.0, 91.0, 10.0, 10.0));
    assert_eq!(t.r("b"), (101.0, 1.0, 200.0, 100.0));
    assert_eq!((t.r("c").0, t.r("c").1), (191.0, 41.0));
    assert_eq!(t.r("d"), (0.0, 590.0, 800.0, 10.0));
}
#[test] fn flex_row() {
    let t = lay("<div style='display:flex;gap:10px;height:100px;align-items:center'><div id=a style='width:100px;height:20px'></div><div id=b style='flex:1'></div><div id=c style='flex:2;align-self:stretch'></div></div>\
        <div style='display:flex;justify-content:space-between'><i id=d style='width:10px'></i><i id=e style='width:10px'></i></div><div style='display:flex'><i id=f style='width:10px;margin-left:auto'></i></div>");
    assert_eq!(t.r("a"), (0.0, 40.0, 100.0, 20.0));
    assert_eq!((t.r("b").0, t.r("b").2), (110.0, 226.7));
    assert_eq!((t.r("c").1, t.r("c").2, t.r("c").3), (0.0, 453.3, 100.0));
    assert_eq!((t.r("d").0, t.r("e").0, t.r("f").0), (0.0, 790.0, 790.0));
}
#[test] fn flex_shrink_and_wrap() {
    let t = lay("<div style='display:flex;width:300px'><div id=a style='width:200px;overflow:hidden'></div><div id=b style='width:400px;overflow:hidden'></div></div>\
        <div id=w style='display:flex;flex-wrap:wrap;width:250px'><div style='width:100px;height:10px'></div><div style='width:100px;height:10px'></div><div id=c style='width:100px;height:10px'></div></div>");
    assert_eq!((t.r("a").2, t.r("b").2), (100.0, 200.0));
    assert_eq!((t.r("c").0, t.r("w").3), (0.0, 20.0));
}
#[test] fn flex_column_fills_min_height() {
    let t = lay("<div style='display:flex;flex-direction:column;min-height:100vh'><div id=a style='height:50px'></div><div id=b style='flex:1'></div><div id=c style='height:30px'></div></div>");
    assert_eq!((t.r("b").3, t.r("c").1), (520.0, 570.0));
}
#[test] fn grid() {
    let t = lay("<div style='display:grid;grid-template-columns:100px 1fr 2fr;gap:10px'><div id=a style='height:20px'></div><div id=b></div><div id=c></div><div id=d style='grid-column:span 2;height:5px'></div></div>\
        <div style='display:grid;grid-template-columns:repeat(auto-fill,minmax(190px,1fr))'><div id=e style='height:1px'></div></div>\
        <div style='display:grid;grid-template-areas:\"x x\" \"y z\";grid-template-columns:50px 1fr'><div id=z style='grid-area:z;height:9px'></div><div id=x style='grid-area:x;height:7px'></div></div>");
    assert_eq!((t.r("b").0, t.r("b").2, t.r("b").3), (110.0, 226.7, 20.0));
    assert_eq!((t.r("d").1, t.r("d").2), (30.0, 336.7));
    assert_eq!(t.r("e").2, 200.0);
    assert_eq!((t.r("x").2, t.r("z").0, t.r("z").1 - t.r("x").1), (800.0, 50.0, 7.0));
}
#[test] fn grid_content_tracks_count_towards_shrink_to_fit() {
    let t = lay("<div id=g style='display:inline-grid;grid-template-columns:min-content minmax(0,auto) min-content'><b style='width:20px'></b><b style='width:30px'></b><b style='width:40px'></b></div>");
    assert_eq!(t.r("g").2, 90.0);
}
#[test] fn tables() {
    let t = lay("<table cellspacing=0 cellpadding=0 width=400><tr><td id=a width=100 height=30></td><td id=b></td></tr><tr><td id=c colspan=2>x</td></tr></table>\
        <table id=t cellspacing=0 cellpadding=0><tr><td rowspan=2 id=d height=50></td><td id=e>ab</td></tr><tr><td id=f>cd</td></tr></table>");
    assert_eq!((t.r("a").2, t.r("a").3, t.r("b").0, t.r("b").2), (100.0, 30.0, 100.0, 300.0));
    assert_eq!((t.r("c").1, t.r("c").2), (30.0, 400.0));
    assert_eq!((t.r("d").3, t.r("e").3 + t.r("f").3), (50.0, 50.0));
    assert!(t.r("t").2 < 50.0);
}
#[test] fn images_keep_ratio() {
    let t = lay("<img id=a style='width:50px'><img id=b height=100><div style='width:40px'><img id=c style='max-width:100%;height:auto;display:block'></div>");
    assert_eq!((t.r("a").3, t.r("b").2), (25.0, 200.0));
    assert_eq!((t.r("c").2, t.r("c").3), (40.0, 20.0));
}
#[test] fn shadow_trees_are_slotted_and_styles_stay_scoped() {
    use crate::frame::Frame;
    let html = "<!DOCTYPE html><style>body{margin:0}p{height:10px;margin:0}x-a{color:red}</style><x-a id=h><template shadowrootmode=open><style>:host{display:block;padding:5px;color:blue;width:200px}p{height:30px}::slotted(b){display:block;height:7px}:host([on]) i{height:1px}i{display:block;height:2px}</style>\
        <p id=s></p><slot name=t>fallback</slot><slot></slot><i id=i></i></template><b id=l></b><p id=q></p></x-a><p id=o></p>";
    let mut f = Frame::new(html, url::Url::parse("https://a.b/").unwrap(), (800.0, 600.0));
    f.doc.attach_declarative_shadows();
    f.update();
    let all = f.doc.composed_descendants(0);
    let id = |i: &str| all.iter().copied().find(|n| f.doc.attr(*n, "id") == Some(i)).unwrap();
    let h = |i: &str| f.rect_of(id(i)).unwrap().h;
    assert_eq!((h("s"), h("l"), h("q"), h("o"), h("i")), (30.0, 7.0, 10.0, 10.0, 2.0));
    assert_eq!(f.rect_of(id("h")).unwrap().w, 210.0);
    assert_eq!(f.styles[&id("h")].own.i.color, gfx::Color::rgb(255, 0, 0), "page rules beat :host");
    assert!(f.doc.by_id("s").is_none(), "shadow content is hidden from the document");
    let host = id("h");
    f.doc.set_attr(host, "on", "");
    f.update();
    assert_eq!(f.rect_of(all.iter().copied().find(|n| f.doc.attr(*n, "id") == Some("i")).unwrap()).unwrap().h, 1.0);
}
#[test] fn closed_details_hide_their_text() {
    let t = lay("<details id=a><summary>s</summary>hidden <p>x</p></details><details id=b open><summary>s</summary>shown</details>");
    assert_eq!((t.r("a").3, t.r("b").3), (20.0, 40.0));
}
#[test] fn block_inside_inline() {
    let t = lay("<a id=l>one<div id=d style='height:7px'></div>two</a>");
    assert_eq!(t.r("d"), (0.0, 20.0, 800.0, 7.0));
}
#[test] fn odd_input_does_not_panic() {
    for h in ["", "<table><tr><td colspan=0 rowspan=9><table></table></table>", "<div style='display:grid;grid-row:-5'><p style='grid-column:-9/span 3'>x</div>", "<div style='display:flex;flex-wrap:wrap'></div>",
        "<div style='width:calc(1px/0);margin:-9999px'>a</div>", "<p style='font-size:0'>a b", "<p style='display:table-cell'>x<p style='display:table-row'>y", "<div style='-webkit-line-clamp:1;overflow:hidden;width:1px'>a b c d</div>",
        "<textarea></textarea><select></select><input type=checkbox><button></button>", "<span style='padding:3px'></span>", "<ol start=-3><li>x<li value=9>y</ol>", "<p style='word-break:break-all;width:0'>abc"] { lay(h); }
}
