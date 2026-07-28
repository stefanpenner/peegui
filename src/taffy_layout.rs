//! Map CSS-ish style bags → taffy layout and compute rects for a node tree.

use crate::snapshot::{NodeId, Rect, Snapshot};
use crate::visuals::parse_css_px;
use std::collections::HashMap;
use taffy::prelude::*;
use taffy::style::{
    Dimension, LengthPercentage, LengthPercentageAuto, Overflow, Position as TaffyPosition,
};

/// Input node for layout (id + styles + optional children order + measure hint).
#[derive(Debug, Clone)]
pub struct LayoutNode {
    pub id: NodeId,
    pub styles: Vec<(String, String)>,
    pub children: Vec<NodeId>,
    /// Fallback measure when width/height auto (e.g. text).
    pub measure: Option<(f32, f32)>,
}

fn lookup<'a>(styles: &'a [(String, String)], key: &str) -> Option<&'a str> {
    styles
        .iter()
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

fn dim_len(px: f32) -> Dimension {
    Dimension::from_length(px)
}

fn dim_pct(p: f32) -> Dimension {
    Dimension::from_percent(p / 100.0)
}

fn parse_dimension(s: &str) -> Dimension {
    let s = s.trim();
    if s.eq_ignore_ascii_case("auto") {
        return Dimension::AUTO;
    }
    if let Some(p) = s.strip_suffix('%') {
        if let Ok(v) = p.trim().parse::<f32>() {
            return dim_pct(v);
        }
    }
    if let Some(px) = parse_css_px(s) {
        return dim_len(px);
    }
    Dimension::AUTO
}

fn parse_lpa(s: &str) -> LengthPercentageAuto {
    let s = s.trim();
    if s.eq_ignore_ascii_case("auto") {
        return LengthPercentageAuto::AUTO;
    }
    if let Some(p) = s.strip_suffix('%') {
        if let Ok(v) = p.trim().parse::<f32>() {
            return LengthPercentageAuto::percent(v / 100.0);
        }
    }
    if let Some(px) = parse_css_px(s) {
        return LengthPercentageAuto::length(px);
    }
    LengthPercentageAuto::AUTO
}

fn parse_lp(s: &str) -> LengthPercentage {
    let s = s.trim();
    if let Some(p) = s.strip_suffix('%') {
        if let Ok(v) = p.trim().parse::<f32>() {
            return LengthPercentage::percent(v / 100.0);
        }
    }
    if let Some(px) = parse_css_px(s) {
        return LengthPercentage::length(px);
    }
    LengthPercentage::length(0.0)
}

fn edge_lpa(styles: &[(String, String)], prefix: &str) -> taffy::geometry::Rect<LengthPercentageAuto> {
    let uni = lookup(styles, prefix).map(parse_lpa);
    let side = |name: &str| {
        lookup(styles, &format!("{prefix}-{name}"))
            .map(parse_lpa)
            .or(uni)
            .unwrap_or(LengthPercentageAuto::length(0.0))
    };
    taffy::geometry::Rect {
        top: side("top"),
        bottom: side("bottom"),
        left: side("left"),
        right: side("right"),
    }
}

fn edge_lp(styles: &[(String, String)], prefix: &str) -> taffy::geometry::Rect<LengthPercentage> {
    let uni = lookup(styles, prefix).map(parse_lp);
    let side = |name: &str| {
        lookup(styles, &format!("{prefix}-{name}"))
            .map(parse_lp)
            .or(uni)
            .unwrap_or(LengthPercentage::length(0.0))
    };
    // also border-width uniform
    if prefix == "border" {
        if let Some(s) = lookup(styles, "border-width") {
            let v = parse_lp(s);
            return taffy::geometry::Rect {
                top: v,
                bottom: v,
                left: v,
                right: v,
            };
        }
    }
    taffy::geometry::Rect {
        top: side("top"),
        bottom: side("bottom"),
        left: side("left"),
        right: side("right"),
    }
}

