//! Resolve CSS-ish style bags into host-usable paint/layout visuals.
//!
//! Pure (no egui). Hosts map [`ResolvedVisuals`] onto widgets.
//!
//! ## Phases
//! 1. fill / text / radius / font-size / opacity / font-weight
//! 2. padding / margin / border / width / height
//! 3. absolute left/top when `position: absolute` (overlay)

use serde::{Deserialize, Serialize};

/// 8-bit sRGB + alpha.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Apply CSS opacity (0..=1) multiplicatively to alpha.
    pub fn with_opacity(mut self, opacity: f32) -> Self {
        let o = opacity.clamp(0.0, 1.0);
        self.a = ((self.a as f32) * o).round().clamp(0.0, 255.0) as u8;
        self
    }
}

/// Edge insets: top, right, bottom, left (CSS order).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Edges {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Edges {
    pub fn uniform(v: f32) -> Self {
        Self {
            top: v,
            right: v,
            bottom: v,
            left: v,
        }
    }

    pub fn is_zero(&self) -> bool {
        self.top == 0.0 && self.right == 0.0 && self.bottom == 0.0 && self.left == 0.0
    }
}

/// Font weight hint for hosts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FontWeight {
    #[default]
    Normal,
    Medium,
    Bold,
}

/// CSS `position` subset we honor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Position {
    #[default]
    Static,
    Absolute,
}

/// Resolved paint + layout from a style bag.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResolvedVisuals {
    pub fill: Option<Rgba>,
    pub color: Option<Rgba>,
    pub border_color: Option<Rgba>,
    pub border_width: f32,
    pub rounding: Option<f32>,
    pub font_size: Option<f32>,
    pub font_weight: FontWeight,
    pub opacity: f32,
    pub padding: Edges,
    pub margin: Edges,
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub min_width: Option<f32>,
    pub min_height: Option<f32>,
    pub max_width: Option<f32>,
    pub max_height: Option<f32>,
    pub position: Position,
    pub left: Option<f32>,
    pub top: Option<f32>,
    pub z_index: Option<i32>,
    pub display_none: bool,
    pub visibility_hidden: bool,
}

impl ResolvedVisuals {
    pub fn new() -> Self {
        Self {
            opacity: 1.0,
            ..Default::default()
        }
    }

    /// Effective fill after opacity.
    pub fn fill_painted(&self) -> Option<Rgba> {
        self.fill.map(|c| c.with_opacity(self.opacity))
    }

    /// Effective text color after opacity.
    pub fn color_painted(&self) -> Option<Rgba> {
        self.color.map(|c| c.with_opacity(self.opacity))
    }

    /// Effective border color after opacity.
    pub fn border_painted(&self) -> Option<Rgba> {
        self.border_color.map(|c| c.with_opacity(self.opacity))
    }

    /// Whether this should be laid out with absolute positioning (phase 3).
    pub fn is_overlay(&self) -> bool {
        self.position == Position::Absolute && (self.left.is_some() || self.top.is_some())
    }

    /// Content box size hint for hosts (`add_sized`).
    ///
    /// If only one of width/height is set, the other uses fallback.
    /// Padding is **not** included — use [`Self::border_box_size`].
    pub fn content_size(&self, fallback_w: f32, fallback_h: f32) -> (f32, f32) {
        let mut w = self.width.unwrap_or(fallback_w);
        let mut h = self.height.unwrap_or(fallback_h);
        if let Some(mw) = self.min_width {
            w = w.max(mw);
        }
        if let Some(mh) = self.min_height {
            h = h.max(mh);
        }
        if let Some(mw) = self.max_width {
            w = w.min(mw);
        }
        if let Some(mh) = self.max_height {
            h = h.min(mh);
        }
        (w.max(0.0), h.max(0.0))
    }

    /// Border-box size = content + padding + border (CSS `box-sizing: border-box`
    /// if width/height were meant as border box; here we treat width/height as
    /// content and **grow** the painted rect by padding+border).
    pub fn border_box_size(&self, fallback_w: f32, fallback_h: f32) -> (f32, f32) {
        let (cw, ch) = self.content_size(fallback_w, fallback_h);
        let w = cw
            + self.padding.left
            + self.padding.right
            + 2.0 * self.border_width;
        let h = ch
            + self.padding.top
            + self.padding.bottom
            + 2.0 * self.border_width;
        (w.max(0.0), h.max(0.0))
    }

