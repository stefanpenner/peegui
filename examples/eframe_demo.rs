//! Photo-thing–shaped demo: **all layout via taffy**, **all paint via styles**.
//!
//! Every node has a CSS-ish style bag. Chrome Styles edits merge through
//! `effective_styles` → taffy (`layout_tree`) + `resolve_visuals` (paint).
//!
//! ```sh
//! cargo run -p peegui --example eframe_demo \
//!   --features "server,plugin,layout"
//! ```
//!
//! Live CSS (edit in Elements → Styles):
//! - flex: display, flex-direction, flex-grow/shrink/basis, justify-content,
//!   align-items/self/content, gap, row-gap, column-gap, flex-wrap
//! - box: width/height/min/max, margin*, padding*, border-width
//! - position: absolute + left/top/right/bottom, z-index
//! - paint: background-color, color, border-color, border-radius, font-size,
//!   font-weight, opacity, visibility, display:none

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Id, LayerId, Order, Pos2, Rect as ERect, Sense,
    Stroke, Vec2,
};
use peegui::cdp::Hub;
use peegui::network::NetworkTap;
use peegui::plugin::InspectorPlugin;
use peegui::server;
use peegui::snapshot::{NodeId, Rect, Snapshot, WidgetNode};
use peegui::taffy_layout::{layout_tree, LayoutNode};
use peegui::visuals::{resolve_visuals, FontWeight, ResolvedVisuals, Rgba};
use peegui::FrameReport;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;

// ── stable CDP node ids ──────────────────────────────────────────────────────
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
const N_OVERLAY_BADGE: NodeId = 40;
const N_INSPECTOR: NodeId = 41;
const N_JSON: NodeId = 42;

const N_THUMBS: usize = 8;

#[derive(Clone, Debug)]
struct Photo {
    name: String,
    color: Color32,
    stars: u8,
    verdict: &'static str,
    iso: u32,
    shutter: String,
    lens: String,
}

impl Photo {
    fn meta_json(&self, index: usize) -> Value {
        json!({
            "index": index,
            "name": self.name,
            "verdict": self.verdict,
            "stars": self.stars,
            "exif": { "iso": self.iso, "shutter": self.shutter, "lens": self.lens },
            "path": format!("/mock/session/{}", self.name),
        })
    }

    fn css_bg(&self) -> String {
        format!(
            "rgb({},{},{})",
            self.color.r(),
            self.color.g(),
            self.color.b()
        )
    }
}

fn seed_photos() -> Vec<Photo> {
    let palette = [
        (40, 44, 52),
        (60, 80, 100),
        (90, 70, 50),
        (50, 90, 70),
        (80, 60, 90),
        (70, 90, 110),
        (100, 80, 60),
        (55, 55, 70),
    ];
    palette
        .iter()
        .enumerate()
        .map(|(i, &(r, g, b))| Photo {
            name: format!("IMG_{:04}.CR3", 1200 + i),
            color: Color32::from_rgb(r, g, b),
            stars: if i % 3 == 0 { 3 } else { 0 },
            verdict: if i == 0 {
                "pick"
            } else if i == 2 {
                "reject"
            } else {
                ""
            },
            iso: 100 * (1 + (i as u32 % 4)),
            shutter: format!("1/{}", 60 * (1 + i % 5)),
            lens: "35mm f/1.8".into(),
        })
        .collect()
}

