//! Incremental DOM mutation events from snapshot → snapshot.
//!
//! Chrome Elements treats `DOM.documentUpdated` as a **full document reset**
//! (node ids invalidated → tree vanishes until `getDocument`). Prefer these
//! patch events so the open tree stays put.

use crate::cdp::CdpEvent;
use crate::project::{emits_text_child, node_to_cdp, text_node_id};
use crate::snapshot::{NodeId, Snapshot, WidgetNode};
use serde_json::json;
use std::collections::{HashMap, HashSet};

/// Build CDP mutation events transforming `prev` into `next`.
///
/// Does **not** emit `DOM.documentUpdated`. Callers that need a hard reset
/// should emit that separately.
pub fn diff_dom_events(prev: &Snapshot, next: &Snapshot) -> Vec<CdpEvent> {
    let mut events = Vec::new();
    let prev_map: HashMap<NodeId, &WidgetNode> =
        prev.nodes.iter().map(|n| (n.id, n)).collect();
    let next_map: HashMap<NodeId, &WidgetNode> =
        next.nodes.iter().map(|n| (n.id, n)).collect();
    let prev_ids: HashSet<NodeId> = prev_map.keys().copied().collect();
    let next_ids: HashSet<NodeId> = next_map.keys().copied().collect();

    // 1) Removals (children before parents: remove deepest first)
    let mut removed: Vec<NodeId> = prev_ids.difference(&next_ids).copied().collect();
    removed.sort_by_key(|id| std::cmp::Reverse(depth_of(&prev_map, *id)));
    for id in removed {
        let Some(node) = prev_map.get(&id) else {
            continue;
        };
        if let Some(parent) = node.parent_id {
            // Only notify if parent still exists in the new tree (or still in prev
            // and will be removed later — Chrome is fine with remove-then-parent).
            events.push(CdpEvent {
                method: "DOM.childNodeRemoved".into(),
                params: json!({
                    "parentNodeId": parent,
                    "nodeId": id,
                }),
            });
        }
    }

    // 2) Insertions (parents before children: shallow first)
    let mut added: Vec<NodeId> = next_ids.difference(&prev_ids).copied().collect();
    added.sort_by_key(|id| depth_of(&next_map, *id));
    for id in added {
        let Some(node) = next_map.get(&id) else {
            continue;
        };
        let Some(parent) = node.parent_id else {
            continue; // root replacements would need documentUpdated
        };
        if !next_map.contains_key(&parent) && parent != next.root_id {
            // parent missing — skip; will appear when parent is inserted with children
            continue;
        }
        let prev_sib = previous_sibling_id(next, parent, id);
        // depth 1 so Chrome sees immediate children stubs
        let projected = node_to_cdp(node, 1, next);
        events.push(CdpEvent {
            method: "DOM.childNodeInserted".into(),
            params: json!({
                "parentNodeId": parent,
                "previousNodeId": prev_sib,
                "node": projected,
            }),
        });
        if let Some(p) = next_map.get(&parent) {
            events.push(child_count_updated(p, next));
        }
    }

    // 3) In-place patches (name / role / attrs) for surviving nodes
    for id in prev_ids.intersection(&next_ids) {
        let (Some(a), Some(b)) = (prev_map.get(id), next_map.get(id)) else {
            continue;
        };
        if a.name != b.name {
            events.push(CdpEvent {
                method: "DOM.attributeModified".into(),
                params: json!({
                    "nodeId": id,
                    "name": "aria-label",
                    "value": b.name,
                }),
            });
            events.push(CdpEvent {
                method: "DOM.attributeModified".into(),
                params: json!({
                    "nodeId": id,
                    "name": "name",
                    "value": b.name,
                }),
            });
            if emits_text_child(b) {
                events.push(CdpEvent {
                    method: "DOM.characterDataModified".into(),
                    params: json!({
                        "nodeId": text_node_id(*id),
                        "characterData": b.name,
                    }),
                });
            } else if !b.name.is_empty()
                && (b.tag.eq_ignore_ascii_case("pre")
                    || b.role.eq_ignore_ascii_case("pre")
                    || b.role.eq_ignore_ascii_case("StatusBar")
                    || b.attributes.iter().any(|(k, v)| k == "data-kind" && v == "json"))
            {
                // JSON / status payloads: push characterData on synthetic text id.
                events.push(CdpEvent {
                    method: "DOM.characterDataModified".into(),
                    params: json!({
                        "nodeId": text_node_id(*id),
                        "characterData": b.name,
                    }),
                });
            }
        }
        if a.role != b.role {
            events.push(CdpEvent {
                method: "DOM.attributeModified".into(),
                params: json!({
                    "nodeId": id,
                    "name": "data-egui-role",
                    "value": b.role,
                }),
            });
        }
        // child list membership already handled by insert/remove; count refresh
        if a.children != b.children {
            events.push(child_count_updated(b, next));
        }
    }

    events
}