    /// Inner content rect inside a border-box `outer` after border + padding.
    pub fn content_rect_in(&self, outer: crate::snapshot::Rect) -> crate::snapshot::Rect {
        let x = outer.x + self.border_width + self.padding.left;
        let y = outer.y + self.border_width + self.padding.top;
        let w = (outer.w - self.padding.left - self.padding.right - 2.0 * self.border_width)
            .max(0.0);
        let h = (outer.h - self.padding.top - self.padding.bottom - 2.0 * self.border_width)
            .max(0.0);
        crate::snapshot::Rect::new(x, y, w, h)
    }
}

/// Parse a CSS color into [`Rgba`].
pub fn parse_css_color(s: &str) -> Option<Rgba> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix('#') {
        if hex.len() == 6 {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            return Some(Rgba::rgb(r, g, b));
        }
        if hex.len() == 3 {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            return Some(Rgba::rgb(r, g, b));
        }
        if hex.len() == 8 {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            return Some(Rgba::rgba(r, g, b, a));
        }
    }
    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgb(")
        .or_else(|| lower.strip_prefix("rgba("))
        .and_then(|x| x.strip_suffix(')'))
    {
        let parts: Vec<_> = inner.split(',').map(|p| p.trim()).collect();
        if parts.len() >= 3 {
            let r: f32 = parts[0].parse().ok()?;
            let g: f32 = parts[1].parse().ok()?;
            let b: f32 = parts[2].parse().ok()?;
            let a: f32 = if parts.len() >= 4 {
                let t = parts[3];
                if t.contains('.') {
                    t.parse().unwrap_or(1.0)
                } else {
                    // 0-255 alpha rare but accept
                    t.parse::<f32>().unwrap_or(255.0) / 255.0
                }
            } else {
                1.0
            };
            return Some(Rgba::rgba(
                r.clamp(0.0, 255.0) as u8,
                g.clamp(0.0, 255.0) as u8,
                b.clamp(0.0, 255.0) as u8,
                (a.clamp(0.0, 1.0) * 255.0).round() as u8,
            ));
        }
    }
    match lower.as_str() {
        "white" => Some(Rgba::rgb(255, 255, 255)),
        "black" => Some(Rgba::rgb(0, 0, 0)),
        "red" => Some(Rgba::rgb(255, 0, 0)),
        "green" => Some(Rgba::rgb(0, 128, 0)),
        "blue" => Some(Rgba::rgb(0, 0, 255)),
        "transparent" => Some(Rgba::rgba(0, 0, 0, 0)),
        _ => None,
    }
}

/// Parse `12px`, `12`, `0.5` length (px assumed).
pub fn parse_css_px(s: &str) -> Option<f32> {
    let s = s.trim().to_ascii_lowercase();
    let s = s.strip_suffix("px").unwrap_or(&s).trim();
    s.parse().ok()
}

fn parse_opacity(s: &str) -> Option<f32> {
    let s = s.trim();
    if let Some(p) = s.strip_suffix('%') {
        let v: f32 = p.trim().parse().ok()?;
        return Some((v / 100.0).clamp(0.0, 1.0));
    }
    let v: f32 = s.parse().ok()?;
    Some(v.clamp(0.0, 1.0))
}

fn set_edge(edges: &mut Edges, side: &str, v: f32) {
    match side {
        "top" => edges.top = v,
        "right" => edges.right = v,
        "bottom" => edges.bottom = v,
        "left" => edges.left = v,
        _ => {}
    }
}

fn lookup<'a>(styles: &'a [(String, String)], key: &str) -> Option<&'a str> {
    styles
        .iter()
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