/// Map a CSS-ish style bag to a taffy `Style`.
pub fn styles_to_taffy(styles: &[(String, String)]) -> Style {
    let bag: Vec<(String, String)> = styles
        .iter()
        .map(|(k, v)| (k.to_ascii_lowercase().replace('_', "-"), v.clone()))
        .collect();

    let mut style = Style::default();

    // display
    let disp = lookup(&bag, "display")
        .unwrap_or("block")
        .to_ascii_lowercase();
    style.display = match disp.as_str() {
        "none" => Display::None,
        "flex" => Display::Flex,
        "grid" => Display::Grid,
        _ => Display::Block,
    };

    if let Some(s) = lookup(&bag, "flex-direction") {
        style.flex_direction = match s.to_ascii_lowercase().as_str() {
            "column" => FlexDirection::Column,
            "column-reverse" => FlexDirection::ColumnReverse,
            "row-reverse" => FlexDirection::RowReverse,
            _ => FlexDirection::Row,
        };
    }
    if let Some(s) = lookup(&bag, "flex-wrap") {
        style.flex_wrap = match s.to_ascii_lowercase().as_str() {
            "wrap" => FlexWrap::Wrap,
            "wrap-reverse" => FlexWrap::WrapReverse,
            _ => FlexWrap::NoWrap,
        };
    }
    if let Some(s) = lookup(&bag, "flex-grow") {
        if let Ok(v) = s.trim().parse::<f32>() {
            style.flex_grow = v;
        }
    }
    if let Some(s) = lookup(&bag, "flex-shrink") {
        if let Ok(v) = s.trim().parse::<f32>() {
            style.flex_shrink = v;
        }
    }
    if let Some(s) = lookup(&bag, "justify-content") {
        style.justify_content = Some(match s.to_ascii_lowercase().as_str() {
            "center" => JustifyContent::CENTER,
            "flex-end" | "end" => JustifyContent::FLEX_END,
            "space-between" => JustifyContent::SPACE_BETWEEN,
            "space-around" => JustifyContent::SPACE_AROUND,
            "space-evenly" => JustifyContent::SPACE_EVENLY,
            _ => JustifyContent::FLEX_START,
        });
    }
    if let Some(s) = lookup(&bag, "align-items") {
        style.align_items = Some(match s.to_ascii_lowercase().as_str() {
            "center" => AlignItems::CENTER,
            "flex-end" | "end" => AlignItems::FLEX_END,
            "stretch" => AlignItems::STRETCH,
            "baseline" => AlignItems::BASELINE,
            _ => AlignItems::FLEX_START,
        });
    }
    // gap / row-gap / column-gap
    let mut gap_w = length(0.0);
    let mut gap_h = length(0.0);
    if let Some(s) = lookup(&bag, "gap") {
        if let Some(px) = parse_css_px(s) {
            gap_w = length(px);
            gap_h = length(px);
        }
    }
    if let Some(s) = lookup(&bag, "column-gap").or_else(|| lookup(&bag, "grid-column-gap")) {
        if let Some(px) = parse_css_px(s) {
            gap_w = length(px);
        }
    }
    if let Some(s) = lookup(&bag, "row-gap").or_else(|| lookup(&bag, "grid-row-gap")) {
        if let Some(px) = parse_css_px(s) {
            gap_h = length(px);
        }
    }
    style.gap = Size {
        width: gap_w,
        height: gap_h,
    };

    if let Some(s) = lookup(&bag, "flex-basis") {
        style.flex_basis = parse_dimension(s);
    }
    if let Some(s) = lookup(&bag, "align-self") {
        style.align_self = Some(match s.to_ascii_lowercase().as_str() {
            "center" => AlignItems::CENTER,
            "flex-end" | "end" => AlignItems::FLEX_END,
            "stretch" => AlignItems::STRETCH,
            "baseline" => AlignItems::BASELINE,
            "flex-start" | "start" => AlignItems::FLEX_START,
            _ => AlignItems::FLEX_START,
        });
    }
    if let Some(s) = lookup(&bag, "align-content") {
        style.align_content = Some(match s.to_ascii_lowercase().as_str() {
            "center" => AlignContent::CENTER,
            "flex-end" | "end" => AlignContent::FLEX_END,
            "space-between" => AlignContent::SPACE_BETWEEN,
            "space-around" => AlignContent::SPACE_AROUND,
            "space-evenly" => AlignContent::SPACE_EVENLY,
            "stretch" => AlignContent::STRETCH,
            _ => AlignContent::FLEX_START,
        });
    }
    if let Some(s) = lookup(&bag, "justify-items") {
        // taffy: justify_items on grid; map flex-ish values
        style.justify_items = Some(match s.to_ascii_lowercase().as_str() {
            "center" => AlignItems::CENTER,
            "end" | "flex-end" => AlignItems::FLEX_END,
            "stretch" => AlignItems::STRETCH,
            _ => AlignItems::FLEX_START,
        });
    }

    // size
    if let Some(s) = lookup(&bag, "width") {
        style.size.width = parse_dimension(s);
    }
    if let Some(s) = lookup(&bag, "height") {
        style.size.height = parse_dimension(s);
    }
    if let Some(s) = lookup(&bag, "min-width") {
        style.min_size.width = parse_dimension(s);
    }
    if let Some(s) = lookup(&bag, "min-height") {
        style.min_size.height = parse_dimension(s);
    }
    if let Some(s) = lookup(&bag, "max-width") {
        style.max_size.width = parse_dimension(s);
    }
    if let Some(s) = lookup(&bag, "max-height") {
        style.max_size.height = parse_dimension(s);
    }

    style.margin = edge_lpa(&bag, "margin");
    style.padding = edge_lp(&bag, "padding");
    // border width for layout box (border-width or border-*-width)
    style.border = edge_lp(&bag, "border");
    if let Some(s) = lookup(&bag, "border-width") {
        let v = parse_lp(s);
        style.border = taffy::geometry::Rect {
            top: v,
            bottom: v,
            left: v,
            right: v,
        };
    }

    // position + inset
    if let Some(s) = lookup(&bag, "position") {
        style.position = match s.to_ascii_lowercase().as_str() {
            "absolute" | "fixed" => TaffyPosition::Absolute,
            _ => TaffyPosition::Relative,
        };
    }
    if let Some(s) = lookup(&bag, "left") {
        style.inset.left = parse_lpa(s);
    }
    if let Some(s) = lookup(&bag, "top") {
        style.inset.top = parse_lpa(s);
    }
    if let Some(s) = lookup(&bag, "right") {
        style.inset.right = parse_lpa(s);
    }
    if let Some(s) = lookup(&bag, "bottom") {
        style.inset.bottom = parse_lpa(s);
    }

    // overflow (clip for layout purposes)
    if let Some(s) = lookup(&bag, "overflow")
        .or_else(|| lookup(&bag, "overflow-x"))
        .or_else(|| lookup(&bag, "overflow-y"))
    {
        let o = match s.to_ascii_lowercase().as_str() {
            "hidden" | "clip" => Overflow::Clip,
            "scroll" => Overflow::Scroll,
            _ => Overflow::Visible,
        };
        style.overflow = taffy::geometry::Point { x: o, y: o };
    }

    // box-sizing: we prefer border-box for CSS familiarity
    style.box_sizing = BoxSizing::BorderBox;

    style
}

