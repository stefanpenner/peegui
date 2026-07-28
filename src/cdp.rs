//! CDP JSON-RPC dispatch over an [`InspectSession`].

use crate::project::{
    ax_tree, box_model_for, computed_style_cdp, css_style_object, css_text_from_props, describe_node,
    document_to_cdp, geometry_sheet_id, hit_test, inline_sheet_id, inline_styles_cdp,
    matched_styles_cdp, node_id_from_style_sheet, node_to_cdp, parse_css_declarations,
    plan_style_text_edits, style_owner_id, style_sheet_added_event, style_sheet_id, text_node_id,
    widget_id_from_text_node,
};
use crate::snapshot::{HighlightState, InspectState, NodeId, Snapshot};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

/// Shared session state behind the CDP server.
pub type Session = Arc<RwLock<InspectState>>;

pub fn new_session(snapshot: Snapshot) -> Session {
    Arc::new(RwLock::new(InspectState::new(snapshot)))
}

/// Session + event bus for Network/Tracing fan-out.
#[derive(Clone)]
pub struct Hub {
    pub session: Session,
    pub bus: crate::bus::EventBus,
}

impl Hub {
    pub fn new(snapshot: Snapshot) -> Self {
        Self {
            session: new_session(snapshot),
            bus: crate::bus::EventBus::new(512),
        }
    }
}

/// Incoming CDP/JSON-RPC request.
#[derive(Debug, Clone, Deserialize)]
pub struct CdpRequest {
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// Outgoing CDP/JSON-RPC response.
#[derive(Debug, Clone, Serialize)]
pub struct CdpResponse {
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<CdpError>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CdpError {
    pub code: i64,
    pub message: String,
}

impl CdpResponse {
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: Value, code: i64, message: impl Into<String>) -> Self {
        Self {
            id,
            result: None,
            error: Some(CdpError {
                code,
                message: message.into(),
            }),
        }
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| json!({"error": "serialize failed"}))
    }
}

/// Optional event to push to the client after handling a request.
#[derive(Debug, Clone)]
pub struct CdpEvent {
    pub method: String,
    pub params: Value,
}

/// Result of dispatching one request.
#[derive(Debug, Clone)]
pub struct DispatchOutcome {
    pub response: Option<CdpResponse>,
    pub events: Vec<CdpEvent>,
}

/// Dispatch a single CDP method against the session.
///
/// Optional [`crate::bus::EventBus`] receives Network/Tracing side effects that
/// must also be pushed asynchronously to WebSocket clients.
pub fn dispatch(session: &Session, req: CdpRequest) -> DispatchOutcome {
    dispatch_with_bus(session, None, req)
}

