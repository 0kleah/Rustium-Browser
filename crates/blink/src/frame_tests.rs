//! Checks that incremental updates end up where a full recomputation would.
use super::*;
use crate::dom::NodeData;

struct Rng(u64);
impl Rng {
    fn next(&mut self, n: usize) -> usize { self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407); ((self.0 >> 33) as usize) % n.max(1) }
    fn pick<'a, T: ?Sized>(&mut self, v: &[&'a T]) -> &'a T { v[self.next(v.len())] }
}

const CSS: &str = "body{margin:4px;font-size:10px}.a{color:red;padding:3px}.b{display:flex;gap:4px}.c{display:grid;grid-template-columns:1fr 2fr}.d{float:left;width:30%}.e{position:relative;left:5px;overflow:hidden}
    .f{position:absolute;right:3px;bottom:2px}.g{display:none}.h{display:inline-block;border:1px solid}.i{font-size:2em}.a .h{margin:7px}.b > *{flex:1}.b+.a{color:blue}.c~p{margin:9px}p:first-child{padding-left:8px}
    li:nth-child(2n){height:20px}p:empty{height:5px}div:has(> .i){border-top:2px solid}section:has(.f) .h{width:40px}.on .x{height:33px}#k{width:77px}[data-q]{margin-top:6px}:not(.a) > span{padding:2px}
    input:checked + span{width:50px;display:inline-block}.j::before{content:'>>'}.k{display:contents}.l{transform:translate(50%,10px)}.m{display:table-cell;vertical-align:middle}.n{direction:row;flex-direction:column}:is(.a,.b) .i{height:11px}
    .o{--w:13px}.x{width:var(--w,21px);display:block}.p{box-sizing:border-box;height:50%}.q{clear:both}p:hover{color:green;padding:1px}.a:hover .h{height:44px}:focus-within{border-left:1px solid}";
const CLASSES: [&str; 19] = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "x", "on"];
const TAGS: [&str; 12] = ["div", "p", "span", "section", "ul", "li", "b", "table", "ol", "x-y", "textarea", "input"];

fn random_tree(r: &mut Rng, depth: usize) -> String {
    let mut s = String::new();
    for _ in 0..1 + r.next(4) {
        match r.next(8) {
            0 => s.push_str("some text to wrap across lines "),
            1 => s.push_str("<table><tr><td rowspan=2>a<td>b b b<tr><td valign=bottom>c</table>"),
            2 => s.push_str("<img src=a.png width=20><br>"),
            _ => {
                let t = r.pick(&TAGS[..10]);
                s.push_str(&format!("<{t} class='{} {}'>", r.pick(&CLASSES), r.pick(&CLASSES)));
                if depth > 0 { s.push_str(&random_tree(r, depth - 1)); }
                s.push_str(&format!("</{t}>"));
            }
        }
    }
    s
}