/// CSS property names that map into **taffy layout** (live when host uses `layout_tree`).
pub const LAYOUT_CSS_PROPS: &[&str] = &[
    "display",
    "flex-direction",
    "flex-wrap",
    "flex-grow",
    "flex-shrink",
    "flex-basis",
    "justify-content",
    "align-items",
    "align-self",
    "align-content",
    "gap",
    "row-gap",
    "column-gap",
    "width",
    "height",
    "min-width",
    "min-height",
    "max-width",
    "max-height",
    "margin",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
    "padding",
    "padding-top",
    "padding-right",
    "padding-bottom",
    "padding-left",
    "border-width",
    "border-top-width",
    "border-right-width",
    "border-bottom-width",
    "border-left-width",
    "position",
    "left",
    "top",
    "right",
    "bottom",
    "overflow",
];

/// CSS property names that map into **paint** via [`crate::visuals::resolve_visuals`].
pub const PAINT_CSS_PROPS: &[&str] = &[
    "background-color",
    "color",
    "border-color",
    "border-width",
    "border-radius",
    "font-size",
    "font-weight",
    "opacity",
    "padding",
    "padding-top",
    "padding-right",
    "padding-bottom",
    "padding-left",
    "margin",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
    "width",
    "height",
    "min-width",
    "min-height",
    "max-width",
    "max-height",
    "position",
    "left",
    "top",
    "z-index",
    "display",
    "visibility",
];