/// Like [`dispatch`] but can emit bus events (preferred for full inspector).
pub fn dispatch_with_bus(
    session: &Session,
    bus: Option<&crate::bus::EventBus>,
    req: CdpRequest,
) -> DispatchOutcome {
    let id = req.id.clone().unwrap_or(Value::Null);
    let method = req.method.as_str();
    let params = &req.params;

    // Notifications (no id) — still handled, no response required by JSON-RPC,
    // but Chrome sometimes sends them with ids. We always reply when id is present.
    let result = match method {
        // ── lifecycle / stubs ──────────────────────────────────────────
        "Browser.getVersion" => Ok(json!({
            "protocolVersion": "1.3",
            "product": "peegui/0.1",
            "revision": "0",
            "userAgent": "peegui",
            "jsVersion": "",
        })),
        "Target.setAutoAttach"
        | "Target.setDiscoverTargets"
        | "Target.setRemoteLocations"
        | "Page.enable"
        | "Page.disable"
        | "Page.setLifecycleEventsEnabled"
        | "Page.addScriptToEvaluateOnNewDocument"
        | "Runtime.enable"
        | "Runtime.disable"
        | "Runtime.runIfWaitingForDebugger"
        | "Log.enable"
        | "Log.disable"
        | "CSS.disable"
        | "Debugger.enable"
        | "Debugger.disable"
        | "Profiler.enable"
        | "Profiler.disable"
        | "Profiler.setSamplingInterval"
        | "DOMDebugger.enable"
        | "ServiceWorker.enable"
        | "Inspector.enable"
        | "Inspector.disable"
        | "Overlay.disable"
        | "DOM.disable"
        | "Accessibility.disable"
        | "Emulation.setFocusEmulationEnabled"
        | "Emulation.setEmulatedMedia"
        | "Security.enable"
        | "Audits.enable" => Ok(json!({})),

        "Page.getResourceTree" => Ok(json!({
            "frameTree": {
                "frame": {
                    "id": "egui-frame",
                    "loaderId": "egui-loader",
                    "url": "egui://app",
                    "securityOrigin": "egui://app",
                    "mimeType": "text/html",
                    "secureContextType": "Secure",
                    "crossOriginIsolatedContextType": "NotIsolated",
                    "gatedAPIFeatures": [],
                },
                "resources": []
            }
        })),

        "Page.getFrameTree" => Ok(json!({
            "frameTree": {
                "frame": {
                    "id": "egui-frame",
                    "loaderId": "egui-loader",
                    "url": "egui://app",
                    "securityOrigin": "egui://app",
                    "mimeType": "text/html",
                },
                "childFrames": []
            }
        })),

        // Chrome Performance → TimelinePanel.#evaluateInspectedURL:
        //   const navHistory = await resourceTreeModel.navigationHistory();
        //   const {currentIndex, entries} = navHistory;
        //   return entries[currentIndex].url;
        // Soft-ok `{}` made entries/currentIndex undefined →
        //   undefined[undefined] → "Cannot read properties of undefined (reading 'undefined')"
        "Page.getNavigationHistory" => {
            let s = session.read();
            let title = if s.snapshot.title.is_empty() {
                "egui app".into()
            } else {
                s.snapshot.title.clone()
            };
            let url = "egui://app";
            Ok(json!({
                "currentIndex": 0,
                "entries": [{
                    "id": 1,
                    "url": url,
                    "userTypedURL": url,
                    "title": title,
                    "transitionType": "typed",
                }]
            }))
        }

        "Page.navigate" => Ok(json!({
            "frameId": "egui-frame",
            "loaderId": "egui-loader",
        })),

        "Page.reload" => Ok(json!({})),

        "Page.navigateToHistoryEntry" => Ok(json!({})),

        "Page.getAppManifest" => Ok(json!({
            "url": "egui://app",
            "errors": [],
            "data": null,
        })),

        "Page.captureScreenshot" => Ok(json!({
            // 1x1 PNG
            "data": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="
        })),

        "Page.getLayoutMetrics" => {
            let s = session.read();
            let v = s.snapshot.viewport;
            Ok(json!({
                "layoutViewport": {
                    "pageX": 0, "pageY": 0,
                    "clientWidth": v.w as i64, "clientHeight": v.h as i64
                },
                "visualViewport": {
                    "offsetX": 0.0, "offsetY": 0.0,
                    "pageX": 0.0, "pageY": 0.0,
                    "clientWidth": v.w, "clientHeight": v.h,
                    "scale": 1.0
                },
                "contentSize": { "x": 0.0, "y": 0.0, "width": v.w, "height": v.h },
                "cssLayoutViewport": {
                    "pageX": 0, "pageY": 0,
                    "clientWidth": v.w as i64, "clientHeight": v.h as i64
                },
                "cssVisualViewport": {
                    "offsetX": 0.0, "offsetY": 0.0,
                    "pageX": 0.0, "pageY": 0.0,
                    "clientWidth": v.w, "clientHeight": v.h,
                    "scale": 1.0
                },
                "cssContentSize": { "x": 0.0, "y": 0.0, "width": v.w, "height": v.h }
            }))
        }

        // ── DOM ────────────────────────────────────────────────────────
        "DOM.enable" => Ok(json!({})),

        "DOM.getDocument" => {
            let depth = params.get("depth").and_then(|d| d.as_i64()).unwrap_or(-1) as i32;
            let s = session.read();
            Ok(document_to_cdp(&s.snapshot, depth))
        }

        "DOM.requestChildNodes" => {
            let node_id = param_node_id(params, "nodeId");
            let depth = params.get("depth").and_then(|d| d.as_i64()).unwrap_or(1) as i32;
            let s = session.read();
            let events = if let Some(nid) = node_id {
                if let Some(node) = s.snapshot.get(nid) {
                    // Reuse full projection so synthetic #text children appear.
                    let projected = node_to_cdp(node, depth.max(1), &s.snapshot);
                    let children = projected
                        .get("children")
                        .cloned()
                        .unwrap_or(Value::Array(vec![]));
                    vec![CdpEvent {
                        method: "DOM.setChildNodes".into(),
                        params: json!({ "parentId": nid, "nodes": children }),
                    }]
                } else {
                    vec![]
                }
            } else {
                vec![]
            };
            return DispatchOutcome {
                response: Some(CdpResponse::ok(id, json!({}))),
                events,
            };
        }

        "DOM.describeNode" => {
            let node_id = param_node_id(params, "nodeId").unwrap_or(0);
            let depth = params.get("depth").and_then(|d| d.as_i64()).unwrap_or(-1) as i32;
            let s = session.read();
            match describe_node(&s.snapshot, node_id, depth) {
                Some(v) => Ok(v),
                None => Err((-32000, format!("node not found: {node_id}"))),
            }
        }

        "DOM.getBoxModel" => {
            let node_id = param_node_id(params, "nodeId")
                .or_else(|| param_node_id(params, "backendNodeId"));
            let s = session.read();
            match node_id.and_then(|nid| box_model_for(&s.snapshot, nid)) {
                Some(bm) => Ok(bm.to_cdp_json()),
                None => Err((-32000, "could not compute box model".into())),
            }
        }

        "DOM.getContentQuads" => {
            let node_id = param_node_id(params, "nodeId")
                .or_else(|| param_node_id(params, "backendNodeId"));
            let s = session.read();
            match node_id.and_then(|nid| box_model_for(&s.snapshot, nid)) {
                Some(bm) => Ok(json!({ "quads": [bm.content.to_vec()] })),
                None => Err((-32000, "could not compute quads".into())),
            }
        }

        "DOM.getNodeForLocation" => {
            let x = params.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
            let y = params.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
            let s = session.read();
            match hit_test(&s.snapshot, x, y) {
                Some(nid) => Ok(json!({
                    "backendNodeId": nid,
                    "nodeId": nid,
                    "frameId": "egui-frame",
                })),
                None => Err((-32000, "no node at location".into())),
            }
        }

        "DOM.resolveNode" => {
            let node_id = param_node_id(params, "nodeId").unwrap_or(0);
            Ok(json!({
                "object": {
                    "type": "object",
                    "className": "HTMLElement",
                    "description": format!("egui node {node_id}"),
                    "objectId": format!("egui-node-{node_id}"),
                }
            }))
        }

        "DOM.querySelector" | "DOM.querySelectorAll" => {
            // No real CSS selectors — return empty / root.
            if method == "DOM.querySelector" {
                Ok(json!({ "nodeId": 0 }))
            } else {
                Ok(json!({ "nodeIds": [] }))
            }
        }

        // Elements selection / $0 binding — also accent in egui.
        "DOM.setInspectedNode" => {
            let node_id = param_node_id(params, "nodeId")
                .or_else(|| param_node_id(params, "backendNodeId"));
            let mut s = session.write();
            if let Some(nid) = node_id {
                let owner = style_owner_id(nid);
                if s.snapshot.get(owner).is_some() {
                    s.highlight = HighlightState::show(owner);
                }
            }
            Ok(json!({}))
        }

        "DOM.setNodeValue" => {
            let node_id = param_node_id(params, "nodeId").unwrap_or(-1);
            let value = params
                .get("value")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let widget_id = widget_id_from_text_node(node_id).unwrap_or(node_id);
            let text_id = text_node_id(widget_id);
            let mut s = session.write();
            if s.snapshot.get(widget_id).is_none() {
                return DispatchOutcome {
                    response: Some(CdpResponse::err(
                        id,
                        -32000,
                        format!("node not found: {node_id}"),
                    )),
                    events: vec![],
                };
            }
            s.apply_name_edit(widget_id, value.clone());
            // Tell DevTools to refresh its tree / attribute views.
            let events = vec![
                CdpEvent {
                    method: "DOM.characterDataModified".into(),
                    params: json!({ "nodeId": text_id, "characterData": value }),
                },
                CdpEvent {
                    method: "DOM.attributeModified".into(),
                    params: json!({ "nodeId": widget_id, "name": "name", "value": value }),
                },
                CdpEvent {
                    method: "DOM.attributeModified".into(),
                    params: json!({ "nodeId": widget_id, "name": "aria-label", "value": value }),
                },
            ];
            return DispatchOutcome {
                response: Some(CdpResponse::ok(id, json!({}))),
                events,
            };
        }

        "DOM.setAttributeValue" => {
            let node_id = param_node_id(params, "nodeId").unwrap_or(-1);
            let name = params
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let value = params
                .get("value")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let widget_id = widget_id_from_text_node(node_id).unwrap_or(node_id);
            let text_id = text_node_id(widget_id);
            let mut s = session.write();
            if s.snapshot.get(widget_id).is_none() {
                return DispatchOutcome {
                    response: Some(CdpResponse::err(
                        id,
                        -32000,
                        format!("node not found: {node_id}"),
                    )),
                    events: vec![],
                };
            }
            if matches!(name.as_str(), "name" | "aria-label" | "label" | "title") {
                s.apply_name_edit(widget_id, value.clone());
                let events = vec![
                    CdpEvent {
                        method: "DOM.characterDataModified".into(),
                        params: json!({ "nodeId": text_id, "characterData": value }),
                    },
                    CdpEvent {
                        method: "DOM.attributeModified".into(),
                        params: json!({ "nodeId": widget_id, "name": "name", "value": value }),
                    },
                    CdpEvent {
                        method: "DOM.attributeModified".into(),
                        params: json!({ "nodeId": widget_id, "name": "aria-label", "value": value }),
                    },
                ];
                return DispatchOutcome {
                    response: Some(CdpResponse::ok(id, json!({}))),
                    events,
                };
            }
            // Store as attribute on the live node (best-effort).
            if let Some(node) = s.snapshot.get_mut(widget_id) {
                if let Some((_, v)) = node
                    .attributes
                    .iter_mut()
                    .find(|(k, _)| k.eq_ignore_ascii_case(&name))
                {
                    *v = value.clone();
                } else {
                    node.attributes.push((name.clone(), value.clone()));
                }
            }
            return DispatchOutcome {
                response: Some(CdpResponse::ok(id, json!({}))),
                events: vec![CdpEvent {
                    method: "DOM.attributeModified".into(),
                    params: json!({ "nodeId": widget_id, "name": name, "value": value }),
                }],
            };
        }

        // ── CSS enable: register synthetic stylesheets for DevTools ───
        "CSS.enable" => {
            let s = session.read();
            let mut events = Vec::new();
            for node in &s.snapshot.nodes {
                // Geometry + style + inline sheets per widget so Styles pane can resolve them.
                for (sid, title) in [
                    (geometry_sheet_id(node.id), format!("geometry #{}", node.id)),
                    (style_sheet_id(node.id), format!("style #{} ({})", node.id, node.name)),
                    (inline_sheet_id(node.id), format!("inline #{}", node.id)),
                ] {
                    events.push(CdpEvent {
                        method: "CSS.styleSheetAdded".into(),
                        params: style_sheet_added_event(&sid, "egui-frame", &title, false),
                    });
                }
            }
            return DispatchOutcome {
                response: Some(CdpResponse::ok(id, json!({}))),
                events,
            };
        }

        // ── Overlay ────────────────────────────────────────────────────
        "Overlay.enable" => Ok(json!({})),

        "Overlay.highlightNode" => {
            let node_id = param_node_id(params, "nodeId")
                .or_else(|| param_node_id(params, "backendNodeId"));
            let mut s = session.write();
            if let Some(nid) = node_id {
                // #text and backend ids resolve to the painted widget.
                let owner = style_owner_id(nid);
                s.highlight = HighlightState::show(owner);
            }
            Ok(json!({}))
        }

        "Overlay.hideHighlight" => {
            let mut s = session.write();
            s.highlight = HighlightState::hide();
            Ok(json!({}))
        }

        "Overlay.highlightRect" => {
            // Accept but no node binding — clear-ish no-op success.
            Ok(json!({}))
        }

        "Overlay.setInspectMode" => {
            let mode = params
                .get("mode")
                .and_then(|m| m.as_str())
                .unwrap_or("none");
            let mut s = session.write();
            s.inspect_mode = mode != "none" && mode != "None";
            Ok(json!({}))
        }

        // ── Network ────────────────────────────────────────────────────
        "Network.enable" => {
            let mut s = session.write();
            s.network.enabled = true;
            let replay = crate::network::replay_events(&s.network);
            drop(s);
            // Prefer bus for live WS clients (async fan-out). Without bus,
            // return events on the dispatch outcome (unit tests / headless).
            if let Some(bus) = bus {
                bus.emit_many(replay);
                return DispatchOutcome {
                    response: Some(CdpResponse::ok(id, json!({}))),
                    events: vec![],
                };
            }
            return DispatchOutcome {
                response: Some(CdpResponse::ok(id, json!({}))),
                events: replay,
            };
        }
        "Network.disable" => {
            session.write().network.enabled = false;
            Ok(json!({}))
        }
        "Network.getResponseBody" => {
            let rid = params
                .get("requestId")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let s = session.read();
            match crate::network::response_body_json(&s.network, rid) {
                Ok(v) => Ok(v),
                Err(e) => Err((-32000, e)),
            }
        }
        "Network.getRequestPostData" => Err((-32000, "No post data".into())),
        "Network.clearBrowserCache" | "Network.clearBrowserCookies" | "Network.setCacheDisabled"
        | "Network.setBypassServiceWorker" | "Network.setUserAgentOverride"
        | "Network.emulateNetworkConditions" => Ok(json!({})),
        "Network.getCookies" => Ok(json!({ "cookies": [] })),
        "Network.setCookie" | "Network.deleteCookies" => Ok(json!({ "success": true })),
        "Network.loadNetworkResource" => Err((-32000, "Not supported for native host".into())),

        // ── Tracing / Performance / IO ────────────────────────────────
        "Tracing.getCategories" => Ok(json!({
            "categories": [
                "egui",
                "egui,cpu",
                "egui,cdp",
                "egui,net",
                "egui,layout",
                "egui,input",
                "egui,counters",
                "devtools.timeline",
                "disabled-by-default-devtools.timeline",
            ]
        })),
        "Tracing.start" => {
            // Chrome Performance (TracingManager.ts) uses ReportEvents + dataCollected.
            // Some clients / older panels use ReturnAsStream + IO.read on
            // tracingComplete.stream — both are supported.
            let mode = params
                .get("transferMode")
                .and_then(|v| v.as_str())
                .map(crate::trace::TransferMode::parse)
                .unwrap_or(crate::trace::TransferMode::ReportEvents);
            let fmt = params
                .get("streamFormat")
                .and_then(|v| v.as_str())
                .unwrap_or("json");
            session.write().trace.start(mode, fmt);
            // Optional: one bufferUsage so UI progress doesn't stay empty.
            if let Some(bus) = bus {
                if params.get("bufferUsageReportingInterval").is_some() {
                    bus.emit(CdpEvent {
                        method: "Tracing.bufferUsage".into(),
                        params: json!({
                            "percentFull": 0.05,
                            "value": 0.05,
                            "eventCount": 0,
                        }),
                    });
                }
            }
            Ok(json!({}))
        }
        "Tracing.end" => {
            let out_events = {
                let s = session.write();
                let complete = s.trace.stop(&s.io);
                crate::trace::TraceState::complete_events(&complete)
            };
            if let Some(bus) = bus {
                bus.emit_many(out_events);
                return DispatchOutcome {
                    response: Some(CdpResponse::ok(id, json!({}))),
                    events: vec![],
                };
            }
            return DispatchOutcome {
                response: Some(CdpResponse::ok(id, json!({}))),
                events: out_events,
            };
        }
        "Tracing.requestMemoryDump" => Ok(json!({ "dumpGuid": "egui-0", "success": true })),
        "Tracing.recordClockSyncMarker" => Ok(json!({})),
        "IO.read" => {
            let handle = params
                .get("handle")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let size = params.get("size").and_then(|v| v.as_u64()).map(|n| n as usize);
            let s = session.read();
            match s.io.read_json(handle, size) {
                Ok(v) => Ok(v),
                Err(e) => Err((-32000, e)),
            }
        }
        "IO.close" => {
            let handle = params
                .get("handle")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            session.write().io.close(handle);
            Ok(json!({}))
        }
        "Performance.enable" | "Performance.disable" => Ok(json!({})),
        "Performance.setTimeDomain" => Ok(json!({})),
        "Performance.getMetrics" => {
            let s = session.read();
            let nodes = s.snapshot.nodes.len() as f64;
            let net = s.network.log.len() as f64;
            let recording = if s.trace.is_recording() { 1.0 } else { 0.0 };
            Ok(json!({
                "metrics": [
                    { "name": "Timestamp", "value": s.network.mono_now() },
                    { "name": "Nodes", "value": nodes },
                    { "name": "JSEventListeners", "value": 0.0 },
                    { "name": "Documents", "value": 1.0 },
                    { "name": "Frames", "value": 1.0 },
                    { "name": "LayoutCount", "value": 0.0 },
                    { "name": "RecalcStyleCount", "value": 0.0 },
                    { "name": "LayoutDuration", "value": 0.0 },
                    { "name": "RecalcStyleDuration", "value": 0.0 },
                    { "name": "ScriptDuration", "value": 0.0 },
                    { "name": "TaskDuration", "value": 0.0 },
                    {
                        "name": "JSHeapUsedSize",
                        "value": crate::memory::HostMemoryStats::from_state(&s).total_bytes() as f64
                    },
                    {
                        "name": "JSHeapTotalSize",
                        "value": crate::memory::HostMemoryStats::from_state(&s).total_bytes() as f64
                    },
                    { "name": "EguiNodes", "value": nodes },
                    { "name": "EguiNetworkLog", "value": net },
                    { "name": "EguiTracingActive", "value": recording },
                ]
            }))
        }
        // ── Memory / HeapProfiler (host-accounted, not V8) ─────────────
        "Memory.getDOMCounters" => {
            let s = session.read();
            Ok(crate::memory::dom_counters_json(&s))
        }
        "Memory.getDOMCountersForLeakDetection" => {
            let s = session.read();
            let c = crate::memory::dom_counters_json(&s);
            Ok(json!({
                "counters": [
                    { "name": "documents", "value": c["documents"] },
                    { "name": "nodes", "value": c["nodes"] },
                    { "name": "jsEventListeners", "value": c["jsEventListeners"] },
                ]
            }))
        }
        "Memory.prepareForLeakDetection"
        | "Memory.forciblyPurgeJavaScriptMemory"
        | "Memory.setPressureNotificationsSuppressed"
        | "Memory.simulatePressureNotification" => Ok(json!({})),
        "Memory.getAllTimeSamplingProfile" | "Memory.getBrowserSamplingProfile"
        | "Memory.getSamplingProfile" => Ok(json!({
            "profile": { "samples": [], "modules": [] }
        })),

        "HeapProfiler.enable" | "HeapProfiler.disable" => Ok(json!({})),
        "HeapProfiler.collectGarbage" => Ok(json!({})),
        "HeapProfiler.getObjectByHeapObjectId" => Ok(json!({
            "result": { "type": "undefined" }
        })),
        "HeapProfiler.addInspectedHeapObject" => Ok(json!({})),
        "HeapProfiler.getHeapObjectId" => Ok(json!({ "heapSnapshotObjectId": "0" })),
        "HeapProfiler.startTrackingHeapObjects" | "HeapProfiler.stopTrackingHeapObjects" => {
            Ok(json!({}))
        }
        "HeapProfiler.startSampling" => Ok(json!({})),
        "HeapProfiler.stopSampling" | "HeapProfiler.getSamplingProfile" => Ok(json!({
            "profile": {
                "head": {
                    "callFrame": {
                        "functionName": "(root)",
                        "scriptId": "0",
                        "url": "",
                        "lineNumber": -1,
                        "columnNumber": -1
                    },
                    "selfSize": 0,
                    "id": 0,
                    "children": []
                },
                "samples": [],
                "strings": []
            }
        })),
        "HeapProfiler.takeHeapSnapshot" => {
            // Stream a real Chrome-format heapsnapshot built from host state
            // (widgets, network bodies, style edits) — not a V8 heap.
            let report = params
                .get("reportProgress")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let json_snap = {
                let s = session.read();
                crate::memory::build_heapsnapshot(&s)
            };
            let mut events = if report {
                crate::memory::heapsnapshot_cdp_events(&json_snap, 48 * 1024)
            } else {
                // single chunk + finished
                let mut ev = vec![CdpEvent {
                    method: "HeapProfiler.addHeapSnapshotChunk".into(),
                    params: json!({ "chunk": json_snap }),
                }];
                ev.push(CdpEvent {
                    method: "HeapProfiler.reportHeapSnapshotProgress".into(),
                    params: json!({ "done": 1, "total": 1, "finished": true }),
                });
                ev
            };
            if let Some(bus) = bus {
                bus.emit_many(events.clone());
                events.clear();
            }
            return DispatchOutcome {
                response: Some(CdpResponse::ok(id, json!({}))),
                events,
            };
        }

        // ── Accessibility ──────────────────────────────────────────────
        "Accessibility.enable" => Ok(json!({})),

        "Accessibility.getFullAXTree" => {
            let s = session.read();
            Ok(ax_tree(&s.snapshot))
        }

        "Accessibility.getPartialAXTree" => {
            let s = session.read();
            Ok(ax_tree(&s.snapshot))
        }

        // ── Runtime stubs that DevTools pokes ──────────────────────────
        "Runtime.evaluate" => Ok(json!({
            "result": { "type": "undefined" }
        })),

        "Runtime.callFunctionOn" => Ok(json!({
            "result": { "type": "undefined" }
        })),

        "Runtime.releaseObject" | "Runtime.releaseObjectGroup" => Ok(json!({})),

        "CSS.getComputedStyleForNode" => {
            let node_id = param_node_id(params, "nodeId")
                .or_else(|| param_node_id(params, "backendNodeId"));
            let s = session.read();
            match node_id.and_then(|nid| computed_style_cdp(&s.snapshot, nid)) {
                Some(v) => Ok(v),
                None => Err((-32000, "node not found for computed style".into())),
            }
        }

        "CSS.getMatchedStylesForNode" => {
            // Chrome Elements selection almost always hits this — use it as
            // the signal to accent the node in the live egui window.
            let node_id = param_node_id(params, "nodeId")
                .or_else(|| param_node_id(params, "backendNodeId"));
            let owner = node_id.map(style_owner_id);
            let result = {
                let s = session.read();
                owner.and_then(|nid| matched_styles_cdp(&s.snapshot, nid))
            };
            if let Some(nid) = owner {
                let mut s = session.write();
                // Only accent real widgets that still exist.
                if s.snapshot.get(nid).is_some() {
                    s.highlight = HighlightState::show(nid);
                }
            }
            match result {
                Some(v) => Ok(v),
                None => Err((-32000, "node not found for matched styles".into())),
            }
        }

        "CSS.getInlineStylesForNode" => {
            let node_id = param_node_id(params, "nodeId")
                .or_else(|| param_node_id(params, "backendNodeId"));
            let s = session.read();
            match node_id.and_then(|nid| inline_styles_cdp(&s.snapshot, nid)) {
                Some(v) => Ok(v),
                None => Err((-32000, "node not found for inline styles".into())),
            }
        }

        // ── CSS writes (Styles pane edits) ─────────────────────────────
        "CSS.setStyleTexts" => {
            let edits = params
                .get("edits")
                .and_then(|e| e.as_array())
                .cloned()
                .unwrap_or_default();
            let mut pairs: Vec<(String, String)> = Vec::new();
            for ed in &edits {
                let sheet = ed
                    .get("styleSheetId")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .to_string();
                let text = ed
                    .get("text")
                    .and_then(|t| t.as_str())
                    .unwrap_or("")
                    .to_string();
                pairs.push((sheet, text));
            }
            let planned = {
                let s = session.read();
                plan_style_text_edits(&s.snapshot, &pairs)
            };
            match planned {
                Ok(items) => {
                    let mut styles_out = Vec::new();
                    let mut events = Vec::new();
                    let mut s = session.write();
                    for (nid, props, style_json) in items {
                        s.apply_style_edit(nid, props);
                        // Invalidate DevTools' cached stylesheet view.
                        for sid in [
                            style_sheet_id(nid),
                            inline_sheet_id(nid),
                            geometry_sheet_id(nid),
                        ] {
                            events.push(CdpEvent {
                                method: "CSS.styleSheetChanged".into(),
                                params: json!({ "styleSheetId": sid }),
                            });
                        }
                        styles_out.push(style_json);
                    }
                    return DispatchOutcome {
                        response: Some(CdpResponse::ok(id, json!({ "styles": styles_out }))),
                        events,
                    };
                }
                Err(msg) => Err((-32000, msg)),
            }
        }

        "CSS.setPropertyText" => {
            // { styleSheetId, range, text } where text is "name: value" or empty (delete)
            let sheet = params
                .get("styleSheetId")
                .and_then(|s| s.as_str())
                .unwrap_or("");
            let text = params
                .get("text")
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .to_string();
            let Some(nid) = node_id_from_style_sheet(sheet) else {
                return DispatchOutcome {
                    response: Some(CdpResponse::err(
                        id,
                        -32000,
                        format!("unknown styleSheetId: {sheet}"),
                    )),
                    events: vec![],
                };
            };
            let mut s = session.write();
            if s.snapshot.get(nid).is_none() {
                return DispatchOutcome {
                    response: Some(CdpResponse::err(id, -32000, "node not found")),
                    events: vec![],
                };
            }
            // Merge single property into existing effective styles.
            let mut props = s.effective_styles(nid);
            if text.trim().is_empty() {
                // delete — DevTools sometimes sends empty text; need range name (skip if unknown)
            } else {
                for (k, v) in parse_css_declarations(&text) {
                    if let Some((_, existing)) =
                        props.iter_mut().find(|(kk, _)| kk.eq_ignore_ascii_case(&k))
                    {
                        *existing = v;
                    } else {
                        props.push((k, v));
                    }
                }
                s.apply_style_edit(nid, props.clone());
            }
            let style = css_style_object(&props, sheet);
            Ok(json!({ "style": style }))
        }

        "CSS.getStyleSheetText" => {
            let sheet = params
                .get("styleSheetId")
                .and_then(|s| s.as_str())
                .unwrap_or("");
            let s = session.read();
            if let Some(nid) = node_id_from_style_sheet(sheet) {
                let props = s.effective_styles(nid);
                Ok(json!({ "text": css_text_from_props(&props) }))
            } else {
                Ok(json!({ "text": "" }))
            }
        }

        // Unknown: soft-ok empty so DevTools enable storms don't crash.
        other => {
            log::debug!("cdp stub: {other}");
            Ok(json!({}))
        }
    };

    let response = match result {
        Ok(v) => CdpResponse::ok(id, v),
        Err((code, msg)) => CdpResponse::err(id, code, msg),
    };

    DispatchOutcome {
        response: Some(response),
        events: vec![],
    }
}

