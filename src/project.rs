//! Pure projections from [`crate::snapshot::Snapshot`] into CDP-shaped values.
//!
//! These functions are side-effect free and unit-tested with fixture trees.

use crate::snapshot::{NodeId, Rect, Snapshot, WidgetNode};
use serde_json::{json, Value};

/// CSS box model quads as CDP `DOM.getBoxModel` returns them.
///
/// Each quad is 8 numbers: x1,y1,x2,y2,x3,y3,x4,y4 (TL, TR, BR, BL).
#[derive(Debug, Clone, PartialEq)]
pub struct BoxModel {
    pub content: [f64; 8],
    pub padding: [f64; 8],
    pub border: [f64; 8],
    pub margin: [f64; 8],
    pub width: f64,
    pub height: f64,
}

impl BoxModel {
    /// egui has no CSS box cascade — all quads equal the content rect.
    pub fn from_rect(rect: Rect) -> Self {
        let q = rect_to_quad(rect);
        Self {
            content: q,
            padding: q,
            border: q,
            margin: q,
            width: rect.w as f64,
            height: rect.h as f64,
        }
    }

    pub fn to_cdp_json(&self) -> Value {
        json!({
            "model": {
                "content": self.content.to_vec(),
                "padding": self.padding.to_vec(),
                "border": self.border.to_vec(),
                "margin": self.margin.to_vec(),
                "width": self.width,
                "height": self.height,
            }
        })
    }
}

fn rect_to_quad(r: Rect) -> [f64; 8] {
    let x1 = r.x as f64;
    let y1 = r.y as f64;
    let x2 = (r.x + r.w) as f64;
    let y2 = (r.y + r.h) as f64;
    // TL, TR, BR, BL
    [x1, y1, x2, y1, x2, y2, x1, y2]
}

/// Offset for synthetic text-node ids: `text_node_id = TEXT_NODE_BASE + widget_id`.
pub const TEXT_NODE_BASE: NodeId = 1_000_000;

/// Synthetic `#text` child id for a labeled widget (editable in Elements).
pub fn text_node_id(widget_id: NodeId) -> NodeId {
    TEXT_NODE_BASE + widget_id
}

/// Inverse of [`text_node_id`].
pub fn widget_id_from_text_node(text_id: NodeId) -> Option<NodeId> {
    if text_id >= TEXT_NODE_BASE {
        Some(text_id - TEXT_NODE_BASE)
    } else {
        None
    }
}

/// Whether this widget gets a synthetic `#text` child for label editing.
pub fn emits_text_child(node: &WidgetNode) -> bool {
    if node.name.is_empty() {
        return false;
    }
    matches!(
        node.tag.as_str(),
        "button" | "span" | "a" | "label" | "input" | "menuitem" | "option"
    ) || matches!(
        node.role.to_ascii_lowercase().as_str(),
        "button" | "statictext" | "label" | "link" | "menuitem"
    )
}

fn text_node_cdp(parent: &WidgetNode) -> Value {
    let tid = text_node_id(parent.id);
    json!({
        "nodeId": tid,
        "backendNodeId": tid,
        "nodeType": 3, // TEXT_NODE
        "nodeName": "#text",
        "localName": "",
        "nodeValue": parent.name,
        "childNodeCount": 0,
        "parentId": parent.id,
    })
}