fn main() -> eframe::Result {
    let host = std::env::var("EGUI_CDP_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port: u16 = std::env::var("EGUI_CDP_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(9222);
    let bind: SocketAddr = format!("{host}:{port}").parse().expect("bind");

    let hub = Hub::new(Snapshot::empty("peegui demo"));
    let net = NetworkTap::new(hub.session.clone(), hub.bus.clone());

    let rt = tokio::runtime::Runtime::new().expect("tokio");
    let handle = rt
        .block_on(async { server::start_hub(bind, hub.clone()).await })
        .expect("bind CDP");
    let addr = handle.addr();
    std::mem::forget(rt);
    std::mem::forget(handle);

    eprintln!("=== taffy + live CSS demo ===");
    eprintln!("discovery: http://{addr}/json/list");
    eprintln!("Chrome:    chrome://inspect → {host}:{}", addr.port());
    eprintln!("Edit flex/gap/padding/colors in Elements → Styles — layout & paint live");

    #[cfg(target_os = "macos")]
    {
        let list = format!("http://{addr}/json/list");
        let _ = std::process::Command::new("open")
            .args(["-a", "Google Chrome", &list])
            .spawn();
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([960.0, 640.0])
            .with_title("peegui demo"),
        ..Default::default()
    };

    eframe::run_native(
        "peegui demo",
        options,
        Box::new(move |_cc| {
            Ok(Box::new(DemoApp {
                plugin: InspectorPlugin::from_hub(&hub, "peegui demo"),
                net,
                photos: seed_photos(),
                selected: 0,
                overlay_open: false,
                status: format!("CDP http://{addr}/json/list · styles drive taffy+paint"),
                catalog: None,
                inspector_json: String::new(),
                last_net_url: String::new(),
            }))
        }),
    )
}

struct DemoApp {
    plugin: InspectorPlugin,
    net: NetworkTap,
    photos: Vec<Photo>,
    selected: usize,
    overlay_open: bool,
    status: String,
    catalog: Option<Value>,
    inspector_json: String,
    last_net_url: String,
}

fn c32(c: Rgba) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r, c.g, c.b, c.a)
}

fn name_or(p: &InspectorPlugin, id: NodeId, d: &str) -> String {
    let n = p.effective_name(id);
    if n.is_empty() {
        d.into()
    } else {
        n
    }
}

fn pretty_json(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| "{}".into())
}

fn s(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).into(), (*v).into()))
        .collect()
}