/// Resolve a CSS-ish style bag into paint/layout visuals.
///
/// Later entries win (same as CDP style_edits merge).
pub fn resolve_visuals(styles: &[(String, String)]) -> ResolvedVisuals {
    // Normalize keys once
    let bag: Vec<(String, String)> = styles
        .iter()
        .map(|(k, v)| (k.trim().to_ascii_lowercase().replace('_', "-"), v.clone()))
        .collect();

    let mut v = ResolvedVisuals::new();

    if let Some(s) = lookup(&bag, "background-color").or_else(|| lookup(&bag, "background")) {
        v.fill = parse_css_color(s);
    }
    if let Some(s) = lookup(&bag, "color") {
        v.color = parse_css_color(s);
    }
    if let Some(s) = lookup(&bag, "border-color")
        .or_else(|| lookup(&bag, "border-top-color"))
        .or_else(|| lookup(&bag, "border-right-color"))
        .or_else(|| lookup(&bag, "border-bottom-color"))
        .or_else(|| lookup(&bag, "border-left-color"))
    {
        v.border_color = parse_css_color(s);
    }
    // border-width: prefer uniform, else max of sides
    if let Some(s) = lookup(&bag, "border-width") {
        v.border_width = parse_css_px(s).unwrap_or(0.0);
    } else {
        let sides = ["border-top-width", "border-right-width", "border-bottom-width", "border-left-width"];
        let mut max_w = 0.0f32;
        for side in sides {
            if let Some(s) = lookup(&bag, side) {
                max_w = max_w.max(parse_css_px(s).unwrap_or(0.0));
            }
        }
        // also "border: 1px solid red" not fully parsed — skip
        v.border_width = max_w;
    }
    if let Some(s) = lookup(&bag, "border-radius") {
        v.rounding = parse_css_px(s);
    }
    if let Some(s) = lookup(&bag, "font-size") {
        v.font_size = parse_css_px(s);
    }
    if let Some(s) = lookup(&bag, "font-weight") {
        let sl = s.trim().to_ascii_lowercase();
        v.font_weight = match sl.as_str() {
            "bold" | "bolder" | "700" | "800" | "900" | "semibold" | "600" => FontWeight::Bold,
            "medium" | "500" => FontWeight::Medium,
            _ => FontWeight::Normal,
        };
    }
    if let Some(s) = lookup(&bag, "opacity") {
        v.opacity = parse_opacity(s).unwrap_or(1.0);
    }

    // padding
    if let Some(s) = lookup(&bag, "padding") {
        if let Some(px) = parse_css_px(s) {
            v.padding = Edges::uniform(px);
        }
    }
    for side in ["top", "right", "bottom", "left"] {
        if let Some(s) = lookup(&bag, &format!("padding-{side}")) {
            if let Some(px) = parse_css_px(s) {
                set_edge(&mut v.padding, side, px);
            }
        }
    }

    // margin
    if let Some(s) = lookup(&bag, "margin") {
        if let Some(px) = parse_css_px(s) {
            v.margin = Edges::uniform(px);
        }
    }
    for side in ["top", "right", "bottom", "left"] {
        if let Some(s) = lookup(&bag, &format!("margin-{side}")) {
            if let Some(px) = parse_css_px(s) {
                set_edge(&mut v.margin, side, px);
            }
        }
    }

    v.width = lookup(&bag, "width").and_then(parse_css_px);
    v.height = lookup(&bag, "height").and_then(parse_css_px);
    v.min_width = lookup(&bag, "min-width").and_then(parse_css_px);
    v.min_height = lookup(&bag, "min-height").and_then(parse_css_px);
    v.max_width = lookup(&bag, "max-width").and_then(parse_css_px);
    v.max_height = lookup(&bag, "max-height").and_then(parse_css_px);

    // position + overlay offsets (phase 3)
    if let Some(s) = lookup(&bag, "position") {
        let sl = s.trim().to_ascii_lowercase();
        v.position = if sl == "absolute" || sl == "fixed" {
            Position::Absolute
        } else {
            Position::Static
        };
    }
    v.left = lookup(&bag, "left").and_then(parse_css_px);
    v.top = lookup(&bag, "top").and_then(parse_css_px);
    if let Some(s) = lookup(&bag, "z-index") {
        if s.trim() != "auto" {
            v.z_index = s.trim().parse().ok();
        }
    }

    if let Some(s) = lookup(&bag, "display") {
        if s.trim().eq_ignore_ascii_case("none") {
            v.display_none = true;
        }
    }
    if let Some(s) = lookup(&bag, "visibility") {
        if s.trim().eq_ignore_ascii_case("hidden") {
            v.visibility_hidden = true;
        }
    }

    v
}

