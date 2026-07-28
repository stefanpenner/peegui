//! egui integration: push snapshots and paint highlight overlays.
//!
//! Hosts typically:
//! 1. Build a [`Snapshot`] from their own labels/rects (or AccessKit export)
//! 2. Call [`InspectorPlugin::push_snapshot`] each frame
//! 3. Call [`InspectorPlugin::paint_highlight`] so Overlay.highlightNode is visible
//!
//! When the **logical** tree changes (nodes, names, children — not mere rect
//! motion), we emit **incremental** DOM mutation events so Chrome Elements
//! patches in place. We avoid `DOM.documentUpdated` (that resets the whole
//! tree and makes the open Elements pane vanish).

use crate::bus::EventBus;
use crate::cdp::{CdpEvent, Hub, Session};
use crate::dom_diff::diff_dom_events;
use crate::snapshot::{HighlightState, Rect, Snapshot, WidgetNode};
use egui::{Color32, Context, Id, LayerId, Order, Pos2, Stroke};
use parking_lot::Mutex;
use serde_json::json;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// Holds a CDP session and applies highlight paint into an egui context.
pub struct InspectorPlugin {
    pub session: Session,
    pub bus: EventBus,
    title: String,
    /// Last painted highlight rect (for tests / host introspection).
    pub last_highlight_rect: Option<Rect>,
    /// Previous snapshot for incremental DOM diffs (structure only matters).
    last_snap: Mutex<Option<Snapshot>>,
    last_tree_sig: Mutex<u64>,
}

impl InspectorPlugin {
    pub fn new(session: Session, title: impl Into<String>) -> Self {
        Self::with_bus(session, EventBus::default(), title)
    }

    /// Preferred: share the hub bus so DOM mutation events reach Chrome WS clients.
    pub fn from_hub(hub: &Hub, title: impl Into<String>) -> Self {
        Self::with_bus(hub.session.clone(), hub.bus.clone(), title)
    }

    pub fn with_bus(session: Session, bus: EventBus, title: impl Into<String>) -> Self {
        Self {
            session,
            bus,
            title: title.into(),
            last_highlight_rect: None,
            last_snap: Mutex::new(None),
            last_tree_sig: Mutex::new(0),
        }
    }

    /// Replace the snapshot (bumps revision).
    ///
    /// CDP style edits in [`InspectState::style_edits`] are merged back onto
    /// nodes so live host rebuilds do not wipe DevTools changes.
    ///
    /// On logical tree changes, emits **incremental** mutation events
    /// (`childNodeInserted` / `Removed` / `attributeModified` /
    /// `characterDataModified`) — **not** `documentUpdated`, so the Elements
    /// tree does not collapse.
    pub fn push_snapshot(&self, snapshot: Snapshot) {
        let mut s = self.session.write();
        let rev = s.snapshot.revision.saturating_add(1);
        let mut snap = snapshot;
        snap.revision = rev;
        if snap.title.is_empty() {
            snap.title = self.title.clone();
        }
        s.replace_snapshot(snap);
        s.snapshot.revision = rev;
        let new_snap = s.snapshot.clone();
        drop(s);

        let sig = tree_structure_sig(&new_snap);
        let mut last_sig = self.last_tree_sig.lock();
        let mut last_snap = self.last_snap.lock();
        let prev = last_snap.clone();
        let changed = *last_sig != sig;
        *last_sig = sig;
        *last_snap = Some(new_snap.clone());
        drop(last_sig);
        drop(last_snap);

        // Names are part of the structure signature — identical trees emit nothing.
        if changed {
            if let Some(prev) = prev {
                let events = diff_dom_events(&prev, &new_snap);
                if !events.is_empty() {
                    self.bus.emit_many(events);
                }
            }
        }
    }

    /// Hard reset (Chrome will collapse the Elements tree). Prefer patches.
    pub fn notify_document_updated(&self) {
        self.bus.emit(CdpEvent {
            method: "DOM.documentUpdated".into(),
            params: json!({}),
        });
    }

    /// Effective styles for a node (snapshot + CDP edits).
    pub fn effective_styles(&self, node_id: crate::snapshot::NodeId) -> Vec<(String, String)> {
        self.session.read().effective_styles(node_id)
    }

    /// Effective label for a node (snapshot + CDP name edits).
    pub fn effective_name(&self, node_id: crate::snapshot::NodeId) -> String {
        self.session.read().effective_name(node_id)
    }

    /// Read current highlight command for host painting.
    pub fn highlight(&self) -> HighlightState {
        self.session.read().highlight.clone()
    }

    /// Whether CDP asked for inspect mode (picker).
    pub fn inspect_mode(&self) -> bool {
        self.session.read().inspect_mode
    }