/// Project a widget node to a CDP `DOM.Node` JSON object.
pub fn node_to_cdp(node: &WidgetNode, depth: i32, snapshot: &Snapshot) -> Value {
    let mut attrs: Vec<String> = Vec::new();
    attrs.push("data-egui-role".into());
    attrs.push(node.role.clone());
    if !node.name.is_empty() {
        attrs.push("aria-label".into());
        attrs.push(node.name.clone());
        attrs.push("name".into());
        attrs.push(node.name.clone());
    }
    if !node.value.is_empty() {
        attrs.push("value".into());
        attrs.push(node.value.clone());
    }
    for (k, v) in &node.attributes {
        attrs.push(k.clone());
        attrs.push(v.clone());
    }
    if !node.enabled {
        attrs.push("disabled".into());
        attrs.push("true".into());
    }

    let text_child = emits_text_child(node);
    let child_count = node.children.len() as i32 + i32::from(text_child);
    let mut obj = json!({
        "nodeId": node.id,
        "backendNodeId": node.backend_id,
        "nodeType": 1, // ELEMENT_NODE
        "nodeName": node.tag.to_ascii_uppercase(),
        "localName": node.tag.to_ascii_lowercase(),
        "nodeValue": "",
        "childNodeCount": child_count,
        "attributes": attrs,
    });

    if depth != 0 {
        let next_depth = if depth < 0 { -1 } else { depth - 1 };
        let mut children: Vec<Value> = node
            .children
            .iter()
            .filter_map(|cid| snapshot.get(*cid))
            .map(|c| node_to_cdp(c, next_depth, snapshot))
            .collect();
        if text_child {
            // Text first — matches typical HTML button content order.
            children.insert(0, text_node_cdp(node));
        }
        obj["children"] = Value::Array(children);
    }

    if let Some(parent) = node.parent_id {
        obj["parentId"] = json!(parent);
    }

    obj
}

/// Build the CDP document root for `DOM.getDocument`.
///
/// Structure mirrors a minimal HTML document:
/// `#document` → `HTML` (root widget) → children…
pub fn document_to_cdp(snapshot: &Snapshot, depth: i32) -> Value {
    let root = snapshot
        .get(snapshot.root_id)
        .map(|n| node_to_cdp(n, depth, snapshot))
        .unwrap_or_else(|| {
            json!({
                "nodeId": snapshot.root_id,
                "backendNodeId": snapshot.root_id,
                "nodeType": 1,
                "nodeName": "HTML",
                "localName": "html",
                "nodeValue": "",
                "childNodeCount": 0,
                "attributes": [],
            })
        });

    // Document node wraps the html element (Chrome expects nodeType 9).
    json!({
        "root": {
            "nodeId": 0,
            "backendNodeId": 0,
            "nodeType": 9,
            "nodeName": "#document",
            "localName": "",
            "nodeValue": "",
            "childNodeCount": 1,
            "children": [root],
            "documentURL": "egui://app",
            "baseURL": "egui://app",
            "xmlVersion": "",
        }
    })
}

/// Hit-test: smallest-area node whose rect contains (x, y). Prefer deepest leaves.
pub fn hit_test(snapshot: &Snapshot, x: f32, y: f32) -> Option<NodeId> {
    let mut best: Option<(NodeId, f32, usize)> = None;

    for node in &snapshot.nodes {
        let Some(rect) = node.rect else { continue };
        if !rect.contains(x, y) {
            continue;
        }
        let depth = depth_of(snapshot, node.id);
        let area = rect.area();
        let replace = match best {
            None => true,
            Some((_, best_area, best_depth)) => {
                depth > best_depth || (depth == best_depth && area < best_area)
            }
        };
        if replace {
            best = Some((node.id, area, depth));
        }
    }

    best.map(|(id, _, _)| id)
}

fn depth_of(snapshot: &Snapshot, id: NodeId) -> usize {
    let mut depth = 0;
    let mut cur = id;
    while let Some(node) = snapshot.get(cur) {
        match node.parent_id {
            Some(p) => {
                depth += 1;
                cur = p;
            }
            None => break,
        }
    }
    depth
}

/// Resolve box model for a node id.
///
/// When the node has padding/border/margin styles, quads expand outward from
/// the content rect (phase 2). Otherwise all quads equal the content rect.
pub fn box_model_for(snapshot: &Snapshot, node_id: NodeId) -> Option<BoxModel> {
    let widget_id = resolve_widget_id_for_geometry(node_id);
    let node = snapshot.get(widget_id)?;
    let rect = node.rect.or_else(|| {
        // Fall back to viewport for root-like nodes without rects.
        if widget_id == snapshot.root_id {
            Some(snapshot.viewport)
        } else {
            None
        }
    })?;
    let visuals = crate::visuals::resolve_visuals(&node.styles);
    let (pad, border, margin) =
        crate::visuals::content_to_padding_border_margin(rect, &visuals);
    Some(BoxModel {
        content: rect_to_quad(rect),
        padding: rect_to_quad(pad),
        border: rect_to_quad(border),
        margin: rect_to_quad(margin),
        width: rect.w as f64,
        height: rect.h as f64,
    })
}