/// Expand content rect by padding/border for box-model projection.
pub fn content_to_padding_border_margin(
    content: crate::snapshot::Rect,
    v: &ResolvedVisuals,
) -> (crate::snapshot::Rect, crate::snapshot::Rect, crate::snapshot::Rect) {
    use crate::snapshot::Rect;
    let pad = Rect::new(
        content.x - v.padding.left,
        content.y - v.padding.top,
        content.w + v.padding.left + v.padding.right,
        content.h + v.padding.top + v.padding.bottom,
    );
    let border = Rect::new(
        pad.x - v.border_width,
        pad.y - v.border_width,
        pad.w + 2.0 * v.border_width,
        pad.h + 2.0 * v.border_width,
    );
    let margin = Rect::new(
        border.x - v.margin.left,
        border.y - v.margin.top,
        border.w + v.margin.left + v.margin.right,
        border.h + v.margin.top + v.margin.bottom,
    );
    (pad, border, margin)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bag(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect()
    }

    #[test]
    fn phase1_colors_radius_font_opacity() {
        let v = resolve_visuals(&bag(&[
            ("background-color", "rgb(30, 30, 30)"),
            ("color", "#ff0000"),
            ("border-radius", "8px"),
            ("font-size", "16px"),
            ("font-weight", "bold"),
            ("opacity", "0.5"),
        ]));
        assert_eq!(v.fill, Some(Rgba::rgb(30, 30, 30)));
        assert_eq!(v.color, Some(Rgba::rgb(255, 0, 0)));
        assert_eq!(v.rounding, Some(8.0));
        assert_eq!(v.font_size, Some(16.0));
        assert_eq!(v.font_weight, FontWeight::Bold);
        assert!((v.opacity - 0.5).abs() < 0.001);
        let painted = v.color_painted().unwrap();
        assert_eq!(painted.a, 128); // ~0.5 * 255
    }

    #[test]
    fn phase2_box_model_and_size() {
        let v = resolve_visuals(&bag(&[
            ("padding", "4px"),
            ("padding-left", "10px"),
            ("margin-top", "2px"),
            ("border-width", "1px"),
            ("border-color", "blue"),
            ("width", "120px"),
            ("height", "32px"),
            ("min-width", "80px"),
        ]));
        assert_eq!(v.padding.top, 4.0);
        assert_eq!(v.padding.left, 10.0);
        assert_eq!(v.margin.top, 2.0);
        assert_eq!(v.border_width, 1.0);
        assert_eq!(v.border_color, Some(Rgba::rgb(0, 0, 255)));
        assert_eq!(v.width, Some(120.0));
        assert_eq!(v.height, Some(32.0));
        assert_eq!(v.content_size(10.0, 10.0), (120.0, 32.0));
        // border box grows by pad L/R (10+4) + border*2 and pad T/B (4+4) + border*2
        let (bw, bh) = v.border_box_size(10.0, 10.0);
        assert!((bw - (120.0 + 10.0 + 4.0 + 2.0)).abs() < 0.01, "{bw}");
        assert!((bh - (32.0 + 4.0 + 4.0 + 2.0)).abs() < 0.01, "{bh}");
    }

    #[test]
    fn phase3_absolute_overlay() {
        let v = resolve_visuals(&bag(&[
            ("position", "absolute"),
            ("left", "40px"),
            ("top", "80px"),
            ("z-index", "3"),
        ]));
        assert_eq!(v.position, Position::Absolute);
        assert_eq!(v.left, Some(40.0));
        assert_eq!(v.top, Some(80.0));
        assert_eq!(v.z_index, Some(3));
        assert!(v.is_overlay());
    }

    #[test]
    fn display_none_and_visibility() {
        let v = resolve_visuals(&bag(&[("display", "none")]));
        assert!(v.display_none);
        let v = resolve_visuals(&bag(&[("visibility", "hidden")]));
        assert!(v.visibility_hidden);
    }

    #[test]
    fn later_entry_wins() {
        let v = resolve_visuals(&bag(&[
            ("color", "red"),
            ("color", "blue"),
        ]));
        assert_eq!(v.color, Some(Rgba::rgb(0, 0, 255)));
    }
}