fn child_count_updated(node: &WidgetNode, snap: &Snapshot) -> CdpEvent {
    let text = i32::from(emits_text_child(node));
    // only count children that exist
    let n = node
        .children
        .iter()
        .filter(|c| snap.get(**c).is_some())
        .count() as i32
        + text;
    CdpEvent {
        method: "DOM.childNodeCountUpdated".into(),
        params: json!({
            "nodeId": node.id,
            "childNodeCount": n,
        }),
    }
}

fn previous_sibling_id(snap: &Snapshot, parent: NodeId, child: NodeId) -> NodeId {
    let Some(p) = snap.get(parent) else {
        return 0;
    };
    let Some(idx) = p.children.iter().position(|c| *c == child) else {
        return 0;
    };
    if idx == 0 {
        0
    } else {
        p.children[idx - 1]
    }
}

fn depth_of(map: &HashMap<NodeId, &WidgetNode>, id: NodeId) -> u32 {
    let mut d = 0;
    let mut cur = id;
    let mut guard = 0;
    while let Some(n) = map.get(&cur) {
        match n.parent_id {
            Some(p) => {
                d += 1;
                cur = p;
            }
            None => break,
        }
        guard += 1;
        if guard > 64 {
            break;
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::{Rect, WidgetNode};

    fn base() -> Snapshot {
        let root = WidgetNode::new(1, "Window", "App")
            .with_rect(Rect::new(0.0, 0.0, 100.0, 100.0))
            .with_children(vec![2]);
        let btn = WidgetNode::new(2, "button", "OK")
            .with_parent(1)
            .with_rect(Rect::new(10.0, 10.0, 40.0, 20.0));
        Snapshot::from_nodes(1, vec![root, btn], Rect::new(0.0, 0.0, 100.0, 100.0), "App")
    }

    #[test]
    fn name_change_is_patch_not_document_updated() {
        let prev = base();
        let mut next = base();
        next.get_mut(2).unwrap().name = "Save".into();
        let ev = diff_dom_events(&prev, &next);
        assert!(
            !ev.iter().any(|e| e.method == "DOM.documentUpdated"),
            "{ev:?}"
        );
        assert!(
            ev.iter().any(|e| e.method == "DOM.characterDataModified"),
            "{ev:?}"
        );
        assert!(
            ev.iter()
                .any(|e| e.method == "DOM.attributeModified" && e.params["name"] == "aria-label"),
            "{ev:?}"
        );
    }

    #[test]
    fn insert_pane_emits_child_node_inserted() {
        let prev = base();
        let root = WidgetNode::new(1, "Window", "App")
            .with_rect(Rect::new(0.0, 0.0, 100.0, 100.0))
            .with_children(vec![2, 3]);
        let btn = WidgetNode::new(2, "button", "OK")
            .with_parent(1)
            .with_rect(Rect::new(10.0, 10.0, 40.0, 20.0));
        let pane = WidgetNode::new(3, "Pane", "inspector")
            .with_parent(1)
            .with_rect(Rect::new(50.0, 0.0, 50.0, 100.0));
        let next = Snapshot::from_nodes(
            1,
            vec![root, btn, pane],
            Rect::new(0.0, 0.0, 100.0, 100.0),
            "App",
        );
        let ev = diff_dom_events(&prev, &next);
        assert!(
            ev.iter().any(|e| e.method == "DOM.childNodeInserted"
                && e.params["node"]["nodeId"] == 3),
            "{ev:?}"
        );
        assert!(!ev.iter().any(|e| e.method == "DOM.documentUpdated"));
    }

    #[test]
    fn remove_pane_emits_child_node_removed() {
        let root = WidgetNode::new(1, "Window", "App")
            .with_rect(Rect::new(0.0, 0.0, 100.0, 100.0))
            .with_children(vec![2, 3]);
        let btn = WidgetNode::new(2, "button", "OK")
            .with_parent(1)
            .with_rect(Rect::new(10.0, 10.0, 40.0, 20.0));
        let pane = WidgetNode::new(3, "Pane", "inspector")
            .with_parent(1)
            .with_rect(Rect::new(50.0, 0.0, 50.0, 100.0));
        let prev = Snapshot::from_nodes(
            1,
            vec![root, btn, pane],
            Rect::new(0.0, 0.0, 100.0, 100.0),
            "App",
        );
        let next = base();
        let ev = diff_dom_events(&prev, &next);
        assert!(
            ev.iter().any(|e| e.method == "DOM.childNodeRemoved"
                && e.params["nodeId"] == 3
                && e.params["parentNodeId"] == 1),
            "{ev:?}"
        );
    }

    #[test]
    fn identical_trees_emit_nothing() {
        let a = base();
        let b = base();
        assert!(diff_dom_events(&a, &b).is_empty());
    }
}
