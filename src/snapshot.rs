//! Frame snapshot of an egui widget tree for CDP projection.
//!
//! Immediate-mode UIs rebuild every frame; a [`Snapshot`] is a point-in-time
//! capture of AccessKit-shaped nodes plus last-frame geometry.

use serde::{Deserialize, Serialize};

/// Stable-for-the-session integer node id used on the CDP wire.
pub type NodeId = i64;

/// Axis-aligned rect in logical points (egui screen space).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.w && py < self.y + self.h
    }

    pub fn area(&self) -> f32 {
        (self.w.max(0.0) * self.h.max(0.0)).max(0.0)
    }
}

/// One widget / a11y node in the snapshot tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WidgetNode {
    pub id: NodeId,
    /// Backend id (often same as `id`); CDP `backendNodeId`.
    pub backend_id: NodeId,
    pub parent_id: Option<NodeId>,
    pub children: Vec<NodeId>,
    /// AccessKit / ARIA role (e.g. `"button"`, `"generic"`, `"Window"`).
    pub role: String,
    /// AccessKit name / label.
    pub name: String,
    /// Optional value (text fields, etc.).
    pub value: String,
    pub rect: Option<Rect>,
    pub enabled: bool,
    /// HTML-like tag used when projecting to DOM (synthetic).
    pub tag: String,
    /// Extra attributes projected onto the fake DOM node.
    pub attributes: Vec<(String, String)>,
    /// Host-declared style properties (CSS-ish names → values).
    ///
    /// Used for Computed / Styles projection. Not a real CSS cascade —
    /// last write wins when the same key appears twice.
    pub styles: Vec<(String, String)>,
    /// Optional origin label for Styles pane (e.g. `"theme.blend"`, `"widget"`).
    pub style_source: String,
}

impl WidgetNode {
    pub fn new(id: NodeId, role: impl Into<String>, name: impl Into<String>) -> Self {
        let role = role.into();
        let tag = role_to_tag(&role);
        Self {
            id,
            backend_id: id,
            parent_id: None,
            children: Vec::new(),
            role,
            name: name.into(),
            value: String::new(),
            rect: None,
            enabled: true,
            tag,
            attributes: Vec::new(),
            styles: Vec::new(),
            style_source: "widget".into(),
        }
    }

    pub fn with_rect(mut self, rect: Rect) -> Self {
        self.rect = Some(rect);
        self
    }

    pub fn with_parent(mut self, parent: NodeId) -> Self {
        self.parent_id = Some(parent);
        self
    }

    pub fn with_children(mut self, children: Vec<NodeId>) -> Self {
        self.children = children;
        self
    }

    pub fn with_tag(mut self, tag: impl Into<String>) -> Self {
        self.tag = tag.into();
        self
    }

    pub fn with_attr(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.attributes.push((key.into(), value.into()));
        self
    }

    pub fn with_style(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.styles.push((key.into(), value.into()));
        self
    }

    pub fn with_styles(mut self, styles: Vec<(String, String)>) -> Self {
        self.styles = styles;
        self
    }

    pub fn with_style_source(mut self, source: impl Into<String>) -> Self {
        self.style_source = source.into();
        self
    }

    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Lookup a declared style value (last wins).
    pub fn style(&self, key: &str) -> Option<&str> {
        self.styles
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }
}

/// Full tree + viewport for one frame.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Root node id (document / window).
    pub root_id: NodeId,
    /// All nodes keyed by id (includes root).
    pub nodes: Vec<WidgetNode>,
    /// Viewport size in logical points.
    pub viewport: Rect,
    /// Monotonic revision; bumps when the host replaces the snapshot.
    pub revision: u64,
    /// Human title for discovery / Target info.
    pub title: String,
}

impl Snapshot {
    pub fn empty(title: impl Into<String>) -> Self {
        let root = WidgetNode::new(1, "RootWebArea", title)
            .with_tag("html")
            .with_rect(Rect::new(0.0, 0.0, 800.0, 600.0));
        Self {
            root_id: 1,
            nodes: vec![root],
            viewport: Rect::new(0.0, 0.0, 800.0, 600.0),
            revision: 0,
            title: "egui".into(),
        }
    }