#[test] fn incremental_updates_match_full_ones() {
    for seed in 0..std::env::var("SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(24u64) {
        let mut r = Rng(seed * 7919 + 3);
        let shadow = "<x-y class=a><template shadowrootmode=open><style>:host{display:block}:host(.on) p{height:12px}p{margin:3px}::slotted(.a){padding:9px}.in slot{display:block}</style><p class=in><slot></slot></p><slot name=s></slot></template><b class=h slot=s>s</b>light</x-y>";
        let html = format!("<!DOCTYPE html><style>{CSS}</style><body>{}{shadow}{}", random_tree(&mut r, 4), random_tree(&mut r, 4));
        let mut f = Frame::new(&html, Url::parse("https://a.b/").unwrap(), (500.0, 400.0));
        f.doc.attach_declarative_shadows();
        f.update();
        f.verify().unwrap_or_else(|e| panic!("seed {seed} start: {e}"));
        let mut log = vec![];
        for step in 0..60 {
            for _ in 0..1 + r.next(3) {
                let all: Vec<NodeId> = f.doc.composed_descendants(ROOT).into_iter().filter(|n| f.doc.el(*n).is_some() && !matches!(f.doc.tag(*n), "html" | "head" | "body" | "style")).collect();
                let Some(n) = all.get(r.next(all.len())).copied() else { break };
                let m = all[r.next(all.len())];
                let op = r.next(13);
                log.push((step, op, n, m));
                match op {
                    0..=2 => { let c = r.pick(&CLASSES); let cur = f.doc.attr(n, "class").unwrap_or("").to_string(); let new = if cur.split(' ').any(|x| x == c) { cur.split(' ').filter(|x| *x != c).collect::<Vec<_>>().join(" ") } else { format!("{cur} {c}") }; f.doc.set_attr(n, "class", &new); }
                    3 => { f.doc.detach(n); }
                    4 => { f.doc.insert(m, n, None); }
                    5 => { if let Some(p) = f.doc.parent(m) { f.doc.insert(p, n, Some(m)); } }
                    6 => { let t = r.pick(&TAGS); let e = f.doc.create_element(t); f.doc.set_attr(e, "class", r.pick(&CLASSES)); let x = f.doc.create(NodeData::Text("new words here".into())); f.doc.append(e, x); f.doc.append(n, e); }
                    7 => { if let Some(t) = f.doc.children(n).iter().copied().find(|c| matches!(f.doc.nodes[*c].data, NodeData::Text(_))) { f.doc.set_text(t, r.pick(&["", "x", "a much longer piece of text than before, wrapping"])); } }
                    8 => { let css = r.pick(&["width:60px", "", "height:20px;margin:4px", "position:fixed;top:1px", "float:right", "--w:40px"]); f.doc.set_attr(n, "style", css); }
                    9 => { f.state.hover = Some(n); }
                    10 => { f.state.focus = if r.next(2) == 0 { None } else { Some(n) }; }
                    11 => { let (k, v) = [("data-q", "1"), ("id", "k"), ("slot", "s"), ("checked", "")][r.next(4)]; if f.doc.attr(n, k).is_some() { f.doc.remove_attr(n, k); } else { f.doc.set_attr(n, k, v); } }
                    _ => { f.set_inner_html(n, &random_tree(&mut r, 1)); }
                }
            }
            if r.next(4) == 0 { f.update_layout(); }
            f.update();
            if let Err(e) = f.verify() {
                let chain = |n: NodeId| invalidate::chain(&f.doc, Some(n)).iter().map(|n| format!("{n}:{}.{}[{}]", f.doc.tag(*n), f.doc.attr(*n, "class").unwrap_or(""), f.doc.attr(*n, "style").unwrap_or(""))).collect::<Vec<_>>().join(" < ");
                let last: Vec<String> = log.iter().rev().take(3).map(|l| format!("chain: {l:?} {}", chain(l.2))).collect();
                panic!("seed {seed} step {step}: {e}\n{}\nchain: {}", last.join("\n"), f.doc.outer_html(log.last().unwrap().2).chars().take(600).collect::<String>().replace('\n', " "));
            }
        }
    }
}

#[test] fn small_changes_touch_few_boxes() {
    let items: String = (0..2000).map(|i| format!("<div class=r><p>{i} some words</p><span class=h>x</span></div>")).collect();
    let mut f = Frame::new(&format!("<!DOCTYPE html><style>{CSS}</style>{items}<p id=t>end</p>"), Url::parse("https://a.b/").unwrap(), (500.0, 400.0));
    f.update();
    let t = f.doc.by_id("t").unwrap();
    let before = f.stats;
    for i in 0..50 { f.doc.set_attr(t, "class", if i % 2 == 0 { "i" } else { "" }); f.update_layout(); }
    f.verify().unwrap();
    let per = |a: Duration, b: Duration| (b - a).as_secs_f64() * 1000.0 / 50.0;
    let cost = per(before.style, f.stats.style) + per(before.layout, f.stats.layout);
    assert!(cost < 25.0, "one class change took {cost} ms");
}