/// CDP `DOM.describeNode` result.
pub fn describe_node(snapshot: &Snapshot, node_id: NodeId, depth: i32) -> Option<Value> {
    // Document id 0
    if node_id == 0 {
        return Some(json!({
            "node": document_to_cdp(snapshot, depth)["root"]
        }));
    }
    // Synthetic text child
    if let Some(parent_id) = widget_id_from_text_node(node_id) {
        let parent = snapshot.get(parent_id)?;
        if !emits_text_child(parent) {
            return None;
        }
        return Some(json!({ "node": text_node_cdp(parent) }));
    }
    let node = snapshot.get(node_id)?;
    Some(json!({ "node": node_to_cdp(node, depth, snapshot) }))
}

/// Resolve box model; text nodes use the parent widget rect.
pub fn resolve_widget_id_for_geometry(node_id: NodeId) -> NodeId {
    widget_id_from_text_node(node_id).unwrap_or(node_id)
}

/// One computed CSS property as Chrome's `CSS.getComputedStyleForNode` expects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputedProp {
    pub name: String,
    pub value: String,
}

impl ComputedProp {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
        }
    }
}

/// Build a CSS-ish computed style list for a node (pure).
///
/// Sources, in order (later overwrites earlier for the same name):
/// 1. layout defaults from tag/role
/// 2. geometry from [`WidgetNode::rect`] / viewport
/// 3. enabled → pointer-events / opacity
/// 4. host [`WidgetNode::styles`]
pub fn computed_props(snapshot: &Snapshot, node_id: NodeId) -> Option<Vec<ComputedProp>> {
    let node = snapshot.get(node_id)?;
    let mut map: Vec<(String, String)> = Vec::new();

    let push = |map: &mut Vec<(String, String)>, k: &str, v: String| {
        if let Some((_, existing)) = map.iter_mut().find(|(kk, _)| kk == k) {
            *existing = v;
        } else {
            map.push((k.to_string(), v));
        }
    };

    // Layout defaults
    let display = match node.tag.as_str() {
        "span" | "a" | "button" | "input" => "inline-block",
        "html" | "body" => "block",
        _ => "block",
    };
    push(&mut map, "display", display.into());
    push(&mut map, "box-sizing", "border-box".into());
    push(&mut map, "position", "absolute".into()); // egui screen space
    push(&mut map, "overflow", "visible".into());
    push(&mut map, "visibility", "visible".into());
    push(&mut map, "font-family", "sans-serif".into());
    push(&mut map, "font-size", "13px".into());
    push(&mut map, "line-height", "normal".into());
    push(&mut map, "color", "rgb(242, 244, 248)".into());
    push(&mut map, "background-color", "rgba(0, 0, 0, 0)".into());
    push(&mut map, "border-top-width", "0px".into());
    push(&mut map, "border-right-width", "0px".into());
    push(&mut map, "border-bottom-width", "0px".into());
    push(&mut map, "border-left-width", "0px".into());
    push(&mut map, "border-top-style", "none".into());
    push(&mut map, "border-right-style", "none".into());
    push(&mut map, "border-bottom-style", "none".into());
    push(&mut map, "border-left-style", "none".into());
    push(&mut map, "margin-top", "0px".into());
    push(&mut map, "margin-right", "0px".into());
    push(&mut map, "margin-bottom", "0px".into());
    push(&mut map, "margin-left", "0px".into());
    push(&mut map, "padding-top", "0px".into());
    push(&mut map, "padding-right", "0px".into());
    push(&mut map, "padding-bottom", "0px".into());
    push(&mut map, "padding-left", "0px".into());
    push(&mut map, "border-radius", "0px".into());
    push(&mut map, "opacity", "1".into());
    push(&mut map, "z-index", "auto".into());
    // Flex defaults (overwritten by host styles when present)
    push(&mut map, "flex-direction", "row".into());
    push(&mut map, "flex-wrap", "nowrap".into());
    push(&mut map, "flex-grow", "0".into());
    push(&mut map, "flex-shrink", "1".into());
    push(&mut map, "flex-basis", "auto".into());
    push(&mut map, "justify-content", "flex-start".into());
    push(&mut map, "align-items", "stretch".into());
    push(&mut map, "align-self", "auto".into());
    push(&mut map, "align-content", "stretch".into());
    push(&mut map, "gap", "0px".into());
    push(&mut map, "row-gap", "0px".into());
    push(&mut map, "column-gap", "0px".into());

    // Geometry
    let rect = node.rect.or_else(|| {
        if node_id == snapshot.root_id {
            Some(snapshot.viewport)
        } else {
            None
        }
    });
    if let Some(r) = rect {
        push(&mut map, "left", format_px(r.x));
        push(&mut map, "top", format_px(r.y));
        push(&mut map, "width", format_px(r.w));
        push(&mut map, "height", format_px(r.h));
        push(&mut map, "right", format_px(r.x + r.w));
        push(&mut map, "bottom", format_px(r.y + r.h));
    }

    if !node.enabled {
        push(&mut map, "pointer-events", "none".into());
        push(&mut map, "opacity", "0.5".into());
    } else {
        push(&mut map, "pointer-events", "auto".into());
    }

    // Host styles (last wins)
    for (k, v) in &node.styles {
        push(&mut map, &normalize_css_name(k), v.clone());
    }

    // Role/tag meta as custom properties (devtools-friendly)
    push(&mut map, "--egui-role", node.role.clone());
    push(&mut map, "--egui-tag", node.tag.clone());
    if !node.name.is_empty() {
        push(&mut map, "--egui-name", node.name.clone());
    }

    Some(
        map.into_iter()
            .map(|(name, value)| ComputedProp { name, value })
            .collect(),
    )
}

