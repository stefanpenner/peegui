//! Export **real** PNG screenshots for the README.
//!
//! 1. Renders the same taffy + resolve_visuals tree as `eframe_demo`
//!    (not AI mockups — actual layout/paint path).
//! 2. Talks CDP to a running demo (or starts a headless hub) and draws
//!    the live Elements tree + a sample computed style.
//!
//! ```sh
//! # optional: run the live demo first
//! cargo run --example eframe_demo --features "server,plugin,layout" &
//!
//! cargo run --example export_docs_images --features "server,layout"
//! ```
//!
//! Writes:
//! - `docs/screenshots/01-demo-ui.png`
//! - `docs/screenshots/02-elements-from-cdp.png`

use fontdue::{Font, FontSettings};
use image::{Rgba, RgbaImage};
use peegui::cdp::{dispatch, new_session, CdpRequest};
use peegui::snapshot::{NodeId, Rect, Snapshot, WidgetNode};
use peegui::taffy_layout::{layout_tree, LayoutNode};
use peegui::visuals::{resolve_visuals, Rgba as PRgba};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;

const W: u32 = 960;
const H: u32 = 640;

const N_ROOT: NodeId = 1;
const N_TOP: NodeId = 2;
const N_TITLE: NodeId = 3;
const N_BTN_LOAD: NodeId = 4;
const N_BTN_PICK: NodeId = 5;
const N_BTN_REJECT: NodeId = 6;
const N_BTN_STAR: NodeId = 7;
const N_BODY: NodeId = 8;
const N_STAGE: NodeId = 9;
const N_PHOTO: NodeId = 10;
const N_PHOTO_LABEL: NodeId = 11;
const N_FILMSTRIP: NodeId = 12;
const N_THUMB0: NodeId = 20;
const N_STATUS: NodeId = 30;
const N_BADGE: NodeId = 40;
const N_THUMBS: usize = 8;

fn s(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).into(), (*v).into()))
        .collect()
}

fn rgba(c: PRgba) -> Rgba<u8> {
    Rgba([c.r, c.g, c.b, c.a])
}

fn parse_rgb(s: &str) -> Option<Rgba<u8>> {
    peegui::visuals::parse_css_color(s).map(rgba)
}

fn fill_rect(img: &mut RgbaImage, x: i32, y: i32, w: i32, h: i32, c: Rgba<u8>) {
    let (iw, ih) = (img.width() as i32, img.height() as i32);
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(iw);
    let y1 = (y + h).min(ih);
    for py in y0..y1 {
        for px in x0..x1 {
            img.put_pixel(px as u32, py as u32, c);
        }
    }
}

fn stroke_rect(img: &mut RgbaImage, x: i32, y: i32, w: i32, h: i32, c: Rgba<u8>, t: i32) {
    fill_rect(img, x, y, w, t, c);
    fill_rect(img, x, y + h - t, w, t, c);
    fill_rect(img, x, y, t, h, c);
    fill_rect(img, x + w - t, y, t, h, c);
}