/// Theme defaults — every key is live (taffy and/or paint) and CDP-editable.
fn theme_defaults(id: NodeId, overlay_open: bool, photos: &[Photo], selected: usize) -> Vec<(String, String)> {
    match id {
        N_ROOT => s(&[
            ("display", "flex"),
            ("flex-direction", "column"),
            ("width", "100%"),
            ("height", "100%"),
            ("background-color", "rgb(18,18,20)"),
            ("gap", "0px"),
            ("padding", "0px"),
        ]),
        N_TOP => s(&[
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
        N_TITLE => s(&[
            ("color", "rgb(242,244,248)"),
            ("font-size", "15px"),
            ("font-weight", "bold"),
            ("flex-grow", "1"),
            ("height", "28px"),
        ]),
        N_BTN_LOAD => s(&[
            ("display", "flex"),
            ("align-items", "center"),
            ("justify-content", "center"),
            ("background-color", "rgb(50,90,160)"),
            ("color", "rgb(255,255,255)"),
            ("border-radius", "6px"),
            ("padding", "6px 10px"),
            ("height", "28px"),
            ("width", "110px"),
            ("font-size", "12px"),
            ("flex-shrink", "0"),
        ]),
        N_BTN_PICK => s(&[
            ("display", "flex"),
            ("align-items", "center"),
            ("justify-content", "center"),
            ("background-color", "rgb(40,100,60)"),
            ("color", "rgb(220,255,220)"),
            ("border-radius", "6px"),
            ("padding", "6px 10px"),
            ("height", "28px"),
            ("width", "64px"),
            ("font-size", "12px"),
            ("flex-shrink", "0"),
        ]),
        N_BTN_REJECT => s(&[
            ("display", "flex"),
            ("align-items", "center"),
            ("justify-content", "center"),
            ("background-color", "rgb(110,40,40)"),
            ("color", "rgb(255,220,220)"),
            ("border-radius", "6px"),
            ("padding", "6px 10px"),
            ("height", "28px"),
            ("width", "72px"),
            ("font-size", "12px"),
            ("flex-shrink", "0"),
        ]),
        N_BTN_STAR => s(&[
            ("display", "flex"),
            ("align-items", "center"),
            ("justify-content", "center"),
            ("background-color", "rgb(50,50,58)"),
            ("color", "rgb(255,220,100)"),
            ("border-radius", "6px"),
            ("padding", "6px 10px"),
            ("height", "28px"),
            ("width", "72px"),
            ("font-size", "12px"),
            ("flex-shrink", "0"),
        ]),
        N_BODY => s(&[
            ("display", "flex"),
            ("flex-direction", "row"),
            ("flex-grow", "1"),
            ("min-height", "0px"),
            ("width", "100%"),
            ("gap", "0px"),
        ]),
        N_STAGE => s(&[
            ("display", "flex"),
            ("flex-direction", "column"),
            ("flex-grow", "1"),
            ("align-items", "stretch"),
            ("justify-content", "center"),
            ("padding", "16px"),
            ("background-color", "rgb(12,12,14)"),
            ("min-width", "0px"),
            ("gap", "8px"),
        ]),
        N_PHOTO => {
            let mut v = s(&[
                ("flex-grow", "1"),
                ("width", "100%"),
                ("min-height", "120px"),
                ("border-radius", "4px"),
                ("border-width", "1px"),
                ("border-color", "rgb(60,60,70)"),
            ]);
            if let Some(p) = photos.get(selected) {
                v.push(("background-color".into(), p.css_bg()));
            }
            v
        }
        N_PHOTO_LABEL => s(&[
            ("color", "rgb(200,200,210)"),
            ("font-size", "13px"),
            ("height", "22px"),
            ("width", "100%"),
            ("flex-shrink", "0"),
        ]),
        N_INSPECTOR => {
            if overlay_open {
                s(&[
                    ("display", "flex"),
                    ("flex-direction", "column"),
                    ("width", "280px"),
                    ("flex-shrink", "0"),
                    ("padding", "12px"),
                    ("background-color", "rgba(32,32,40,0.95)"),
                    ("gap", "8px"),
                    ("min-height", "0px"),
                ])
            } else {
                s(&[("display", "none"), ("width", "0px")])
            }
        }
        N_JSON => s(&[
            ("color", "rgb(160,220,160)"),
            ("font-size", "11px"),
            ("flex-grow", "1"),
            ("width", "100%"),
            ("min-height", "80px"),
            ("padding", "4px"),
        ]),
        N_FILMSTRIP => s(&[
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
        id if (N_THUMB0..N_THUMB0 + N_THUMBS as NodeId).contains(&id) => {
            let i = (id - N_THUMB0) as usize;
            let mut v = s(&[
                ("width", "72px"),
                ("height", "72px"),
                ("border-radius", "3px"),
                ("border-width", "2px"),
                ("flex-shrink", "0"),
            ]);
            if let Some(p) = photos.get(i) {
                v.push(("background-color".into(), p.css_bg()));
            }
            if i == selected {
                v.push(("border-color".into(), "rgb(120,169,255)".into()));
            } else {
                v.push(("border-color".into(), "rgb(40,40,48)".into()));
            }
            v
        }
        N_STATUS => s(&[
            ("color", "rgb(140,140,150)"),
            ("font-size", "11px"),
            ("padding", "6px 12px"),
            ("height", "28px"),
            ("width", "100%"),
            ("background-color", "rgb(22,22,26)"),
            ("flex-shrink", "0"),
        ]),
        N_OVERLAY_BADGE => s(&[
            ("position", "absolute"),
            ("right", "16px"),
            ("top", "56px"),
            ("background-color", "rgb(120,169,255)"),
            ("color", "rgb(10,10,20)"),
            ("border-radius", "8px"),
            ("padding", "8px 12px"),
            ("font-weight", "bold"),
            ("font-size", "11px"),
            ("width", "84px"),
            ("height", "28px"),
            ("z-index", "10"),
            ("display", "flex"),
            ("align-items", "center"),
            ("justify-content", "center"),
        ]),
        _ => vec![],
    }
}

fn effective_styles(
    p: &InspectorPlugin,
    id: NodeId,
    overlay_open: bool,
    photos: &[Photo],
    selected: usize,
) -> Vec<(String, String)> {
    let mut base = theme_defaults(id, overlay_open, photos, selected);
    for (k, v) in p.effective_styles(id) {
        if let Some((_, e)) = base.iter_mut().find(|(kk, _)| kk.eq_ignore_ascii_case(&k)) {
            *e = v;
        } else {
            base.push((k, v));
        }
    }
    base
}

fn to_erect(r: &Rect) -> ERect {
    ERect::from_min_size(Pos2::new(r.x, r.y), Vec2::new(r.w.max(1.0), r.h.max(1.0)))
}

fn paint_node(ui: &egui::Ui, rect: ERect, v: &ResolvedVisuals, label: &str) {
    if v.display_none || v.visibility_hidden {
        return;
    }
    let fill = v
        .fill_painted()
        .map(c32)
        .unwrap_or(Color32::TRANSPARENT);
    let r = v.rounding.unwrap_or(0.0).clamp(0.0, 255.0) as u8;
    if fill.a() > 0 {
        ui.painter().rect_filled(rect, CornerRadius::same(r), fill);
    }
    if v.border_width > 0.0 {
        let bc = v.border_painted().map(c32).unwrap_or(Color32::WHITE);
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(r),
            Stroke::new(v.border_width, bc),
            egui::StrokeKind::Inside,
        );
    }
    if !label.is_empty() {
        let tc = v
            .color_painted()
            .map(c32)
            .unwrap_or(Color32::from_rgb(242, 244, 248));
        let size = v.font_size.unwrap_or(13.0);
        let font = if matches!(v.font_weight, FontWeight::Bold | FontWeight::Medium) {
            FontId::proportional(size)
        } else {
            FontId::proportional(size)
        };
        // Multi-line for JSON drawer
        if label.contains('\n') {
            let line_h = size + 3.0;
            let mut y = rect.min.y + 4.0;
            let mono = FontId::monospace(size);
            for line in label.lines().take(48) {
                if y > rect.max.y - line_h {
                    break;
                }
                ui.painter().text(
                    Pos2::new(rect.min.x + 6.0, y),
                    Align2::LEFT_TOP,
                    line,
                    mono.clone(),
                    tc,
                );
                y += line_h;
            }
        } else {
            ui.painter()
                .text(rect.center(), Align2::CENTER_CENTER, label, font, tc);
        }
    }
}

impl DemoApp {
    fn selected_photo(&self) -> &Photo {
        &self.photos[self.selected.min(self.photos.len().saturating_sub(1))]
    }

    fn build_inspector_value(&self) -> Value {
        let mut root = json!({
            "session": "mock-cull",
            "selected": self.selected,
            "photo": self.selected_photo().meta_json(self.selected),
        });
        if let Some(cat) = &self.catalog {
            root["catalog"] = cat.clone();
        }
        if !self.last_net_url.is_empty() {
            root["lastNetworkUrl"] = Value::String(self.last_net_url.clone());
        }
        root
    }

    fn refresh_json_panel(&mut self) {
        self.inspector_json = pretty_json(&self.build_inspector_value());
    }

    fn load_catalog_via_network(&mut self) {
        let catalog = json!({
            "kind": "cull.catalog",
            "version": 1,
            "photos": self.photos.iter().enumerate().map(|(i, p)| p.meta_json(i)).collect::<Vec<_>>(),
        });
        let body = pretty_json(&catalog);
        let url = "egui://catalog/session.json";
        self.last_net_url = url.into();
        let id = self.net.begin(
            "GET",
            url,
            HashMap::from([("Accept".into(), "application/json".into())]),
        );
        self.net.headers_received(
            &id,
            200,
            "OK",
            HashMap::from([
                ("content-type".into(), "application/json; charset=utf-8".into()),
                ("content-length".into(), body.len().to_string()),
            ]),
            "application/json",
        );
        self.net.finish(&id, Some(body.as_bytes().to_vec()));
        self.catalog = Some(catalog);
        self.overlay_open = true;
        self.status = format!("Catalog loaded · {} photos", self.photos.len());
        self.refresh_json_panel();
    }
}

impl eframe::App for DemoApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let recording = self.plugin.session.read().trace.is_recording();
        let t0 = self.plugin.session.read().trace.now_us();
        let screen = ctx.viewport_rect();
        let available = (screen.width(), screen.height());

        if self.overlay_open && self.inspector_json.is_empty() {
            self.refresh_json_panel();
        }

        let title = name_or(&self.plugin, N_TITLE, "peegui demo");
        let load_l = name_or(&self.plugin, N_BTN_LOAD, "Load catalog");
        let pick_l = name_or(&self.plugin, N_BTN_PICK, "Pick");
        let reject_l = name_or(&self.plugin, N_BTN_REJECT, "Reject");
        let star_l = name_or(&self.plugin, N_BTN_STAR, "★ Star");
        let badge = name_or(
            &self.plugin,
            N_OVERLAY_BADGE,
            if self.overlay_open { "JSON ▾" } else { "JSON ▸" },
        );
        let photo = self.selected_photo().clone();
        let photo_label = format!(
            "{}  ·  {}★  ·  {}",
            photo.name,
            photo.stars,
            if photo.verdict.is_empty() {
                "unset"
            } else {
                photo.verdict
            }
        );
        let status_text = self.status.clone();
        let json_text = if self.inspector_json.is_empty() {
            pretty_json(&self.build_inspector_value())
        } else {
            self.inspector_json.clone()
        };

        // ── styles (theme + CDP edits) ───────────────────────────────
        let mut styles: HashMap<NodeId, Vec<(String, String)>> = HashMap::new();
        let mut put = |id: NodeId| {
            styles.insert(
                id,
                effective_styles(
                    &self.plugin,
                    id,
                    self.overlay_open,
                    &self.photos,
                    self.selected,
                ),
            );
        };
        for id in [
            N_ROOT, N_TOP, N_TITLE, N_BTN_LOAD, N_BTN_PICK, N_BTN_REJECT, N_BTN_STAR, N_BODY,
            N_STAGE, N_PHOTO, N_PHOTO_LABEL, N_FILMSTRIP, N_STATUS, N_OVERLAY_BADGE, N_INSPECTOR,
            N_JSON,
        ] {
            put(id);
        }
        for i in 0..N_THUMBS {
            put(N_THUMB0 + i as NodeId);
        }

        let thumb_ids: Vec<NodeId> = (0..N_THUMBS).map(|i| N_THUMB0 + i as NodeId).collect();
        let body_kids = if self.overlay_open {
            vec![N_STAGE, N_INSPECTOR]
        } else {
            vec![N_STAGE]
        };

        // ── taffy tree (all geometry) ────────────────────────────────
        let mut nodes = vec![
            LayoutNode {
                id: N_ROOT,
                styles: styles[&N_ROOT].clone(),
                children: vec![N_TOP, N_BODY, N_FILMSTRIP, N_STATUS, N_OVERLAY_BADGE],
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
                children: body_kids.clone(),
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
                measure: Some((available.0, 28.0)),
            },
            LayoutNode {
                id: N_OVERLAY_BADGE,
                styles: styles[&N_OVERLAY_BADGE].clone(),
                children: vec![],
                measure: Some((84.0, 28.0)),
            },
        ];
        if self.overlay_open {
            nodes.push(LayoutNode {
                id: N_INSPECTOR,
                styles: styles[&N_INSPECTOR].clone(),
                children: vec![N_JSON],
                measure: None,
            });
            nodes.push(LayoutNode {
                id: N_JSON,
                styles: styles[&N_JSON].clone(),
                children: vec![],
                measure: Some((256.0, 300.0)),
            });
        }
        for i in 0..N_THUMBS {
            let id = N_THUMB0 + i as NodeId;
            nodes.push(LayoutNode {
                id,
                styles: styles[&id].clone(),
                children: vec![],
                measure: Some((72.0, 72.0)),
            });
        }

        let t_layout0 = self.plugin.session.read().trace.now_us();
        let rects = layout_tree(
            &nodes,
            N_ROOT,
            (screen.min.x, screen.min.y),
            available,
        );
        let t_layout1 = self.plugin.session.read().trace.now_us();

        // ── paint from resolve_visuals (styles only) ─────────────────
        let t_paint0 = self.plugin.session.read().trace.now_us();
        let label_for = |id: NodeId| -> String {
            match id {
                N_TITLE => title.clone(),
                N_BTN_LOAD => load_l.clone(),
                N_BTN_PICK => pick_l.clone(),
                N_BTN_REJECT => reject_l.clone(),
                N_BTN_STAR => star_l.clone(),
                N_PHOTO_LABEL => photo_label.clone(),
                N_STATUS => status_text.clone(),
                N_OVERLAY_BADGE => badge.clone(),
                N_JSON => json_text.clone(),
                N_PHOTO => {
                    if photo.verdict.is_empty() {
                        String::new()
                    } else {
                        photo.verdict.into()
                    }
                }
                id if (N_THUMB0..N_THUMB0 + N_THUMBS as NodeId).contains(&id) => {
                    let i = (id - N_THUMB0) as usize;
                    self.photos
                        .get(i)
                        .map(|p| {
                            if p.verdict.is_empty() {
                                String::new()
                            } else {
                                p.verdict.chars().take(1).collect()
                            }
                        })
                        .unwrap_or_default()
                }
                _ => String::new(),
            }
        };

        // Stable paint order (parents under children)
        let paint_order: Vec<NodeId> = [
            N_ROOT,
            N_TOP,
            N_TITLE,
            N_BTN_LOAD,
            N_BTN_PICK,
            N_BTN_REJECT,
            N_BTN_STAR,
            N_BODY,
            N_STAGE,
            N_PHOTO,
            N_PHOTO_LABEL,
            N_INSPECTOR,
            N_JSON,
            N_FILMSTRIP,
        ]
        .into_iter()
        .chain((0..N_THUMBS).map(|i| N_THUMB0 + i as NodeId))
        .chain([N_STATUS, N_OVERLAY_BADGE])
        .collect();

        for id in paint_order {
            let Some(r) = rects.get(&id) else {
                continue;
            };
            if r.w < 0.5 || r.h < 0.5 {
                continue;
            }
            let st = styles.get(&id).cloned().unwrap_or_default();
            let v = resolve_visuals(&st);
            if v.display_none {
                continue;
            }
            let er = to_erect(r);
            let label = label_for(id);
            // Absolute badge on foreground layer
            if id == N_OVERLAY_BADGE {
                let layer = LayerId::new(Order::Foreground, Id::new("badge"));
                let p = ctx.layer_painter(layer);
                let fill = v
                    .fill_painted()
                    .map(c32)
                    .unwrap_or(Color32::from_rgb(120, 169, 255));
                let rad = v.rounding.unwrap_or(8.0);
                p.rect_filled(er, rad, fill);
                p.text(
                    er.center(),
                    Align2::CENTER_CENTER,
                    &label,
                    FontId::proportional(v.font_size.unwrap_or(11.0)),
                    v.color_painted()
                        .map(c32)
                        .unwrap_or(Color32::from_rgb(10, 10, 20)),
                );
            } else {
                paint_node(ui, er, &v, &label);
            }
        }
        let t_paint1 = self.plugin.session.read().trace.now_us();

        // ── hit testing from taffy rects ──────────────────────────────
        let t_interact0 = self.plugin.session.read().trace.now_us();
        let hit = |id: NodeId| -> Option<ERect> {
            let r = rects.get(&id)?;
            let st = styles.get(&id)?;
            let v = resolve_visuals(st);
            if v.display_none || r.w < 1.0 || r.h < 1.0 {
                return None;
            }
            Some(to_erect(r))
        };

        if let Some(er) = hit(N_OVERLAY_BADGE) {
            if ui
                .interact(er, Id::new("badge"), Sense::click())
                .clicked()
            {
                self.overlay_open = !self.overlay_open;
                if self.overlay_open {
                    self.refresh_json_panel();
                }
                self.status = if self.overlay_open {
                    "Inspector open".into()
                } else {
                    "Inspector closed".into()
                };
                if recording {
                    self.plugin.session.read().trace.instant(
                        "user.overlay_toggle",
                        "egui,input",
                        Some(json!({ "open": self.overlay_open })),
                    );
                }
            }
        }
        if let Some(er) = hit(N_BTN_LOAD) {
            if ui.interact(er, Id::new("load"), Sense::click()).clicked() {
                self.load_catalog_via_network();
                if recording {
                    self.plugin.session.read().trace.instant(
                        "user.load_catalog",
                        "egui,input",
                        None,
                    );
                }
            }
        }
        if let Some(er) = hit(N_BTN_PICK) {
            if ui.interact(er, Id::new("pick"), Sense::click()).clicked() {
                self.photos[self.selected].verdict = "pick";
                self.status = format!("Pick · {}", self.photos[self.selected].name);
                if self.overlay_open {
                    self.refresh_json_panel();
                }
            }
        }
        if let Some(er) = hit(N_BTN_REJECT) {
            if ui.interact(er, Id::new("reject"), Sense::click()).clicked() {
                self.photos[self.selected].verdict = "reject";
                self.status = format!("Reject · {}", self.photos[self.selected].name);
                if self.overlay_open {
                    self.refresh_json_panel();
                }
            }
        }
        if let Some(er) = hit(N_BTN_STAR) {
            if ui.interact(er, Id::new("star"), Sense::click()).clicked() {
                let stars = {
                    let s = &mut self.photos[self.selected].stars;
                    *s = if *s >= 5 { 0 } else { *s + 1 };
                    *s
                };
                let name = self.photos[self.selected].name.clone();
                self.status = format!("★ {stars} · {name}");
                if self.overlay_open {
                    self.refresh_json_panel();
                }
            }
        }
        for i in 0..N_THUMBS {
            let id = N_THUMB0 + i as NodeId;
            if let Some(er) = hit(id) {
                if ui
                    .interact(er, Id::new(("thumb", i)), Sense::click())
                    .clicked()
                {
                    self.selected = i;
                    self.status = format!("Selected · {}", self.photos[i].name);
                    if self.overlay_open {
                        self.refresh_json_panel();
                    }
                }
            }
        }
        let t_interact1 = self.plugin.session.read().trace.now_us();

        // ── CDP snapshot (same rects + styles) ───────────────────────
        let t_snapshot0 = self.plugin.session.read().trace.now_us();
        let mut snap_nodes = Vec::new();
        let push = |out: &mut Vec<WidgetNode>,
                    id: NodeId,
                    role: &str,
                    name: String,
                    parent: Option<NodeId>,
                    children: Vec<NodeId>| {
            let r = rects
                .get(&id)
                .copied()
                .unwrap_or(Rect::new(0.0, 0.0, 1.0, 1.0));
            let st = styles.get(&id).cloned().unwrap_or_default();
            let mut wn = WidgetNode::new(id, role, name)
                .with_rect(r)
                .with_children(children)
                .with_styles(st)
                .with_style_source("theme.cull");
            if let Some(p) = parent {
                wn = wn.with_parent(p);
            }
            out.push(wn);
        };

        push(
            &mut snap_nodes,
            N_ROOT,
            "Window",
            "peegui demo".into(),
            None,
            vec![N_TOP, N_BODY, N_FILMSTRIP, N_STATUS, N_OVERLAY_BADGE],
        );
        push(
            &mut snap_nodes,
            N_TOP,
            "Toolbar",
            "chrome".into(),
            Some(N_ROOT),
            vec![N_TITLE, N_BTN_LOAD, N_BTN_PICK, N_BTN_REJECT, N_BTN_STAR],
        );
        push(
            &mut snap_nodes,
            N_TITLE,
            "StaticText",
            title,
            Some(N_TOP),
            vec![],
        );
        for (id, lab) in [
            (N_BTN_LOAD, load_l),
            (N_BTN_PICK, pick_l),
            (N_BTN_REJECT, reject_l),
            (N_BTN_STAR, star_l),
        ] {
            push(&mut snap_nodes, id, "button", lab, Some(N_TOP), vec![]);
        }
        push(
            &mut snap_nodes,
            N_BODY,
            "Pane",
            "body".into(),
            Some(N_ROOT),
            body_kids.clone(),
        );
        push(
            &mut snap_nodes,
            N_STAGE,
            "Pane",
            "stage".into(),
            Some(N_BODY),
            vec![N_PHOTO, N_PHOTO_LABEL],
        );
        push(
            &mut snap_nodes,
            N_PHOTO,
            "Image",
            photo.name.clone(),
            Some(N_STAGE),
            vec![],
        );
        push(
            &mut snap_nodes,
            N_PHOTO_LABEL,
            "StaticText",
            photo_label,
            Some(N_STAGE),
            vec![],
        );
        if self.overlay_open {
            push(
                &mut snap_nodes,
                N_INSPECTOR,
                "Pane",
                "inspector".into(),
                Some(N_BODY),
                vec![N_JSON],
            );
            let jn = WidgetNode::new(N_JSON, "pre", json_text)
                .with_rect(rects.get(&N_JSON).copied().unwrap_or(Rect::new(0.0, 0.0, 1.0, 1.0)))
                .with_parent(N_INSPECTOR)
                .with_styles(styles[&N_JSON].clone())
                .with_style_source("theme.cull")
                .with_attr("data-kind", "json")
                .with_attr("id", "json");
            snap_nodes.push(jn);
        }
        push(
            &mut snap_nodes,
            N_FILMSTRIP,
            "Pane",
            "filmstrip".into(),
            Some(N_ROOT),
            thumb_ids.clone(),
        );
        for i in 0..N_THUMBS {
            let id = N_THUMB0 + i as NodeId;
            push(
                &mut snap_nodes,
                id,
                "button",
                self.photos[i].name.clone(),
                Some(N_FILMSTRIP),
                vec![],
            );
        }
        push(
            &mut snap_nodes,
            N_STATUS,
            "StatusBar",
            status_text,
            Some(N_ROOT),
            vec![],
        );
        push(
            &mut snap_nodes,
            N_OVERLAY_BADGE,
            "button",
            badge,
            Some(N_ROOT),
            vec![],
        );

        self.plugin.push_snapshot(Snapshot::from_nodes(
            N_ROOT,
            snap_nodes,
            Rect::new(screen.min.x, screen.min.y, screen.width(), screen.height()),
            "peegui demo",
        ));
        self.plugin.paint_highlight(&ctx);
        let t_snapshot1 = self.plugin.session.read().trace.now_us();
        let t1 = self.plugin.session.read().trace.now_us();

        if recording {
            let dt_s = ctx.input(|i| i.unstable_dt);
            let net_n = self.plugin.session.read().network.log.len();
            let widgets = self.plugin.session.read().snapshot.nodes.len();
            self.plugin.session.read().trace.frame_report(&FrameReport {
                t0,
                t_layout0,
                t_layout1: t_layout1.max(t_layout0 + 50),
                t_paint0,
                t_paint1: t_paint1.max(t_paint0 + 50),
                t_snapshot0,
                t_snapshot1: t_snapshot1.max(t_snapshot0 + 50),
                t_interact0,
                t_interact1: t_interact1.max(t_interact0 + 1),
                t1: t1.max(t0 + 500),
                dt_s,
                widgets,
                network_log: Some(net_n),
                args: Some(json!({
                    "selected": self.selected,
                    "overlay": self.overlay_open,
                    "layout": "taffy",
                })),
            });
        }

        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }
}
