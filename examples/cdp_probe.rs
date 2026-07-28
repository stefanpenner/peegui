//! One-shot CDP client against a running server (or starts none — expects EGUI_CDP_URL).
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

#[tokio::main]
async fn main() {
    let base = std::env::var("EGUI_CDP_HTTP").expect("EGUI_CDP_HTTP e.g. http://127.0.0.1:9222");
    let list_url = format!("{}/json/list", base.trim_end_matches('/'));
    let body = reqwest_get(&list_url);
    println!("DISCOVERY {body}");
    let v: Value = serde_json::from_str(&body).expect("list json");
    let ws_url = v[0]["webSocketDebuggerUrl"].as_str().expect("ws url").to_string();
    println!("WS {ws_url}");

    let (ws, _) = tokio_tungstenite::connect_async(&ws_url).await.expect("connect");
    let (mut w, mut r) = ws.split();

    async fn call(
        w: &mut (impl SinkExt<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin),
        r: &mut (impl StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin),
        id: i64,
        method: &str,
        params: Value,
    ) -> Value {
        let msg = json!({"id": id, "method": method, "params": params});
        w.send(Message::Text(msg.to_string().into())).await.unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let item = tokio::time::timeout(left, r.next()).await.unwrap().unwrap().unwrap();
            if let Message::Text(t) = item {
                let v: Value = serde_json::from_str(&t).unwrap();
                if v.get("id") == Some(&json!(id)) {
                    return v;
                }
            }
        }
    }

    for (id, method, params) in [
        (1, "DOM.enable", json!({})),
        (2, "Overlay.enable", json!({})),
        (3, "CSS.enable", json!({})),
        (4, "DOM.getDocument", json!({"depth": -1})),
        (5, "DOM.getBoxModel", json!({"nodeId": 4})),
        (6, "DOM.getNodeForLocation", json!({"x": 30, "y": 70})),
        (7, "CSS.getComputedStyleForNode", json!({"nodeId": 4})),
        (8, "CSS.getMatchedStylesForNode", json!({"nodeId": 4})),
        (
            9,
            "CSS.setStyleTexts",
            json!({
                "edits": [{
                    "styleSheetId": "egui-style-4",
                    "range": {"startLine":0,"startColumn":0,"endLine":0,"endColumn":40},
                    "text": "background-color: rgb(200, 40, 40); color: white; border-radius: 12px;"
                }]
            }),
        ),
        (10, "CSS.getComputedStyleForNode", json!({"nodeId": 4})),
        (
            11,
            "DOM.setNodeValue",
            json!({ "nodeId": 1_000_004, "value": "Publish" }),
        ),
        (12, "DOM.describeNode", json!({ "nodeId": 4, "depth": 1 })),
        (13, "Overlay.highlightNode", json!({"nodeId": 4})),
        (14, "Overlay.hideHighlight", json!({})),
    ] {
        let resp = call(&mut w, &mut r, id, method, params).await;
        println!(">>> {method}");
        println!("{}", serde_json::to_string_pretty(&resp).unwrap());
        assert!(resp.get("result").is_some(), "{resp}");
        if method == "CSS.getComputedStyleForNode" && id == 7 {
            let arr = resp["result"]["computedStyle"].as_array().expect("computed");
            assert!(arr.len() >= 10, "computed too thin: {resp}");
            assert!(
                arr.iter().any(|p| p["name"] == "width"),
                "width missing: {resp}"
            );
        }
        if method == "CSS.getMatchedStylesForNode" {
            let rules = resp["result"]["matchedCSSRules"]
                .as_array()
                .expect("matched");
            assert!(rules.len() >= 2, "expected geometry+theme rules: {resp}");
        }
        if method == "CSS.setStyleTexts" {
            assert_eq!(
                resp["result"]["styles"].as_array().map(|a| a.len()),
                Some(1),
                "{resp}"
            );
        }
        if method == "CSS.getComputedStyleForNode" && id == 10 {
            let arr = resp["result"]["computedStyle"].as_array().expect("computed");
            assert!(
                arr.iter().any(|p| p["name"] == "background-color"
                    && p["value"] == "rgb(200, 40, 40)"),
                "edit not reflected: {resp}"
            );
        }
        if method == "DOM.describeNode" && id == 12 {
            let node = &resp["result"]["node"];
            let kids = node["children"].as_array().cloned().unwrap_or_default();
            let text = kids.iter().find(|c| c["nodeName"] == "#text");
            assert!(
                text.map(|t| t["nodeValue"] == "Publish").unwrap_or(false),
                "label edit not in tree: {resp}"
            );
        }
    }
    println!("CDP_SESSION_OK");
}

fn reqwest_get(url: &str) -> String {
    // Parse http://host:port/path
    let url = url.trim_start_matches("http://");
    let (hostport, path) = url.split_once('/').unwrap_or((url, ""));
    let path = format!("/{path}");
    use std::io::{Read, Write};
    use std::net::TcpStream;
    let mut s = TcpStream::connect(hostport).expect("connect");
    let req = format!("GET {path} HTTP/1.1\r\nHost: {hostport}\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut buf = String::new();
    s.read_to_string(&mut buf).unwrap();
    let body = buf.split("\r\n\r\n").nth(1).unwrap_or(&buf);
    body.to_string()
}