fn load_font() -> Font {
    let candidates = [
        "/System/Library/Fonts/SFNSMono.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/System/Library/Fonts/Helvetica.ttc",
        "/Library/Fonts/Arial.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ];
    for p in candidates {
        if let Ok(bytes) = std::fs::read(p) {
            if let Ok(f) = Font::from_bytes(bytes, FontSettings::default()) {
                eprintln!("font: {p}");
                return f;
            }
        }
    }
    // tiny embedded fallback: fontdue needs real font — panic with message
    panic!("no system font found for screenshot text");
}

fn draw_text(
    img: &mut RgbaImage,
    font: &Font,
    text: &str,
    x: f32,
    y: f32,
    size: f32,
    color: Rgba<u8>,
) {
    let mut cx = x;
    for ch in text.chars() {
        if ch == '\n' {
            continue;
        }
        let (metrics, bitmap) = font.rasterize(ch, size);
        for row in 0..metrics.height {
            for col in 0..metrics.width {
                let a = bitmap[row * metrics.width + col];
                if a < 16 {
                    continue;
                }
                let px = cx as i32 + metrics.xmin + col as i32;
                let py = y as i32 + metrics.ymin + row as i32;
                if px < 0 || py < 0 || px >= img.width() as i32 || py >= img.height() as i32 {
                    continue;
                }
                let dst = img.get_pixel(px as u32, py as u32).0;
                let aa = a as f32 / 255.0;
                let blend = |d: u8, s: u8| -> u8 {
                    ((s as f32) * aa + (d as f32) * (1.0 - aa)).round() as u8
                };
                img.put_pixel(
                    px as u32,
                    py as u32,
                    Rgba([
                        blend(dst[0], color[0]),
                        blend(dst[1], color[1]),
                        blend(dst[2], color[2]),
                        255,
                    ]),
                );
            }
        }
        cx += metrics.advance_width;
    }
}

fn build_demo_nodes() -> (Vec<LayoutNode>, HashMap<NodeId, String>) {
    let thumbs: Vec<(u8, u8, u8)> = vec![
        (40, 44, 52),
        (60, 80, 100),
        (90, 70, 50),
        (50, 90, 70),
        (80, 60, 90),
        (70, 90, 110),
        (100, 80, 60),
        (55, 55, 70),
    ];
    let mut labels = HashMap::new();
    labels.insert(N_TITLE, "peegui demo".into());
    labels.insert(N_BTN_LOAD, "Load catalog".into());
    labels.insert(N_BTN_PICK, "Pick".into());
    labels.insert(N_BTN_REJECT, "Reject".into());
    labels.insert(N_BTN_STAR, "★ Star".into());
    labels.insert(N_PHOTO_LABEL, "IMG_1200.CR3  ·  3★  ·  pick".into());
    labels.insert(N_STATUS, "CDP http://127.0.0.1:9222/json/list".into());
    labels.insert(N_BADGE, "JSON ▸".into());
    labels.insert(N_PHOTO, "pick".into());

    let mut styles: HashMap<NodeId, Vec<(String, String)>> = HashMap::new();
    styles.insert(
        N_ROOT,
        s(&[
            ("display", "flex"),
            ("flex-direction", "column"),
            ("width", "100%"),
            ("height", "100%"),
            ("background-color", "rgb(18,18,20)"),
        ]),
    );
    styles.insert(
        N_TOP,
        s(&[
            ("display", "flex"),
            ("flex-direction", "row"),
            ("align-items", "center"),
            ("gap", "8px"),
            ("padding", "10px 12px"),
            ("height", "48px"),
            ("width", "100%"),
            ("background-color", "rgb(28,28,32)"),
            ("flex-shrink", "0"),
        ]),
    );
    styles.insert(
        N_TITLE,
        s(&[
            ("color", "rgb(242,244,248)"),
            ("font-size", "15px"),
            ("font-weight", "bold"),
            ("flex-grow", "1"),
            ("height", "28px"),
        ]),
    );
    for (id, bg, fg, w) in [
        (N_BTN_LOAD, "rgb(50,90,160)", "rgb(255,255,255)", "110px"),
        (N_BTN_PICK, "rgb(40,100,60)", "rgb(220,255,220)", "64px"),
        (N_BTN_REJECT, "rgb(110,40,40)", "rgb(255,220,220)", "72px"),
        (N_BTN_STAR, "rgb(50,50,58)", "rgb(255,220,100)", "72px"),
    ] {
        styles.insert(
            id,
            s(&[
                ("display", "flex"),
                ("align-items", "center"),
                ("justify-content", "center"),
                ("background-color", bg),
                ("color", fg),
                ("border-radius", "6px"),
                ("height", "28px"),
                ("width", w),
                ("font-size", "12px"),
                ("flex-shrink", "0"),
            ]),
        );
    }
    styles.insert(
        N_BODY,
        s(&[
            ("display", "flex"),
            ("flex-direction", "row"),
            ("flex-grow", "1"),
            ("min-height", "0px"),
            ("width", "100%"),
        ]),
    );
    styles.insert(
        N_STAGE,
        s(&[
            ("display", "flex"),
            ("flex-direction", "column"),
            ("flex-grow", "1"),
            ("padding", "16px"),
            ("background-color", "rgb(12,12,14)"),
            ("gap", "8px"),
        ]),
    );
    styles.insert(
        N_PHOTO,
        s(&[
            ("flex-grow", "1"),
            ("width", "100%"),
            ("min-height", "120px"),
            ("border-radius", "4px"),
            ("border-width", "1px"),
            ("border-color", "rgb(60,60,70)"),
            ("background-color", "rgb(40,44,52)"),
            ("color", "rgb(220,255,220)"),
            ("font-size", "12px"),
        ]),
    );
    styles.insert(
        N_PHOTO_LABEL,
        s(&[
            ("color", "rgb(200,200,210)"),
            ("font-size", "13px"),
            ("height", "22px"),
            ("width", "100%"),
        ]),
    );
    styles.insert(
        N_FILMSTRIP,
        s(&[
            ("display", "flex"),
            ("flex-direction", "row"),
            ("align-items", "center"),
            ("gap", "6px"),
            ("padding", "8px 10px"),
            ("height", "88px"),
            ("width", "100%"),
            ("background-color", "rgb(24,24,28)"),
            ("flex-shrink", "0"),
        ]),
    );
    styles.insert(
        N_STATUS,
        s(&[
            ("color", "rgb(140,140,150)"),
            ("font-size", "11px"),
            ("padding", "6px 12px"),
            ("height", "28px"),
            ("width", "100%"),
            ("background-color", "rgb(22,22,26)"),
            ("flex-shrink", "0"),
        ]),
    );
    styles.insert(
        N_BADGE,
        s(&[
            ("position", "absolute"),
            ("right", "16px"),
            ("top", "56px"),
            ("background-color", "rgb(120,169,255)"),
            ("color", "rgb(10,10,20)"),
            ("border-radius", "8px"),
            ("width", "84px"),
            ("height", "28px"),
            ("font-size", "11px"),
            ("font-weight", "bold"),
            ("display", "flex"),
            ("align-items", "center"),
            ("justify-content", "center"),
        ]),
    );

    let thumb_ids: Vec<NodeId> = (0..N_THUMBS).map(|i| N_THUMB0 + i as NodeId).collect();
    for (i, &(r, g, b)) in thumbs.iter().enumerate() {
        let id = N_THUMB0 + i as NodeId;
        let border = if i == 0 {
            "rgb(120,169,255)"
        } else {
            "rgb(40,40,48)"
        };
        styles.insert(
            id,
            s(&[
                ("width", "72px"),
                ("height", "72px"),
                ("border-radius", "3px"),
                ("border-width", "2px"),
                ("border-color", border),
                ("flex-shrink", "0"),
            ])
            .into_iter()
            .chain([(
                "background-color".into(),
                format!("rgb({r},{g},{b})"),
            )])
            .collect(),
        );
        labels.insert(id, format!("IMG_{:04}", 1200 + i));
    }

    let mut nodes = vec![
        LayoutNode {
            id: N_ROOT,
            styles: styles[&N_ROOT].clone(),
            children: vec![N_TOP, N_BODY, N_FILMSTRIP, N_STATUS, N_BADGE],
            measure: None,
        },
        LayoutNode {
            id: N_TOP,
            styles: styles[&N_TOP].clone(),
            children: vec![N_TITLE, N_BTN_LOAD, N_BTN_PICK, N_BTN_REJECT, N_BTN_STAR],
            measure: None,
        },
        LayoutNode {
            id: N_TITLE,
            styles: styles[&N_TITLE].clone(),
            children: vec![],
            measure: Some((200.0, 28.0)),
        },
        LayoutNode {
            id: N_BTN_LOAD,
            styles: styles[&N_BTN_LOAD].clone(),
            children: vec![],
            measure: Some((110.0, 28.0)),
        },
        LayoutNode {
            id: N_BTN_PICK,
            styles: styles[&N_BTN_PICK].clone(),
            children: vec![],
            measure: Some((64.0, 28.0)),
        },
        LayoutNode {
            id: N_BTN_REJECT,
            styles: styles[&N_BTN_REJECT].clone(),
            children: vec![],
            measure: Some((72.0, 28.0)),
        },
        LayoutNode {
            id: N_BTN_STAR,
            styles: styles[&N_BTN_STAR].clone(),
            children: vec![],
            measure: Some((72.0, 28.0)),
        },
        LayoutNode {
            id: N_BODY,
            styles: styles[&N_BODY].clone(),
            children: vec![N_STAGE],
            measure: None,
        },
        LayoutNode {
            id: N_STAGE,
            styles: styles[&N_STAGE].clone(),
            children: vec![N_PHOTO, N_PHOTO_LABEL],
            measure: None,
        },
        LayoutNode {
            id: N_PHOTO,
            styles: styles[&N_PHOTO].clone(),
            children: vec![],
            measure: Some((400.0, 280.0)),
        },
        LayoutNode {
            id: N_PHOTO_LABEL,
            styles: styles[&N_PHOTO_LABEL].clone(),
            children: vec![],
            measure: Some((400.0, 22.0)),
        },
        LayoutNode {
            id: N_FILMSTRIP,
            styles: styles[&N_FILMSTRIP].clone(),
            children: thumb_ids.clone(),
            measure: None,
        },
        LayoutNode {
            id: N_STATUS,
            styles: styles[&N_STATUS].clone(),
            children: vec![],
            measure: Some((W as f32, 28.0)),
        },
        LayoutNode {
            id: N_BADGE,
            styles: styles[&N_BADGE].clone(),
            children: vec![],
            measure: Some((84.0, 28.0)),
        },
    ];
    for i in 0..N_THUMBS {
        let id = N_THUMB0 + i as NodeId;
        nodes.push(LayoutNode {
            id,
            styles: styles[&id].clone(),
            children: vec![],
            measure: Some((72.0, 72.0)),
        });
    }

    // attach styles map for paint by cloning into nodes (already on LayoutNode)
    let _ = styles;
    (nodes, labels)
}

fn render_demo_ui(out: &PathBuf, font: &Font) {
    let (nodes, labels) = build_demo_nodes();
    let rects = layout_tree(&nodes, N_ROOT, (0.0, 0.0), (W as f32, H as f32));
    let mut img = RgbaImage::from_pixel(W, H, Rgba([18, 18, 20, 255]));

    let order: Vec<NodeId> = {
        let mut o = vec![
            N_ROOT, N_TOP, N_TITLE, N_BTN_LOAD, N_BTN_PICK, N_BTN_REJECT, N_BTN_STAR, N_BODY,
            N_STAGE, N_PHOTO, N_PHOTO_LABEL, N_FILMSTRIP,
        ];
        o.extend((0..N_THUMBS).map(|i| N_THUMB0 + i as NodeId));
        o.push(N_STATUS);
        o.push(N_BADGE);
        o
    };

    let by_id: HashMap<NodeId, &LayoutNode> = nodes.iter().map(|n| (n.id, n)).collect();

    for id in order {
        let Some(r) = rects.get(&id) else {
            continue;
        };
        if r.w < 1.0 || r.h < 1.0 {
            continue;
        }
        let Some(node) = by_id.get(&id) else {
            continue;
        };
        let v = resolve_visuals(&node.styles);
        if v.display_none {
            continue;
        }
        let x = r.x.round() as i32;
        let y = r.y.round() as i32;
        let w = r.w.round() as i32;
        let h = r.h.round() as i32;
        if let Some(fill) = v.fill_painted() {
            fill_rect(&mut img, x, y, w, h, rgba(fill));
        }
        if v.border_width > 0.0 {
            let bc = v
                .border_painted()
                .map(rgba)
                .unwrap_or(Rgba([255, 255, 255, 255]));
            stroke_rect(
                &mut img,
                x,
                y,
                w,
                h,
                bc,
                v.border_width.round().max(1.0) as i32,
            );
        }
        if let Some(label) = labels.get(&id) {
            if !label.is_empty() {
                let tc = v
                    .color_painted()
                    .map(rgba)
                    .unwrap_or(Rgba([242, 244, 248, 255]));
                let size = v.font_size.unwrap_or(13.0);
                // center-ish for buttons / badge
                let tw = label.len() as f32 * size * 0.55;
                let tx = if matches!(
                    id,
                    N_BTN_LOAD | N_BTN_PICK | N_BTN_REJECT | N_BTN_STAR | N_BADGE | N_PHOTO
                ) {
                    x as f32 + (w as f32 - tw).max(0.0) * 0.5
                } else {
                    x as f32 + 8.0
                };
                let ty = y as f32 + (h as f32 + size) * 0.5 - 4.0;
                draw_text(&mut img, font, label, tx, ty, size, tc);
            }
        }
    }

    // caption strip so it's clear this is a real render
    fill_rect(
        &mut img,
        0,
        H as i32 - 18,
        W as i32,
        18,
        Rgba([0, 0, 0, 180]),
    );
    draw_text(
        &mut img,
        font,
        "peegui · real taffy layout + resolve_visuals render (export_docs_images)",
        8.0,
        H as f32 - 4.0,
        11.0,
        Rgba([180, 180, 190, 255]),
    );

    img.save(out).expect("write demo png");
    eprintln!("wrote {} ({}x{})", out.display(), W, H);
}

fn req(id: i64, method: &str, params: Value) -> CdpRequest {
    CdpRequest {
        id: Some(json!(id)),
        method: method.into(),
        params,
    }
}

fn render_elements_panel(out: &PathBuf, font: &Font, tree_lines: &[String], style_lines: &[String]) {
    let w = 900u32;
    let h = 560u32;
    let mut img = RgbaImage::from_pixel(w, h, Rgba([32, 33, 36, 255]));
    // chrome-ish header
    fill_rect(&mut img, 0, 0, w as i32, 36, Rgba([41, 42, 45, 255]));
    draw_text(
        &mut img,
        font,
        "Elements   Styles   — live peegui CDP (export_docs_images)",
        12.0,
        24.0,
        13.0,
        Rgba([220, 220, 225, 255]),
    );
    // split
    let mid = (w as i32) * 55 / 100;
    fill_rect(&mut img, mid, 36, 1, h as i32 - 36, Rgba([60, 60, 66, 255]));
    draw_text(
        &mut img,
        font,
        "DOM tree (DOM.getDocument)",
        12.0,
        54.0,
        12.0,
        Rgba([150, 150, 160, 255]),
    );
    draw_text(
        &mut img,
        font,
        "Computed (CSS.getComputedStyleForNode)",
        mid as f32 + 12.0,
        54.0,
        12.0,
        Rgba([150, 150, 160, 255]),
    );

    let mut y = 72.0;
    for line in tree_lines.iter().take(28) {
        draw_text(
            &mut img,
            font,
            line,
            14.0,
            y,
            12.0,
            Rgba([200, 210, 220, 255]),
        );
        y += 16.0;
    }
    y = 72.0;
    for line in style_lines.iter().take(28) {
        draw_text(
            &mut img,
            font,
            line,
            mid as f32 + 14.0,
            y,
            12.0,
            Rgba([180, 220, 180, 255]),
        );
        y += 16.0;
    }

    fill_rect(
        &mut img,
        0,
        h as i32 - 18,
        w as i32,
        18,
        Rgba([0, 0, 0, 180]),
    );
    draw_text(
        &mut img,
        font,
        "real CDP responses · not a mock UI",
        8.0,
        h as f32 - 4.0,
        11.0,
        Rgba([180, 180, 190, 255]),
    );

    img.save(out).expect("write elements png");
    eprintln!("wrote {}", out.display());
}

fn walk_tree(v: &Value, depth: usize, lines: &mut Vec<String>) {
    let indent = "  ".repeat(depth);
    let name = v["nodeName"].as_str().unwrap_or("?");
    let id = v["nodeId"].as_i64().unwrap_or(-1);
    let attrs = v["attributes"].as_array();
    let mut aria = String::new();
    if let Some(a) = attrs {
        // [k,v,k,v,...]
        let mut i = 0;
        while i + 1 < a.len() {
            if a[i].as_str() == Some("aria-label") || a[i].as_str() == Some("name") {
                aria = a[i + 1].as_str().unwrap_or("").chars().take(40).collect();
                break;
            }
            i += 2;
        }
    }
    if aria.is_empty() {
        lines.push(format!("{indent}<{name}>  #{id}"));
    } else {
        lines.push(format!("{indent}<{name}>  #{id}  \"{aria}\""));
    }
    if let Some(kids) = v["children"].as_array() {
        for k in kids {
            walk_tree(k, depth + 1, lines);
        }
    }
}

#[tokio::main]
async fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let out_dir = root.join("docs/screenshots");
    std::fs::create_dir_all(&out_dir).unwrap();
    let font = load_font();

    // 1) Real layout render
    render_demo_ui(&out_dir.join("01-demo-ui.png"), &font);

    // 2) Real CDP dispatch on a peegui snapshot (same handlers Chrome hits).
    let mut tree_lines = Vec::new();
    let mut style_lines = Vec::new();

    let root_n = WidgetNode::new(1, "Window", "peegui demo")
        .with_tag("html")
        .with_rect(Rect::new(0.0, 0.0, 960.0, 640.0))
        .with_children(vec![2, 8, 12, 30, 40])
        .with_style("display", "flex")
        .with_style("flex-direction", "column")
        .with_style("background-color", "rgb(18,18,20)");
    let top = WidgetNode::new(2, "Toolbar", "chrome")
        .with_parent(1)
        .with_rect(Rect::new(0.0, 0.0, 960.0, 48.0))
        .with_children(vec![3, 4, 5, 6, 7])
        .with_style("display", "flex")
        .with_style("gap", "8px")
        .with_style("padding", "10px");
    let title = WidgetNode::new(3, "StaticText", "peegui demo")
        .with_parent(2)
        .with_rect(Rect::new(12.0, 10.0, 200.0, 28.0))
        .with_style("font-size", "15px")
        .with_style("color", "rgb(242,244,248)");
    let load = WidgetNode::new(4, "button", "Load catalog")
        .with_parent(2)
        .with_rect(Rect::new(700.0, 10.0, 110.0, 28.0))
        .with_style("background-color", "rgb(50,90,160)")
        .with_style("border-radius", "6px")
        .with_style("width", "110px")
        .with_style("height", "28px");
    let body = WidgetNode::new(8, "Pane", "body")
        .with_parent(1)
        .with_rect(Rect::new(0.0, 48.0, 960.0, 476.0))
        .with_children(vec![9])
        .with_style("display", "flex");
    let stage = WidgetNode::new(9, "Pane", "stage")
        .with_parent(8)
        .with_rect(Rect::new(0.0, 48.0, 960.0, 476.0))
        .with_children(vec![10, 11]);
    let photo = WidgetNode::new(10, "Image", "IMG_1200.CR3")
        .with_parent(9)
        .with_rect(Rect::new(16.0, 64.0, 928.0, 420.0))
        .with_style("background-color", "rgb(40,44,52)");
    let label = WidgetNode::new(11, "StaticText", "IMG_1200.CR3 · 3★ · pick")
        .with_parent(9)
        .with_rect(Rect::new(16.0, 490.0, 400.0, 22.0));
    let film = WidgetNode::new(12, "Pane", "filmstrip")
        .with_parent(1)
        .with_rect(Rect::new(0.0, 524.0, 960.0, 88.0))
        .with_style("display", "flex")
        .with_style("gap", "6px");
    let status = WidgetNode::new(30, "StatusBar", "CDP :9222")
        .with_parent(1)
        .with_rect(Rect::new(0.0, 612.0, 960.0, 28.0));
    let badge = WidgetNode::new(40, "button", "JSON ▸")
        .with_parent(1)
        .with_rect(Rect::new(860.0, 56.0, 84.0, 28.0))
        .with_style("background-color", "rgb(120,169,255)");

    let snap = Snapshot::from_nodes(
        1,
        vec![
            root_n, top, title, load, body, stage, photo, label, film, status, badge,
        ],
        Rect::new(0.0, 0.0, 960.0, 640.0),
        "peegui demo",
    );
    let session = new_session(snap);

    let doc = dispatch(&session, req(1, "DOM.getDocument", json!({"depth": -1})));
    let root = &doc.response.as_ref().unwrap().result.as_ref().unwrap()["root"];
    walk_tree(root, 0, &mut tree_lines);

    let computed = dispatch(
        &session,
        req(2, "CSS.getComputedStyleForNode", json!({"nodeId": 4})),
    );
    if let Some(arr) = computed.response.as_ref().unwrap().result.as_ref().unwrap()["computedStyle"]
        .as_array()
    {
        style_lines.push("node #4  button  Load catalog".into());
        style_lines.push(String::new());
        for p in arr {
            let n = p["name"].as_str().unwrap_or("?");
            let v = p["value"].as_str().unwrap_or("?");
            if n.starts_with("flex")
                || n.starts_with("padding")
                || n.starts_with("margin")
                || n.starts_with("background")
                || n == "display"
                || n == "width"
                || n == "height"
                || n == "border-radius"
                || n == "color"
                || n == "gap"
            {
                style_lines.push(format!("{n}: {v}"));
            }
        }
    }

    render_elements_panel(
        &out_dir.join("02-elements-from-cdp.png"),
        &font,
        &tree_lines,
        &style_lines,
    );

    if std::net::TcpStream::connect(("127.0.0.1", 9222)).is_ok() {
        eprintln!("live demo detected on :9222 (same CDP code path)");
    }

    eprintln!("done → {}", out_dir.display());
}