/// Layout a forest described by `nodes` under `root_id` into absolute screen rects.
///
/// `origin` is the top-left of the root available box; `available` is its size.
pub fn layout_tree(
    nodes: &[LayoutNode],
    root_id: NodeId,
    origin: (f32, f32),
    available: (f32, f32),
) -> HashMap<NodeId, Rect> {
    let by_id: HashMap<NodeId, &LayoutNode> = nodes.iter().map(|n| (n.id, n)).collect();
    let mut tree: TaffyTree<()> = TaffyTree::new();
    let mut taffy_ids: HashMap<NodeId, taffy::NodeId> = HashMap::new();
    let mut measure_map: HashMap<taffy::NodeId, (f32, f32)> = HashMap::new();

    fn build(
        id: NodeId,
        by_id: &HashMap<NodeId, &LayoutNode>,
        tree: &mut TaffyTree<()>,
        taffy_ids: &mut HashMap<NodeId, taffy::NodeId>,
        measure_map: &mut HashMap<taffy::NodeId, (f32, f32)>,
    ) -> Option<taffy::NodeId> {
        let node = by_id.get(&id)?;
        let style = styles_to_taffy(&node.styles);
        let child_taffy: Vec<taffy::NodeId> = node
            .children
            .iter()
            .filter_map(|c| build(*c, by_id, tree, taffy_ids, measure_map))
            .collect();
        let tid = if child_taffy.is_empty() {
            let tid = tree.new_leaf(style).ok()?;
            if let Some(m) = node.measure {
                measure_map.insert(tid, m);
            }
            tid
        } else {
            tree.new_with_children(style, &child_taffy).ok()?
        };
        taffy_ids.insert(id, tid);
        Some(tid)
    }

    let Some(root_tid) = build(root_id, &by_id, &mut tree, &mut taffy_ids, &mut measure_map) else {
        return HashMap::new();
    };

    let _ = tree.compute_layout_with_measure(
        root_tid,
        Size {
            width: AvailableSpace::Definite(available.0),
            height: AvailableSpace::Definite(available.1),
        },
        |known_dimensions, _available_space, id, _node_context, _style| {
            let (mw, mh) = measure_map.get(&id).copied().unwrap_or((40.0, 20.0));
            Size {
                width: known_dimensions.width.unwrap_or(mw),
                height: known_dimensions.height.unwrap_or(mh),
            }
        },
    );

    // Collect absolute rects (accumulate parent offsets)
    let mut out = HashMap::new();
    fn walk(
        id: NodeId,
        parent_x: f32,
        parent_y: f32,
        by_id: &HashMap<NodeId, &LayoutNode>,
        taffy_ids: &HashMap<NodeId, taffy::NodeId>,
        tree: &TaffyTree<()>,
        out: &mut HashMap<NodeId, Rect>,
    ) {
        let Some(tid) = taffy_ids.get(&id) else {
            return;
        };
        let Ok(layout) = tree.layout(*tid) else {
            return;
        };
        let x = parent_x + layout.location.x;
        let y = parent_y + layout.location.y;
        out.insert(
            id,
            Rect::new(x, y, layout.size.width, layout.size.height),
        );
        if let Some(node) = by_id.get(&id) {
            for c in &node.children {
                walk(*c, x, y, by_id, taffy_ids, tree, out);
            }
        }
    }
    walk(
        root_id,
        origin.0,
        origin.1,
        &by_id,
        &taffy_ids,
        &tree,
        &mut out,
    );
    out
}