    pub fn get(&self, id: NodeId) -> Option<&WidgetNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut WidgetNode> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    /// Build a snapshot from an ordered list of nodes. First node is treated as root
    /// unless `root_id` is set via the returned builder helpers.
    pub fn from_nodes(
        root_id: NodeId,
        nodes: Vec<WidgetNode>,
        viewport: Rect,
        title: impl Into<String>,
    ) -> Self {
        Self {
            root_id,
            nodes,
            viewport,
            revision: 1,
            title: title.into(),
        }
    }
}

/// Map AccessKit-ish roles to synthetic HTML tags for the Elements tree.
pub fn role_to_tag(role: &str) -> String {
    match role {
        "button" | "Button" => "button".into(),
        "textinput" | "TextInput" | "searchbox" | "SearchBox" => "input".into(),
        "statictext" | "StaticText" | "Label" | "label" => "span".into(),
        "image" | "Image" => "img".into(),
        "list" | "List" => "ul".into(),
        "listitem" | "ListItem" => "li".into(),
        "link" | "Link" => "a".into(),
        "checkbox" | "CheckBox" => "input".into(),
        "slider" | "Slider" => "input".into(),
        "scrollbar" | "ScrollBar" => "div".into(),
        "menu" | "Menu" => "menu".into(),
        "menuitem" | "MenuItem" => "menuitem".into(),
        "Window" | "window" | "RootWebArea" => "html".into(),
        "pane" | "Pane" | "group" | "Group" | "generic" | "GenericContainer" => "div".into(),
        "cell" | "Cell" => "td".into(),
        "row" | "Row" => "tr".into(),
        "table" | "Table" => "table".into(),
        other => {
            // Keep something DOM-looking.
            if other.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                other.to_ascii_lowercase()
            } else {
                "div".into()
            }
        }
    }
}

/// Highlight overlay state requested by CDP Overlay domain.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct HighlightState {
    pub node_id: Option<NodeId>,
    pub show: bool,
}

impl HighlightState {
    pub fn hide() -> Self {
        Self {
            node_id: None,
            show: false,
        }
    }

    pub fn show(node_id: NodeId) -> Self {
        Self {
            node_id: Some(node_id),
            show: true,
        }
    }
}

/// Shared inspect session state: latest snapshot + highlight command.
#[derive(Debug, Default)]
pub struct InspectState {
    pub snapshot: Snapshot,
    pub highlight: HighlightState,
    /// When true, host should prefer hit-test selection over normal input.
    pub inspect_mode: bool,
    /// Persistent style overrides from CDP edits, keyed by node id.
    ///
    /// Survives host `push_snapshot` / frame rebuilds. Merged onto node.styles
    /// when applying a new snapshot or when reading styles.
    pub style_edits: std::collections::HashMap<NodeId, Vec<(String, String)>>,
    /// Persistent label / accessible name edits from CDP (`DOM.setNodeValue`,
    /// `DOM.setAttributeValue` on name/aria-label).
    pub name_edits: std::collections::HashMap<NodeId, String>,
    /// HTTP log for Chrome Network panel.
    pub network: crate::network::NetworkState,
    /// Frame performance samples for Tracing / Performance.
    pub trace: crate::trace::TraceState,
    /// CDP IO streams (Tracing ReturnAsStream bodies).
    pub io: crate::io_stream::IoStreams,
}

impl InspectState {
    pub fn new(snapshot: Snapshot) -> Self {
        Self {
            snapshot,
            highlight: HighlightState::default(),
            inspect_mode: false,
            style_edits: std::collections::HashMap::new(),
            name_edits: std::collections::HashMap::new(),
            network: crate::network::NetworkState::default(),
            trace: crate::trace::TraceState::default(),
            io: crate::io_stream::IoStreams::default(),
        }
    }

    pub fn set_snapshot(&mut self, mut snapshot: Snapshot) {
        snapshot.revision = self.snapshot.revision.saturating_add(1).max(1);
        merge_style_edits_into(&mut snapshot, &self.style_edits);
        merge_name_edits_into(&mut snapshot, &self.name_edits);
        self.snapshot = snapshot;
    }