fn format_px(v: f32) -> String {
    if (v - v.round()).abs() < 0.001 {
        format!("{}px", v.round() as i32)
    } else {
        format!("{v:.2}px")
    }
}

fn normalize_css_name(name: &str) -> String {
    name.trim().to_ascii_lowercase().replace('_', "-")
}

/// CDP JSON for `CSS.getComputedStyleForNode`.
///
/// Text nodes resolve to their parent widget (Chrome often selects `#text`).
pub fn computed_style_cdp(snapshot: &Snapshot, node_id: NodeId) -> Option<Value> {
    let owner = style_owner_id(node_id);
    let props = computed_props(snapshot, owner)?;
    let computed_style: Vec<Value> = props
        .into_iter()
        .map(|p| json!({ "name": p.name, "value": p.value }))
        .collect();
    Some(json!({ "computedStyle": computed_style }))
}

/// Style sheet id for a node's editable host styles (node-scoped for CDP writes).
pub fn style_sheet_id(node_id: NodeId) -> String {
    format!("egui-style-{node_id}")
}

/// Style sheet id for a node's geometry rule.
pub fn geometry_sheet_id(node_id: NodeId) -> String {
    format!("egui-geometry-{node_id}")
}

/// Inline style sheet id for a node.
pub fn inline_sheet_id(node_id: NodeId) -> String {
    format!("inline-{node_id}")
}

/// Parse `styleSheetId` → node id for editable sheets we emit.
pub fn node_id_from_style_sheet(style_sheet_id: &str) -> Option<NodeId> {
    for prefix in ["egui-style-", "egui-geometry-", "inline-"] {
        if let Some(rest) = style_sheet_id.strip_prefix(prefix) {
            return rest.parse().ok();
        }
    }
    // Legacy unscoped sheets (best-effort: not node-addressable)
    None
}

/// Parse a CSS declaration block: `color: red; font-size: 13px`.
pub fn parse_css_declarations(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for part in text.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some((k, v)) = part.split_once(':') else {
            continue;
        };
        let name = normalize_css_name(k);
        let value = v.trim().to_string();
        if name.is_empty() || value.is_empty() {
            continue;
        }
        // Skip CSS comments leftovers
        if name.starts_with("/*") {
            continue;
        }
        out.push((name, value));
    }
    out
}