fn param_node_id(params: &Value, key: &str) -> Option<NodeId> {
    params.get(key).and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_u64().map(|u| u as i64))
            .or_else(|| v.as_f64().map(|f| f as i64))
    })
}

/// List of CDP methods with real (non-stub) behavior — for docs / tests.
pub const SUPPORTED_METHODS: &[&str] = &[
    "DOM.enable",
    "DOM.getDocument",
    "DOM.requestChildNodes",
    "DOM.describeNode",
    "DOM.getBoxModel",
    "DOM.getContentQuads",
    "DOM.getNodeForLocation",
    "DOM.resolveNode",
    "DOM.setNodeValue",
    "DOM.setAttributeValue",
    "DOM.setInspectedNode",
    "Overlay.enable",
    "Overlay.highlightNode",
    "Overlay.hideHighlight",
    "Overlay.setInspectMode",
    "Accessibility.enable",
    "Accessibility.getFullAXTree",
    "Accessibility.getPartialAXTree",
    "Page.getLayoutMetrics",
    "Page.getResourceTree",
    "Page.getFrameTree",
    "Page.getNavigationHistory",
    "Page.navigate",
    "Page.captureScreenshot",
    "Browser.getVersion",
    "CSS.enable",
    "CSS.getComputedStyleForNode",
    "CSS.getMatchedStylesForNode",
    "CSS.getInlineStylesForNode",
    "CSS.setStyleTexts",
    "CSS.setPropertyText",
    "CSS.getStyleSheetText",
    "Network.enable",
    "Network.disable",
    "Network.getResponseBody",
    "Network.clearBrowserCache",
    "Network.getCookies",
    "Tracing.getCategories",
    "Tracing.start",
    "Tracing.end",
    "IO.read",
    "IO.close",
    "Performance.enable",
    "Performance.getMetrics",
    "Memory.getDOMCounters",
    "Memory.getDOMCountersForLeakDetection",
    "HeapProfiler.enable",
    "HeapProfiler.takeHeapSnapshot",
    "HeapProfiler.collectGarbage",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::{Rect, WidgetNode};

    fn fixture_session() -> Session {
        let root = WidgetNode::new(1, "Window", "App")
            .with_tag("html")
            .with_rect(Rect::new(0.0, 0.0, 400.0, 300.0))
            .with_children(vec![2]);
        let btn = WidgetNode::new(2, "button", "Go")
            .with_parent(1)
            .with_rect(Rect::new(50.0, 50.0, 100.0, 30.0))
            .with_style_source("theme.blend")
            .with_style("background-color", "rgb(40, 40, 40)")
            .with_style("color", "rgb(255, 255, 255)");
        let snap = Snapshot::from_nodes(
            1,
            vec![root, btn],
            Rect::new(0.0, 0.0, 400.0, 300.0),
            "App",
        );
        new_session(snap)
    }

    fn req(id: i64, method: &str, params: Value) -> CdpRequest {
        CdpRequest {
            id: Some(json!(id)),
            method: method.into(),
            params,
        }
    }

    #[test]
    fn dispatch_get_document_returns_tree() {
        let session = fixture_session();
        let out = dispatch(&session, req(1, "DOM.getDocument", json!({"depth": -1})));
        let resp = out.response.unwrap();
        let result = resp.result.unwrap();
        assert_eq!(result["root"]["nodeName"], "#document");
        assert_eq!(result["root"]["children"][0]["nodeId"], 1);
        assert_eq!(
            result["root"]["children"][0]["children"][0]["localName"],
            "button"
        );
    }

    #[test]
    fn dispatch_get_box_model() {
        let session = fixture_session();
        let out = dispatch(&session, req(2, "DOM.getBoxModel", json!({"nodeId": 2})));
        let result = out.response.unwrap().result.unwrap();
        assert_eq!(result["model"]["width"], 100.0);
        assert_eq!(result["model"]["height"], 30.0);
    }

    #[test]
    fn dispatch_hit_test() {
        let session = fixture_session();
        let out = dispatch(
            &session,
            req(3, "DOM.getNodeForLocation", json!({"x": 60, "y": 60})),
        );
        let result = out.response.unwrap().result.unwrap();
        assert_eq!(result["nodeId"], 2);
    }

    #[test]
    fn dispatch_highlight_updates_state() {
        let session = fixture_session();
        let _ = dispatch(
            &session,
            req(4, "Overlay.highlightNode", json!({"nodeId": 2})),
        );
        {
            let s = session.read();
            assert!(s.highlight.show);
            assert_eq!(s.highlight.node_id, Some(2));
        }
        let _ = dispatch(&session, req(5, "Overlay.hideHighlight", json!({})));
        let s = session.read();
        assert!(!s.highlight.show);
        assert_eq!(s.highlight.node_id, None);
    }

    #[test]
    fn dispatch_unknown_method_soft_ok() {
        let session = fixture_session();
        let out = dispatch(&session, req(9, "FakeDomain.nope", json!({})));
        assert!(out.response.unwrap().result.is_some());
    }

    #[test]
    fn supported_methods_list_is_non_empty() {
        assert!(SUPPORTED_METHODS.contains(&"DOM.getDocument"));
        assert!(SUPPORTED_METHODS.contains(&"Overlay.highlightNode"));
        assert!(SUPPORTED_METHODS.contains(&"CSS.getComputedStyleForNode"));
    }

    #[test]
    fn dispatch_get_computed_style() {
        let session = fixture_session();
        let out = dispatch(
            &session,
            req(10, "CSS.getComputedStyleForNode", json!({"nodeId": 2})),
        );
        let result = out.response.unwrap().result.unwrap();
        let arr = result["computedStyle"].as_array().unwrap();
        assert!(arr.len() >= 10, "computed: {result}");
        let width = arr.iter().find(|p| p["name"] == "width").unwrap();
        assert_eq!(width["value"], "100px");
        let bg = arr
            .iter()
            .find(|p| p["name"] == "background-color")
            .unwrap();
        assert_eq!(bg["value"], "rgb(40, 40, 40)");
    }

    #[test]
    fn dispatch_get_matched_styles() {
        let session = fixture_session();
        let out = dispatch(
            &session,
            req(11, "CSS.getMatchedStylesForNode", json!({"nodeId": 2})),
        );
        let result = out.response.unwrap().result.unwrap();
        let rules = result["matchedCSSRules"].as_array().unwrap();
        assert!(rules.len() >= 2, "matched: {result}");
        // Selection → accent in host
        let s = session.read();
        assert!(s.highlight.show);
        assert_eq!(s.highlight.node_id, Some(2));
    }

    #[test]
    fn highlight_node_resolves_text_child_to_widget() {
        let session = fixture_session();
        let tid = text_node_id(2);
        let _ = dispatch(
            &session,
            req(40, "Overlay.highlightNode", json!({ "nodeId": tid })),
        );
        let s = session.read();
        assert!(s.highlight.show);
        assert_eq!(s.highlight.node_id, Some(2));
    }

    #[test]
    fn dispatch_set_node_value_edits_button_label() {
        let session = fixture_session();
        // Text child for button id 2
        let tid = text_node_id(2);
        let out = dispatch(
            &session,
            req(
                30,
                "DOM.setNodeValue",
                json!({ "nodeId": tid, "value": "Publish" }),
            ),
        );
        assert!(out.response.unwrap().result.is_some());
        let methods: Vec<_> = out.events.iter().map(|e| e.method.as_str()).collect();
        assert!(
            methods.contains(&"DOM.characterDataModified"),
            "events: {methods:?}"
        );
        assert!(
            methods.contains(&"DOM.attributeModified"),
            "events: {methods:?}"
        );
        let char_ev = out
            .events
            .iter()
            .find(|e| e.method == "DOM.characterDataModified")
            .unwrap();
        assert_eq!(char_ev.params["nodeId"], tid);
        assert_eq!(char_ev.params["characterData"], "Publish");
        {
            let s = session.read();
            assert_eq!(s.effective_name(2), "Publish");
            assert_eq!(s.snapshot.get(2).unwrap().name, "Publish");
        }
        // Attribute path
        let out = dispatch(
            &session,
            req(
                31,
                "DOM.setAttributeValue",
                json!({ "nodeId": 2, "name": "aria-label", "value": "Ship it" }),
            ),
        );
        assert!(out.response.unwrap().result.is_some());
        assert_eq!(session.read().effective_name(2), "Ship it");

        // Survives snapshot rebuild
        {
            use crate::snapshot::{Rect, WidgetNode};
            let root = WidgetNode::new(1, "Window", "App")
                .with_tag("html")
                .with_rect(Rect::new(0.0, 0.0, 400.0, 300.0))
                .with_children(vec![2]);
            let btn = WidgetNode::new(2, "button", "Go")
                .with_parent(1)
                .with_rect(Rect::new(50.0, 50.0, 100.0, 30.0));
            let mut s = session.write();
            s.replace_snapshot(Snapshot::from_nodes(
                1,
                vec![root, btn],
                Rect::new(0.0, 0.0, 400.0, 300.0),
                "App",
            ));
            assert_eq!(s.snapshot.get(2).unwrap().name, "Ship it");
        }
    }

    #[test]
    fn dispatch_set_style_texts_persists_and_survives_push() {
        let session = fixture_session();
        let out = dispatch(
            &session,
            req(
                20,
                "CSS.setStyleTexts",
                json!({
                    "edits": [{
                        "styleSheetId": "egui-style-2",
                        "range": {"startLine":0,"startColumn":0,"endLine":0,"endColumn":10},
                        "text": "background-color: rgb(255, 0, 0); color: white;"
                    }]
                }),
            ),
        );
        let result = out.response.unwrap().result.unwrap();
        assert!(result["styles"].as_array().unwrap().len() == 1, "{result}");

        {
            let s = session.read();
            let bg = s
                .snapshot
                .get(2)
                .unwrap()
                .style("background-color")
                .unwrap();
            assert_eq!(bg, "rgb(255, 0, 0)");
            assert!(s.style_edits.contains_key(&2));
        }

        // Host rebuilds snapshot without the edit — merge must re-apply.
        {
            use crate::snapshot::{Rect, WidgetNode};
            let root = WidgetNode::new(1, "Window", "App")
                .with_tag("html")
                .with_rect(Rect::new(0.0, 0.0, 400.0, 300.0))
                .with_children(vec![2]);
            let btn = WidgetNode::new(2, "button", "Go")
                .with_parent(1)
                .with_rect(Rect::new(50.0, 50.0, 100.0, 30.0))
                .with_style("background-color", "rgb(40, 40, 40)");
            let mut s = session.write();
            s.replace_snapshot(Snapshot::from_nodes(
                1,
                vec![root, btn],
                Rect::new(0.0, 0.0, 400.0, 300.0),
                "App",
            ));
            assert_eq!(
                s.snapshot.get(2).unwrap().style("background-color"),
                Some("rgb(255, 0, 0)")
            );
        }

        // Computed reflects edit
        let out = dispatch(
            &session,
            req(21, "CSS.getComputedStyleForNode", json!({"nodeId": 2})),
        );
        let computed = out.response.unwrap().result.unwrap();
        let arr = computed["computedStyle"].as_array().unwrap();
        assert!(
            arr.iter()
                .any(|p| p["name"] == "background-color" && p["value"] == "rgb(255, 0, 0)"),
            "{computed}"
        );
    }

    #[test]
    fn heap_profiler_take_snapshot_streams_chunks() {
        let session = fixture_session();
        let bus = crate::bus::EventBus::default();
        let out = dispatch_with_bus(
            &session,
            Some(&bus),
            req(90, "HeapProfiler.takeHeapSnapshot", json!({ "reportProgress": true })),
        );
        assert!(out.response.unwrap().result.is_some());
        // With bus, events go to bus not outcome
        assert!(out.events.is_empty());
        let recent = bus.take_recent();
        assert!(
            recent
                .iter()
                .any(|e| e.method == "HeapProfiler.addHeapSnapshotChunk"),
            "{recent:?}"
        );
        assert!(
            recent.iter().any(|e| e.method == "HeapProfiler.reportHeapSnapshotProgress"
                && e.params.get("finished") == Some(&json!(true))),
            "{recent:?}"
        );
        // Reconstruct JSON from chunks
        let mut body = String::new();
        for e in &recent {
            if e.method == "HeapProfiler.addHeapSnapshotChunk" {
                body.push_str(e.params["chunk"].as_str().unwrap_or(""));
            }
        }
        let v: Value = serde_json::from_str(&body).expect("heapsnapshot json");
        assert!(v["snapshot"]["node_count"].as_u64().unwrap() >= 2);
    }

    #[test]
    fn memory_get_dom_counters_uses_widget_count() {
        let session = fixture_session();
        let out = dispatch(&session, req(91, "Memory.getDOMCounters", json!({})));
        let r = out.response.unwrap().result.unwrap();
        assert_eq!(r["documents"], 1);
        assert!(r["nodes"].as_i64().unwrap() >= 2);
    }

    #[test]
    fn page_get_navigation_history_has_entries_for_perf_panel() {
        // TimelinePanel.#evaluateInspectedURL does:
        //   entries[currentIndex].url
        // Soft {} caused: undefined[undefined] → reading 'undefined'
        let session = fixture_session();
        let out = dispatch(&session, req(80, "Page.getNavigationHistory", json!({})));
        let r = out.response.unwrap().result.unwrap();
        let idx = r["currentIndex"].as_u64().expect("currentIndex") as usize;
        let entries = r["entries"].as_array().expect("entries array");
        assert!(
            !entries.is_empty(),
            "entries must be non-empty: {r}"
        );
        let url = entries
            .get(idx)
            .and_then(|e| e.get("url"))
            .and_then(|u| u.as_str())
            .expect("entries[currentIndex].url");
        assert!(!url.is_empty(), "url empty: {r}");
        assert!(entries[idx].get("id").is_some());
        assert!(entries[idx].get("title").is_some());
        assert!(entries[idx].get("transitionType").is_some());
    }

    #[test]
    fn dispatch_network_enable_replays_via_events() {
        let session = fixture_session();
        let bus = crate::bus::EventBus::default();
        let tap = crate::network::NetworkTap::new(session.clone(), bus.clone());
        // Record before enable — should replay on enable without bus.
        let id = tap.begin("GET", "https://example.com/a", Default::default());
        tap.headers_received(&id, 200, "OK", Default::default(), "text/plain");
        tap.finish(&id, Some(b"hi".to_vec()));

        let out = dispatch(&session, req(40, "Network.enable", json!({})));
        assert!(out.response.unwrap().result.is_some());
        assert!(session.read().network.enabled);
        let methods: Vec<_> = out.events.iter().map(|e| e.method.as_str()).collect();
        assert!(
            methods.iter().any(|m| *m == "Network.requestWillBeSent"),
            "{methods:?}"
        );
        assert!(
            methods.iter().any(|m| *m == "Network.loadingFinished"),
            "{methods:?}"
        );

        let body = dispatch(
            &session,
            req(41, "Network.getResponseBody", json!({ "requestId": id })),
        );
        let r = body.response.unwrap().result.unwrap();
        assert_eq!(r["body"], "hi");
        assert_eq!(r["base64Encoded"], false);
    }

    #[test]
    fn dispatch_tracing_start_end_emits_batches() {
        let session = fixture_session();
        let _ = dispatch(&session, req(50, "Tracing.start", json!({})));
        assert!(session.read().trace.is_recording());
        {
            let s = session.read();
            let t0 = s.trace.now_us();
            s.trace.complete("Frame", "egui", t0, t0 + 1000, None);
        }
        let out = dispatch(&session, req(51, "Tracing.end", json!({})));
        assert!(out.response.unwrap().result.is_some());
        assert!(!session.read().trace.is_recording());
        let methods: Vec<_> = out.events.iter().map(|e| e.method.as_str()).collect();
        assert!(
            methods.iter().any(|m| *m == "Tracing.dataCollected"),
            "{methods:?}"
        );
        assert!(
            methods.iter().any(|m| *m == "Tracing.tracingComplete"),
            "{methods:?}"
        );
    }

    #[test]
    fn dispatch_tracing_return_as_stream_has_handle_and_io_read() {
        // Chrome Performance panel path — missing stream was the crash.
        let session = fixture_session();
        let _ = dispatch(
            &session,
            req(
                70,
                "Tracing.start",
                json!({
                    "transferMode": "ReturnAsStream",
                    "streamFormat": "json",
                    "traceConfig": {
                        "includedCategories": ["egui", "devtools.timeline"],
                        "excludedCategories": [],
                    }
                }),
            ),
        );
        {
            let s = session.read();
            let t0 = s.trace.now_us();
            s.trace.complete("layout", "egui", t0, t0 + 800, None);
            s.trace.complete("Frame", "egui", t0, t0 + 2000, None);
        }
        let out = dispatch(&session, req(71, "Tracing.end", json!({})));
        let methods: Vec<_> = out.events.iter().map(|e| e.method.as_str()).collect();
        assert!(
            !methods.iter().any(|m| *m == "Tracing.dataCollected"),
            "ReturnAsStream must not also emit dataCollected: {methods:?}"
        );
        let complete = out
            .events
            .iter()
            .find(|e| e.method == "Tracing.tracingComplete")
            .expect("tracingComplete");
        let stream = complete.params["stream"]
            .as_str()
            .expect("stream handle required by Chrome Performance UI");
        assert!(!stream.is_empty());

        let body = dispatch(
            &session,
            req(72, "IO.read", json!({ "handle": stream })),
        );
        let r = body.response.unwrap().result.unwrap();
        assert_eq!(r["eof"], true);
        let data = r["data"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(data).unwrap();
        assert!(
            parsed
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["name"] == "Frame"),
            "{parsed}"
        );

        let _ = dispatch(
            &session,
            req(73, "IO.close", json!({ "handle": stream })),
        );
    }

    #[test]
    fn dispatch_with_bus_does_not_double_deliver_tracing() {
        let session = fixture_session();
        let bus = crate::bus::EventBus::default();
        let _ = dispatch_with_bus(
            &session,
            Some(&bus),
            req(60, "Tracing.start", json!({ "transferMode": "ReturnAsStream" })),
        );
        {
            let s = session.read();
            let t0 = s.trace.now_us();
            s.trace.complete("ui", "egui", t0, t0 + 500, None);
        }
        let out = dispatch_with_bus(&session, Some(&bus), req(61, "Tracing.end", json!({})));
        // Events go via bus only when bus is present.
        assert!(out.events.is_empty());
        let recent = bus.take_recent();
        assert!(
            recent
                .iter()
                .any(|e| e.method == "Tracing.tracingComplete"
                    && e.params.get("stream").is_some()),
            "{recent:?}"
        );
    }
}