    /// Paint highlight overlay if CDP has a selected/hovered node.
    pub fn paint_highlight(&mut self, ctx: &Context) {
        use crate::project::style_owner_id;

        let (show, node_id) = {
            let s = self.session.read();
            (s.highlight.show, s.highlight.node_id)
        };
        self.last_highlight_rect = None;
        if !show {
            return;
        }
        let Some(raw_id) = node_id else { return };
        let nid = style_owner_id(raw_id);
        let rect = {
            let s = self.session.read();
            s.snapshot.get(nid).and_then(|n| n.rect).or_else(|| {
                if nid == s.snapshot.root_id {
                    Some(s.snapshot.viewport)
                } else {
                    None
                }
            })
        };
        let Some(r) = rect else { return };
        self.last_highlight_rect = Some(r);

        let painter =
            ctx.layer_painter(LayerId::new(Order::Foreground, Id::new("egui_cdp_hl")));
        let min = Pos2::new(r.x, r.y);
        let max = Pos2::new(r.x + r.w, r.y + r.h);
        let egui_rect = egui::Rect::from_min_max(min, max);
        painter.rect_filled(
            egui_rect,
            0.0,
            Color32::from_rgba_unmultiplied(120, 169, 255, 55),
        );
        painter.rect_stroke(
            egui_rect,
            0.0,
            Stroke::new(2.5, Color32::from_rgb(120, 169, 255)),
            egui::StrokeKind::Outside,
        );
        painter.rect_stroke(
            egui_rect.expand(3.0),
            0.0,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 90)),
            egui::StrokeKind::Outside,
        );
    }

    /// Publish a minimal root-only snapshot covering the screen rect.
    pub fn push_screen_root(&self, ctx: &Context) {
        let screen = ctx.viewport_rect();
        let viewport = Rect::new(screen.min.x, screen.min.y, screen.width(), screen.height());
        let mut snap = Snapshot::empty(&self.title);
        snap.viewport = viewport;
        snap.title = self.title.clone();
        if let Some(root) = snap.get_mut(snap.root_id) {
            root.rect = Some(viewport);
            root.name = self.title.clone();
        }
        self.push_snapshot(snap);
    }
}

/// Hash of tree structure Chrome Elements cares about (not geometry).
///
/// Includes: id, role, name, tag, children order, display style, attrs.
/// Omits rects so pure motion does not thrash `documentUpdated`.
pub fn tree_structure_sig(snap: &Snapshot) -> u64 {
    let mut h = DefaultHasher::new();
    snap.root_id.hash(&mut h);
    snap.title.hash(&mut h);
    let mut nodes = snap.nodes.clone();
    nodes.sort_by_key(|n| n.id);
    nodes.len().hash(&mut h);
    for n in &nodes {
        hash_node(&mut h, n);
    }
    h.finish()
}

fn hash_node(h: &mut DefaultHasher, n: &WidgetNode) {
    n.id.hash(h);
    n.role.hash(h);
    n.name.hash(h);
    n.value.hash(h);
    n.tag.hash(h);
    n.parent_id.hash(h);
    n.children.hash(h);
    n.enabled.hash(h);
    for (k, v) in &n.attributes {
        k.hash(h);
        v.hash(h);
    }
    // display / visibility affect whether panes appear in the tree mentally
    for (k, v) in &n.styles {
        if k.eq_ignore_ascii_case("display") || k.eq_ignore_ascii_case("visibility") {
            k.hash(h);
            v.hash(h);
        }
    }
}