/// Build layout nodes from a snapshot (uses effective styles already on nodes).
pub fn layout_snapshot(snapshot: &Snapshot, origin: (f32, f32), available: (f32, f32)) -> HashMap<NodeId, Rect> {
    let nodes: Vec<LayoutNode> = snapshot
        .nodes
        .iter()
        .map(|n| LayoutNode {
            id: n.id,
            styles: n.styles.clone(),
            children: n.children.clone(),
            measure: Some((
                n.rect.map(|r| r.w).unwrap_or(40.0).max(1.0),
                n.rect.map(|r| r.h).unwrap_or(20.0).max(1.0),
            )),
        })
        .collect();
    layout_tree(&nodes, snapshot.root_id, origin, available)
}

/// Ensure flex defaults on a container style bag for demos.
pub fn with_flex_column(mut styles: Vec<(String, String)>) -> Vec<(String, String)> {
    if lookup(&styles, "display").is_none() {
        styles.push(("display".into(), "flex".into()));
        styles.push(("flex-direction".into(), "column".into()));
    }
    styles
}

pub fn with_flex_row(mut styles: Vec<(String, String)>) -> Vec<(String, String)> {
    if lookup(&styles, "display").is_none() {
        styles.push(("display".into(), "flex".into()));
        styles.push(("flex-direction".into(), "row".into()));
        styles.push(("align-items".into(), "center".into()));
        styles.push(("gap".into(), "8px".into()));
    }
    styles
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flex_row_lays_out_children() {
        let root = LayoutNode {
            id: 1,
            styles: vec![
                ("display".into(), "flex".into()),
                ("flex-direction".into(), "row".into()),
                ("gap".into(), "10px".into()),
                ("width".into(), "200px".into()),
                ("height".into(), "40px".into()),
            ],
            children: vec![2, 3],
            measure: None,
        };
        let a = LayoutNode {
            id: 2,
            styles: vec![
                ("width".into(), "40px".into()),
                ("height".into(), "20px".into()),
            ],
            children: vec![],
            measure: Some((40.0, 20.0)),
        };
        let b = LayoutNode {
            id: 3,
            styles: vec![
                ("width".into(), "40px".into()),
                ("height".into(), "20px".into()),
            ],
            children: vec![],
            measure: Some((40.0, 20.0)),
        };
        let rects = layout_tree(&[root, a, b], 1, (0.0, 0.0), (200.0, 40.0));
        let ra = rects.get(&2).unwrap();
        let rb = rects.get(&3).unwrap();
        assert!((ra.w - 40.0).abs() < 1.0, "{ra:?}");
        // second child after first + gap
        assert!(rb.x >= ra.x + ra.w + 9.0, "a={ra:?} b={rb:?}");
    }

    #[test]
    fn styles_to_taffy_flex_column() {
        let s = styles_to_taffy(&[
            ("display".into(), "flex".into()),
            ("flex-direction".into(), "column".into()),
            ("gap".into(), "8px".into()),
        ]);
        assert_eq!(s.display, Display::Flex);
        assert_eq!(s.flex_direction, FlexDirection::Column);
    }
}