/// Serialize declarations to cssText.
pub fn css_text_from_props(props: &[(String, String)]) -> String {
    props
        .iter()
        .map(|(k, v)| format!("{}: {};", normalize_css_name(k), v))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Build a CDP `CSS.CSSStyle` object from props.
///
/// Includes per-property `range` / `text` so DevTools Styles pane can render
/// and edit entries (Chrome is picky about these fields).
pub fn css_style_object(props: &[(String, String)], style_sheet_id: &str) -> Value {
    let mut css_properties: Vec<Value> = Vec::new();
    let mut col = 0usize;
    let mut parts: Vec<String> = Vec::new();
    for (i, (k, v)) in props.iter().enumerate() {
        if i > 0 {
            col += 1; // joining space in cssText
        }
        let name = normalize_css_name(k);
        let text = format!("{name}: {v};");
        let start = col;
        let end = start + text.len();
        css_properties.push(json!({
            "name": name,
            "value": v,
            "implicit": false,
            "text": text,
            "disabled": false,
            "parsedOk": true,
            "range": {
                "startLine": 0,
                "startColumn": start,
                "endLine": 0,
                "endColumn": end,
            }
        }));
        parts.push(text);
        col = end;
    }
    let css_text = parts.join(" ");
    json!({
        "styleSheetId": style_sheet_id,
        "cssText": css_text,
        "cssProperties": css_properties,
        "shorthandEntries": [],
        "range": {
            "startLine": 0,
            "startColumn": 0,
            "endLine": 0,
            "endColumn": css_text.len(),
        }
    })
}

/// Map text-node or element id → widget id that owns styles/geometry.
pub fn style_owner_id(node_id: NodeId) -> NodeId {
    widget_id_from_text_node(node_id).unwrap_or(node_id)
}

/// CDP JSON for `CSS.getMatchedStylesForNode`.
///
/// Emits node-scoped sheet ids so `CSS.setStyleTexts` can address them.
/// Text nodes resolve to their parent widget (Chrome often selects `#text`).
pub fn matched_styles_cdp(snapshot: &Snapshot, node_id: NodeId) -> Option<Value> {
    let owner = style_owner_id(node_id);
    let node = snapshot.get(owner)?;
    let mut matched = Vec::new();

    if let Some(r) = node.rect {
        let props = vec![
            ("left".into(), format_px(r.x)),
            ("top".into(), format_px(r.y)),
            ("width".into(), format_px(r.w)),
            ("height".into(), format_px(r.h)),
            ("position".into(), "absolute".into()),
        ];
        let sheet = geometry_sheet_id(owner);
        matched.push(json!({
            "rule": {
                "styleSheetId": sheet.clone(),
                "selectorList": {
                    "text": node.tag,
                    "selectors": [{ "text": node.tag, "range": null }]
                },
                "origin": "inspector",
                "style": css_style_object(&props, &sheet),
            },
            "matchingSelectors": [0],
        }));
    }

    // Always expose an editable style rule (even if empty) so DevTools can add props.
    let style_props: Vec<(String, String)> = node
        .styles
        .iter()
        .map(|(k, v)| (normalize_css_name(k), v.clone()))
        .collect();
    let sheet = style_sheet_id(owner);
    let origin_label = if node.style_source.is_empty() {
        "egui-widget".to_string()
    } else {
        node.style_source.clone()
    };
    matched.push(json!({
        "rule": {
            "styleSheetId": sheet.clone(),
            "selectorList": {
                "text": format!(".{} /* {} */", node.tag, origin_label),
                "selectors": [{ "text": format!(".{}", node.tag) }]
            },
            "origin": "regular",
            "style": css_style_object(&style_props, &sheet),
        },
        "matchingSelectors": [0],
    }));

    let inline_sheet = inline_sheet_id(owner);
    let inline_style = css_style_object(&style_props, &inline_sheet);

    Some(json!({
        // Top-level fields Chrome Styles pane always reads:
        "inlineStyle": inline_style,
        "attributesStyle": null,
        "matchedCSSRules": matched,
        "pseudoElements": [],
        "inherited": [],
        "cssKeyframesRules": [],
        "parentLayoutNodeId": node.parent_id,
    }))
}

/// CDP JSON for `CSS.getInlineStylesForNode`.
pub fn inline_styles_cdp(snapshot: &Snapshot, node_id: NodeId) -> Option<Value> {
    let owner = style_owner_id(node_id);
    let node = snapshot.get(owner)?;
    let sheet = inline_sheet_id(owner);
    let props: Vec<(String, String)> = node
        .styles
        .iter()
        .map(|(k, v)| (normalize_css_name(k), v.clone()))
        .collect();
    Some(json!({
        "inlineStyle": css_style_object(&props, &sheet),
        "attributesStyle": null,
    }))
}

/// `CSS.styleSheetAdded` payload for a synthetic sheet (register with DevTools).
pub fn style_sheet_added_event(
    style_sheet_id: &str,
    frame_id: &str,
    title: &str,
    disabled: bool,
) -> Value {
    json!({
        "header": {
            "styleSheetId": style_sheet_id,
            "frameId": frame_id,
            "sourceURL": format!("egui://styles/{style_sheet_id}"),
            "origin": "regular",
            "title": title,
            "disabled": disabled,
            "isInline": style_sheet_id.starts_with("inline-"),
            "isMutable": true,
            "isConstructed": false,
            "startLine": 0,
            "startColumn": 0,
            "length": 0,
            "endLine": 0,
            "endColumn": 0,
        }
    })
}

/// Resolve `CSS.setStyleTexts` edits into (node_id, props) and updated CSSStyle JSON.
///
/// Pure: does not mutate state. Caller applies via [`crate::snapshot::InspectState::apply_style_edit`].
pub fn plan_style_text_edits(
    snapshot: &Snapshot,
    edits: &[(String, String)], // (styleSheetId, text)
) -> Result<Vec<(NodeId, Vec<(String, String)>, Value)>, String> {
    let mut out = Vec::new();
    for (sheet_id, text) in edits {
        let nid = node_id_from_style_sheet(sheet_id)
            .ok_or_else(|| format!("unknown styleSheetId: {sheet_id}"))?;
        if snapshot.get(nid).is_none() {
            return Err(format!("node not found for style sheet: {sheet_id}"));
        }
        let props = parse_css_declarations(text);
        // Geometry sheet: still store as style edits (host may apply width/height).
        let style_json = css_style_object(&props, sheet_id);
        out.push((nid, props, style_json));
    }
    Ok(out)
}

/// Build a simple AccessKit-ish full AX tree JSON (Accessibility.getFullAXTree).
pub fn ax_tree(snapshot: &Snapshot) -> Value {
    let nodes: Vec<Value> = snapshot
        .nodes
        .iter()
        .map(|n| {
            let mut props = vec![
                json!({"name": "role", "value": {"type": "role", "value": n.role}}),
            ];
            if !n.name.is_empty() {
                props.push(json!({"name": "name", "value": {"type": "string", "value": n.name}}));
            }
            json!({
                "nodeId": n.id.to_string(),
                "ignored": false,
                "role": {"type": "role", "value": n.role},
                "name": {"type": "computedString", "value": n.name},
                "properties": props,
                "childIds": n.children.iter().map(|c| c.to_string()).collect::<Vec<_>>(),
                "backendDOMNodeId": n.backend_id,
            })
        })
        .collect();
    json!({ "nodes": nodes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::{Rect, Snapshot, WidgetNode};

    /// Shared fixture: window → panel → button "Save" + label.
    fn fixture() -> Snapshot {
        let root = WidgetNode::new(1, "Window", "Demo")
            .with_tag("html")
            .with_rect(Rect::new(0.0, 0.0, 400.0, 300.0))
            .with_children(vec![2]);
        let panel = WidgetNode::new(2, "Pane", "panel")
            .with_parent(1)
            .with_rect(Rect::new(10.0, 10.0, 200.0, 100.0))
            .with_children(vec![3, 4]);
        let button = WidgetNode::new(3, "button", "Save")
            .with_parent(2)
            .with_rect(Rect::new(20.0, 30.0, 80.0, 24.0));
        let label = WidgetNode::new(4, "StaticText", "Hello")
            .with_parent(2)
            .with_rect(Rect::new(20.0, 60.0, 120.0, 16.0));
        Snapshot::from_nodes(
            1,
            vec![root, panel, button, label],
            Rect::new(0.0, 0.0, 400.0, 300.0),
            "Demo",
        )
    }

    #[test]
    fn tree_projects_to_cdp_document_with_children() {
        let snap = fixture();
        let doc = document_to_cdp(&snap, -1);
        let root = &doc["root"];
        assert_eq!(root["nodeType"], 9);
        assert_eq!(root["nodeName"], "#document");
        let html = &root["children"][0];
        assert_eq!(html["nodeId"], 1);
        assert_eq!(html["localName"], "html");
        assert!(html["childNodeCount"].as_i64().unwrap() >= 1);
        let panel = &html["children"][0];
        assert_eq!(panel["nodeId"], 2);
        // Button is first element child; may be after #text of panel if any.
        let button = panel["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["localName"] == "button")
            .expect("button child");
        assert_eq!(button["localName"], "button");
        let attrs = button["attributes"].as_array().unwrap();
        // attributes are flat [k,v,k,v,...]
        let joined: String = attrs
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(joined.contains("Save"), "button should carry name: {joined}");
        // Synthetic #text child for label editing
        let text = button["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["nodeName"] == "#text")
            .expect("text child");
        assert_eq!(text["nodeValue"], "Save");
        assert_eq!(text["nodeId"], text_node_id(3));
    }

    #[test]
    fn box_model_from_rect_is_degenerate_without_padding_styles() {
        let snap = fixture();
        let bm = box_model_for(&snap, 3).expect("button box");
        assert_eq!(bm.width, 80.0);
        assert_eq!(bm.height, 24.0);
        // TL of content
        assert_eq!(bm.content[0], 20.0);
        assert_eq!(bm.content[1], 30.0);
        // No padding styles → all quads equal
        assert_eq!(bm.content, bm.padding);
        assert_eq!(bm.content, bm.margin);
        let json = bm.to_cdp_json();
        assert!(json["model"]["width"].as_f64().unwrap() > 0.0);
    }

    #[test]
    fn box_model_expands_with_padding_styles() {
        let root = WidgetNode::new(1, "Window", "Demo")
            .with_tag("html")
            .with_rect(Rect::new(0.0, 0.0, 400.0, 300.0))
            .with_children(vec![2]);
        let button = WidgetNode::new(2, "button", "Save")
            .with_parent(1)
            .with_rect(Rect::new(20.0, 30.0, 80.0, 24.0))
            .with_style("padding", "4px")
            .with_style("border-width", "2px")
            .with_style("margin", "1px");
        let snap = Snapshot::from_nodes(
            1,
            vec![root, button],
            Rect::new(0.0, 0.0, 400.0, 300.0),
            "Demo",
        );
        let bm = box_model_for(&snap, 2).unwrap();
        // padding expands outward by 4
        assert_eq!(bm.padding[0], 16.0); // 20-4
        assert_eq!(bm.padding[1], 26.0); // 30-4
        // border expands further by 2
        assert_eq!(bm.border[0], 14.0);
        assert_eq!(bm.border[1], 24.0);
    }

    #[test]
    fn hit_test_prefers_deepest_smallest() {
        let snap = fixture();
        // Inside button
        assert_eq!(hit_test(&snap, 25.0, 35.0), Some(3));
        // Inside panel but outside button/label
        assert_eq!(hit_test(&snap, 150.0, 50.0), Some(2));
        // Outside everything but in viewport/root
        assert_eq!(hit_test(&snap, 350.0, 250.0), Some(1));
        // Outside viewport entirely
        assert_eq!(hit_test(&snap, -5.0, -5.0), None);
    }

    #[test]
    fn describe_node_returns_node() {
        let snap = fixture();
        let d = describe_node(&snap, 3, 0).unwrap();
        assert_eq!(d["node"]["nodeId"], 3);
        assert_eq!(d["node"]["localName"], "button");
    }

    fn styled_fixture() -> Snapshot {
        let root = WidgetNode::new(1, "Window", "Demo")
            .with_tag("html")
            .with_rect(Rect::new(0.0, 0.0, 400.0, 300.0))
            .with_children(vec![2]);
        let button = WidgetNode::new(2, "button", "Save")
            .with_parent(1)
            .with_rect(Rect::new(20.0, 30.0, 80.0, 24.0))
            .with_style_source("theme.blend")
            .with_style("background-color", "rgb(30, 30, 30)")
            .with_style("color", "rgb(242, 244, 248)")
            .with_style("border-radius", "6px")
            .with_style("font-size", "13px");
        Snapshot::from_nodes(
            1,
            vec![root, button],
            Rect::new(0.0, 0.0, 400.0, 300.0),
            "Demo",
        )
    }

    #[test]
    fn computed_includes_geometry_and_host_styles() {
        let snap = styled_fixture();
        let props = computed_props(&snap, 2).expect("button");
        let get = |name: &str| {
            props
                .iter()
                .find(|p| p.name == name)
                .map(|p| p.value.as_str())
                .unwrap_or("")
        };
        assert_eq!(get("width"), "80px");
        assert_eq!(get("height"), "24px");
        assert_eq!(get("left"), "20px");
        assert_eq!(get("top"), "30px");
        assert_eq!(get("background-color"), "rgb(30, 30, 30)");
        assert_eq!(get("border-radius"), "6px");
        assert_eq!(get("display"), "inline-block");
        assert!(!props.is_empty());
        // CDP shape
        let cdp = computed_style_cdp(&snap, 2).unwrap();
        let arr = cdp["computedStyle"].as_array().unwrap();
        assert!(arr.len() >= 10);
        assert!(arr.iter().any(|p| p["name"] == "width" && p["value"] == "80px"));
    }

    #[test]
    fn matched_styles_emits_geometry_and_theme_rules() {
        let snap = styled_fixture();
        let m = matched_styles_cdp(&snap, 2).unwrap();
        let rules = m["matchedCSSRules"].as_array().unwrap();
        assert!(rules.len() >= 2, "geometry + theme: {m}");
        let sheets: Vec<&str> = rules
            .iter()
            .filter_map(|r| r["rule"]["styleSheetId"].as_str())
            .collect();
        assert!(sheets.iter().any(|s| *s == "egui-geometry-2"), "{sheets:?}");
        assert!(sheets.iter().any(|s| *s == "egui-style-2"), "{sheets:?}");
        // Chrome Styles pane requires top-level inlineStyle
        assert!(m.get("inlineStyle").is_some(), "missing inlineStyle: {m}");
        assert!(
            m["inlineStyle"]["cssProperties"]
                .as_array()
                .map(|a| !a.is_empty())
                .unwrap_or(false),
            "inlineStyle empty: {m}"
        );
    }

    #[test]
    fn matched_and_computed_resolve_text_node_to_parent() {
        let snap = styled_fixture();
        let tid = text_node_id(2);
        let m = matched_styles_cdp(&snap, tid).expect("text node matched");
        assert!(
            m["matchedCSSRules"].as_array().unwrap().len() >= 2,
            "{m}"
        );
        let c = computed_style_cdp(&snap, tid).expect("text node computed");
        let arr = c["computedStyle"].as_array().unwrap();
        assert!(
            arr.iter()
                .any(|p| p["name"] == "background-color" && p["value"] == "rgb(30, 30, 30)"),
            "{c}"
        );
    }

    #[test]
    fn computed_missing_node_is_none() {
        let snap = styled_fixture();
        assert!(computed_props(&snap, 99).is_none());
    }

    #[test]
    fn parse_css_declarations_basic() {
        let p = parse_css_declarations("color: red; background-color: rgb(1, 2, 3);");
        assert_eq!(p.len(), 2);
        assert_eq!(p[0], ("color".into(), "red".into()));
        assert_eq!(p[1], ("background-color".into(), "rgb(1, 2, 3)".into()));
    }

    #[test]
    fn plan_style_text_edits_maps_sheet_to_node() {
        let snap = styled_fixture();
        let planned = plan_style_text_edits(
            &snap,
            &[("egui-style-2".into(), "color: #ff0000; border-radius: 12px;".into())],
        )
        .unwrap();
        assert_eq!(planned.len(), 1);
        assert_eq!(planned[0].0, 2);
        assert!(planned[0]
            .1
            .iter()
            .any(|(k, v)| k == "color" && v == "#ff0000"));
    }
}