/// Resolve the highlight rect for a session without painting (pure helper).
pub fn highlight_rect(session: &Session) -> Option<Rect> {
    let s = session.read();
    if !s.highlight.show {
        return None;
    }
    let nid = s.highlight.node_id?;
    s.snapshot
        .get(nid)
        .and_then(|n| n.rect)
        .or_else(|| {
            if nid == s.snapshot.root_id {
                Some(s.snapshot.viewport)
            } else {
                None
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdp::new_session;
    use crate::snapshot::WidgetNode;

    fn snap_two(btn_name: &str) -> Snapshot {
        let root = WidgetNode::new(1, "Window", "Demo")
            .with_rect(Rect::new(0.0, 0.0, 100.0, 100.0))
            .with_children(vec![2]);
        let btn = WidgetNode::new(2, "button", btn_name)
            .with_parent(1)
            .with_rect(Rect::new(10.0, 10.0, 40.0, 20.0));
        Snapshot::from_nodes(
            1,
            vec![root, btn],
            Rect::new(0.0, 0.0, 100.0, 100.0),
            "Demo",
        )
    }

    fn snap_three() -> Snapshot {
        let root = WidgetNode::new(1, "Window", "Demo")
            .with_rect(Rect::new(0.0, 0.0, 100.0, 100.0))
            .with_children(vec![2, 3]);
        let btn = WidgetNode::new(2, "button", "OK")
            .with_parent(1)
            .with_rect(Rect::new(10.0, 10.0, 40.0, 20.0));
        let pane = WidgetNode::new(3, "Pane", "inspector")
            .with_parent(1)
            .with_rect(Rect::new(50.0, 0.0, 50.0, 100.0));
        Snapshot::from_nodes(
            1,
            vec![root, btn, pane],
            Rect::new(0.0, 0.0, 100.0, 100.0),
            "Demo",
        )
    }

    #[test]
    fn push_snapshot_updates_session() {
        let session = new_session(Snapshot::empty("x"));
        let plugin = InspectorPlugin::new(session.clone(), "Demo");
        plugin.push_snapshot(snap_two("OK"));
        let s = session.read();
        assert_eq!(s.snapshot.nodes.len(), 2);
        assert_eq!(s.snapshot.get(2).unwrap().name, "OK");
    }

    #[test]
    fn rect_only_change_emits_no_dom_events() {
        let bus = EventBus::default();
        let session = new_session(Snapshot::empty("x"));
        let plugin = InspectorPlugin::with_bus(session, bus.clone(), "Demo");
        plugin.push_snapshot(snap_two("OK"));
        let _ = bus.take_recent();

        let root = WidgetNode::new(1, "Window", "Demo")
            .with_rect(Rect::new(0.0, 0.0, 200.0, 200.0))
            .with_children(vec![2]);
        let btn = WidgetNode::new(2, "button", "OK")
            .with_parent(1)
            .with_rect(Rect::new(20.0, 20.0, 40.0, 20.0));
        plugin.push_snapshot(Snapshot::from_nodes(
            1,
            vec![root, btn],
            Rect::new(0.0, 0.0, 200.0, 200.0),
            "Demo",
        ));
        let recent = bus.take_recent();
        assert!(
            recent.is_empty(),
            "rect-only must not thrash Elements: {recent:?}"
        );
    }

    #[test]
    fn name_change_emits_patch_not_document_updated() {
        let bus = EventBus::default();
        let session = new_session(Snapshot::empty("x"));
        let plugin = InspectorPlugin::with_bus(session, bus.clone(), "Demo");
        plugin.push_snapshot(snap_two("OK"));
        let _ = bus.take_recent();

        plugin.push_snapshot(snap_two("Save"));
        let recent = bus.take_recent();
        assert!(
            !recent.iter().any(|e| e.method == "DOM.documentUpdated"),
            "must not full-reset Elements: {recent:?}"
        );
        assert!(
            recent
                .iter()
                .any(|e| e.method == "DOM.characterDataModified"
                    || e.method == "DOM.attributeModified"),
            "expected patch events: {recent:?}"
        );
    }

    #[test]
    fn new_pane_emits_child_node_inserted() {
        let bus = EventBus::default();
        let session = new_session(Snapshot::empty("x"));
        let plugin = InspectorPlugin::with_bus(session, bus.clone(), "Demo");
        plugin.push_snapshot(snap_two("OK"));
        let _ = bus.take_recent();

        plugin.push_snapshot(snap_three());
        let recent = bus.take_recent();
        assert!(
            !recent.iter().any(|e| e.method == "DOM.documentUpdated"),
            "{recent:?}"
        );
        assert!(
            recent.iter().any(|e| e.method == "DOM.childNodeInserted"),
            "expected insert: {recent:?}"
        );
    }

    #[test]
    fn first_push_emits_no_dom_events() {
        let bus = EventBus::default();
        let session = new_session(Snapshot::empty("x"));
        let plugin = InspectorPlugin::with_bus(session, bus.clone(), "Demo");
        plugin.push_snapshot(snap_two("OK"));
        let recent = bus.take_recent();
        assert!(
            recent.is_empty(),
            "first paint is silent: {recent:?}"
        );
    }

    #[test]
    fn highlight_rect_reads_session() {
        let session = new_session(Snapshot::empty("x"));
        {
            let mut s = session.write();
            s.snapshot = Snapshot::from_nodes(
                1,
                vec![
                    WidgetNode::new(1, "Window", "W")
                        .with_rect(Rect::new(0.0, 0.0, 200.0, 200.0))
                        .with_children(vec![2]),
                    WidgetNode::new(2, "button", "B")
                        .with_parent(1)
                        .with_rect(Rect::new(10.0, 10.0, 30.0, 20.0)),
                ],
                Rect::new(0.0, 0.0, 200.0, 200.0),
                "x",
            );
            s.highlight = HighlightState {
                show: true,
                node_id: Some(2),
            };
        }
        let r = highlight_rect(&session).unwrap();
        assert_eq!(r.x, 10.0);
    }
}