    pub fn replace_snapshot(&mut self, mut snapshot: Snapshot) {
        merge_style_edits_into(&mut snapshot, &self.style_edits);
        merge_name_edits_into(&mut snapshot, &self.name_edits);
        self.snapshot = snapshot;
    }

    /// Record a CDP style edit and apply it to the live snapshot node.
    pub fn apply_style_edit(&mut self, node_id: NodeId, props: Vec<(String, String)>) {
        // Merge into existing edits (last wins per key).
        let entry = self.style_edits.entry(node_id).or_default();
        for (k, v) in props {
            let k = k.to_ascii_lowercase().replace('_', "-");
            if let Some((_, existing)) = entry.iter_mut().find(|(kk, _)| kk == &k) {
                *existing = v;
            } else {
                entry.push((k, v));
            }
        }
        if let Some(node) = self.snapshot.get_mut(node_id) {
            if let Some(edits) = self.style_edits.get(&node_id) {
                for (k, v) in edits {
                    if let Some((_, existing)) =
                        node.styles.iter_mut().find(|(kk, _)| kk.eq_ignore_ascii_case(k))
                    {
                        *existing = v.clone();
                    } else {
                        node.styles.push((k.clone(), v.clone()));
                    }
                }
            }
        }
    }

    /// Styles currently effective for a node (snapshot + edits).
    pub fn effective_styles(&self, node_id: NodeId) -> Vec<(String, String)> {
        let mut out = Vec::new();
        if let Some(n) = self.snapshot.get(node_id) {
            out.extend(n.styles.iter().cloned());
        }
        if let Some(edits) = self.style_edits.get(&node_id) {
            for (k, v) in edits {
                if let Some((_, existing)) =
                    out.iter_mut().find(|(kk, _)| kk.eq_ignore_ascii_case(k))
                {
                    *existing = v.clone();
                } else {
                    out.push((k.clone(), v.clone()));
                }
            }
        }
        out
    }

    /// Label currently effective for a node (snapshot name + edits).
    pub fn effective_name(&self, node_id: NodeId) -> String {
        if let Some(n) = self.name_edits.get(&node_id) {
            return n.clone();
        }
        self.snapshot
            .get(node_id)
            .map(|n| n.name.clone())
            .unwrap_or_default()
    }

    /// Set label from CDP (element or its synthetic text child).
    pub fn apply_name_edit(&mut self, node_id: NodeId, name: String) {
        self.name_edits.insert(node_id, name.clone());
        if let Some(node) = self.snapshot.get_mut(node_id) {
            node.name = name;
        }
    }
}

fn merge_style_edits_into(
    snapshot: &mut Snapshot,
    edits: &std::collections::HashMap<NodeId, Vec<(String, String)>>,
) {
    for (nid, props) in edits {
        if let Some(node) = snapshot.get_mut(*nid) {
            for (k, v) in props {
                if let Some((_, existing)) =
                    node.styles.iter_mut().find(|(kk, _)| kk.eq_ignore_ascii_case(k))
                {
                    *existing = v.clone();
                } else {
                    node.styles.push((k.clone(), v.clone()));
                }
            }
        }
    }
}

fn merge_name_edits_into(
    snapshot: &mut Snapshot,
    edits: &std::collections::HashMap<NodeId, String>,
) {
    for (nid, name) in edits {
        if let Some(node) = snapshot.get_mut(*nid) {
            node.name = name.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_contains_half_open() {
        let r = Rect::new(10.0, 20.0, 30.0, 40.0);
        assert!(r.contains(10.0, 20.0));
        assert!(r.contains(39.9, 59.9));
        assert!(!r.contains(40.0, 20.0));
        assert!(!r.contains(10.0, 60.0));
    }

    #[test]
    fn role_to_tag_maps_common_roles() {
        assert_eq!(role_to_tag("button"), "button");
        assert_eq!(role_to_tag("StaticText"), "span");
        assert_eq!(role_to_tag("RootWebArea"), "html");
    }
}
