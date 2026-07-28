//! Integration: discovery HTTP + real CDP WebSocket against the shipped server.

#![cfg(feature = "server")]

use peegui::cdp::new_session;
use peegui::server;
use peegui::snapshot::{Rect, Snapshot, WidgetNode};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

fn fixture() -> Snapshot {
    let root = WidgetNode::new(1, "Window", "TestApp")
        .with_tag("html")
        .with_rect(Rect::new(0.0, 0.0, 400.0, 300.0))
        .with_children(vec![2]);
    let btn = WidgetNode::new(2, "button", "Save")
        .with_parent(1)
        .with_rect(Rect::new(20.0, 30.0, 80.0, 24.0))
        .with_style_source("theme.blend")
        .with_style("background-color", "rgb(30, 30, 30)")
        .with_style("border-radius", "6px");
    Snapshot::from_nodes(
        1,
        vec![root, btn],
        Rect::new(0.0, 0.0, 400.0, 300.0),
        "TestApp",
    )
}

async fn cdp_call(
    write: &mut (impl SinkExt<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin),
    read: &mut (impl StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
              + Unpin),
    id: i64,
    method: &str,
    params: Value,
) -> Value {
    let msg = json!({"id": id, "method": method, "params": params});
    write
        .send(Message::Text(msg.to_string().into()))
        .await
        .expect("send");
    // Read until we get a response with matching id (skip events).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let item = tokio::time::timeout(left, read.next())
            .await
            .expect("timeout waiting for cdp response")
            .expect("ws closed")
            .expect("ws error");
        match item {
            Message::Text(t) => {
                let v: Value = serde_json::from_str(&t).expect("json");
                if v.get("id") == Some(&json!(id)) {
                    return v;
                }
                // event — continue
            }
            Message::Ping(_) | Message::Pong(_) => {}
            other => panic!("unexpected ws message: {other:?}"),
        }
    }
}

#[tokio::test]
async fn discovery_and_cdp_elements_loop() {
    let session = new_session(fixture());
    let handle = server::start("127.0.0.1:0".parse::<SocketAddr>().unwrap(), session.clone())
        .await
        .expect("bind");
    let addr = handle.addr();
    let port = addr.port();

    // ── discovery ──────────────────────────────────────────────────────
    let body = tokio::task::spawn_blocking(move || {
        // Use std TCP + minimal HTTP to avoid pulling reqwest.
        use std::io::{Read, Write};
        use std::net::TcpStream;
        let mut stream = TcpStream::connect(addr).expect("connect");
        stream
            .write_all(
                format!("GET /json/list HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .unwrap();
        let mut buf = String::new();
        stream.read_to_string(&mut buf).unwrap();
        buf
    })
    .await
    .unwrap();

    assert!(
        body.contains("webSocketDebuggerUrl"),
        "discovery body missing ws url: {body}"
    );
    assert!(
        body.contains("egui-target") || body.contains("/devtools/page/"),
        "discovery body: {body}"
    );

    // ── CDP websocket ──────────────────────────────────────────────────
    let ws_url = format!("ws://127.0.0.1:{port}/devtools/page/egui-target");
    let (ws, _) = tokio_tungstenite::connect_async(&ws_url)
        .await
        .expect("ws connect");
    let (mut write, mut read) = ws.split();

    let en = cdp_call(&mut write, &mut read, 1, "DOM.enable", json!({})).await;
    assert!(en.get("result").is_some(), "DOM.enable: {en}");

    let _ = cdp_call(&mut write, &mut read, 2, "Overlay.enable", json!({})).await;

    let doc = cdp_call(
        &mut write,
        &mut read,
        3,
        "DOM.getDocument",
        json!({"depth": -1}),
    )
    .await;
    let root = &doc["result"]["root"];
    assert_eq!(root["nodeName"], "#document", "doc: {doc}");
    let html = &root["children"][0];
    assert!(
        html["nodeId"].as_i64().unwrap_or(0) > 0,
        "html node: {html}"
    );
    // Find button descendant
    let tree_str = doc.to_string();
    assert!(
        tree_str.contains("button") || tree_str.contains("Save"),
        "tree should include button: {tree_str}"
    );

    let boxm = cdp_call(
        &mut write,
        &mut read,
        4,
        "DOM.getBoxModel",
        json!({"nodeId": 2}),
    )
    .await;
    let width = boxm["result"]["model"]["width"].as_f64().unwrap_or(0.0);
    let height = boxm["result"]["model"]["height"].as_f64().unwrap_or(0.0);
    assert!(width > 0.0 && height > 0.0, "box model: {boxm}");

    let hit = cdp_call(
        &mut write,
        &mut read,
        5,
        "DOM.getNodeForLocation",
        json!({"x": 25, "y": 35}),
    )
    .await;
    assert_eq!(hit["result"]["nodeId"], 2, "hit: {hit}");

    let hl = cdp_call(
        &mut write,
        &mut read,
        6,
        "Overlay.highlightNode",
        json!({"nodeId": 2}),
    )
    .await;
    assert!(hl.get("result").is_some(), "highlight: {hl}");
    {
        let s = session.read();
        assert!(s.highlight.show);
        assert_eq!(s.highlight.node_id, Some(2));
    }

    let hide = cdp_call(&mut write, &mut read, 7, "Overlay.hideHighlight", json!({})).await;
    assert!(hide.get("result").is_some(), "hide: {hide}");
    {
        let s = session.read();
        assert!(!s.highlight.show);
    }

    let _ = cdp_call(&mut write, &mut read, 8, "CSS.enable", json!({})).await;
    let computed = cdp_call(
        &mut write,
        &mut read,
        9,
        "CSS.getComputedStyleForNode",
        json!({"nodeId": 2}),
    )
    .await;
    let carr = computed["result"]["computedStyle"]
        .as_array()
        .expect("computedStyle array");
    assert!(carr.len() >= 10, "computed: {computed}");
    assert!(
        carr.iter()
            .any(|p| p["name"] == "width" && p["value"] == "80px"),
        "width in computed: {computed}"
    );
    assert!(
        carr.iter()
            .any(|p| p["name"] == "background-color" && p["value"] == "rgb(30, 30, 30)"),
        "bg in computed: {computed}"
    );

    let matched = cdp_call(
        &mut write,
        &mut read,
        10,
        "CSS.getMatchedStylesForNode",
        json!({"nodeId": 2}),
    )
    .await;
    let rules = matched["result"]["matchedCSSRules"]
        .as_array()
        .expect("matchedCSSRules");
    assert!(rules.len() >= 2, "matched: {matched}");

    handle.shutdown().await;
}
