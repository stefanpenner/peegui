//! Chrome Performance panel CDP compatibility.
//!
//! Mirrors `front_end/services/tracing/TracingManager.ts` (ReportEvents)
//! plus the ReturnAsStream path some clients still use.
//!
//! Run:
//! ```sh
//! cargo test -p peegui --features server --test chrome_perf_compat -- --nocapture
//! ```

#![cfg(feature = "server")]

use peegui::cdp::Hub;
use peegui::server;
use peegui::snapshot::{Rect, Snapshot, WidgetNode};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

fn fixture() -> Snapshot {
    let root = WidgetNode::new(1, "Window", "PerfApp")
        .with_tag("html")
        .with_rect(Rect::new(0.0, 0.0, 400.0, 300.0))
        .with_children(vec![2]);
    let btn = WidgetNode::new(2, "button", "Go")
        .with_parent(1)
        .with_rect(Rect::new(20.0, 30.0, 80.0, 24.0));
    Snapshot::from_nodes(
        1,
        vec![root, btn],
        Rect::new(0.0, 0.0, 400.0, 300.0),
        "PerfApp",
    )
}

struct CdpClient {
    write: futures_util::stream::SplitSink<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        Message,
    >,
    read: futures_util::stream::SplitStream<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    >,
    next_id: i64,
    events: Vec<Value>,
}

impl CdpClient {
    async fn connect(addr: SocketAddr) -> Self {
        let body = tokio::task::spawn_blocking(move || {
            use std::io::{Read, Write};
            use std::net::TcpStream;
            let mut s = TcpStream::connect(addr).expect("tcp");
            s.write_all(
                format!("GET /json/list HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .unwrap();
            let mut buf = String::new();
            s.read_to_string(&mut buf).unwrap();
            buf
        })
        .await
        .unwrap();
        let json_start = body.find('[').expect("json array");
        let list: Value = serde_json::from_str(&body[json_start..]).expect("list");
        let ws_url = list[0]["webSocketDebuggerUrl"]
            .as_str()
            .expect("ws")
            .to_string();
        let (ws, _) = tokio_tungstenite::connect_async(&ws_url)
            .await
            .expect("ws connect");
        let (write, read) = ws.split();
        Self {
            write,
            read,
            next_id: 1,
            events: Vec::new(),
        }
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let msg = json!({"id": id, "method": method, "params": params});
        self.write
            .send(Message::Text(msg.to_string().into()))
            .await
            .expect("send");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let item = tokio::time::timeout(left, self.read.next())
                .await
                .unwrap_or_else(|_| panic!("timeout waiting for {method}"))
                .expect("ws closed")
                .expect("ws err");
            match item {
                Message::Text(t) => {
                    let v: Value = serde_json::from_str(&t).expect("json");
                    if v.get("id") == Some(&json!(id)) {
                        return v;
                    }
                    if v.get("method").is_some() {
                        self.events.push(v);
                    }
                }
                Message::Ping(p) => {
                    let _ = self.write.send(Message::Pong(p)).await;
                }
                _ => {}
            }
        }
    }

    /// Wait until we see `method` event, or timeout.
    async fn wait_event(&mut self, method: &str, timeout: Duration) -> Value {
        if let Some(e) = self
            .events
            .iter()
            .find(|e| e.get("method") == Some(&json!(method)))
        {
            return e.clone();
        }
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let item = tokio::time::timeout(left, self.read.next())
                .await
                .unwrap_or_else(|_| panic!("timeout waiting for event {method}"))
                .expect("ws closed")
                .expect("ws err");
            if let Message::Text(t) = item {
                let v: Value = serde_json::from_str(&t).expect("json");
                if v.get("method") == Some(&json!(method)) {
                    self.events.push(v.clone());
                    return v;
                }
                if v.get("method").is_some() {
                    self.events.push(v);
                }
            }
        }
    }

    fn take_events(&mut self, method: &str) -> Vec<Value> {
        let (hit, rest): (Vec<_>, Vec<_>) = self
            .events
            .drain(..)
            .partition(|e| e.get("method") == Some(&json!(method)));
        self.events = rest;
        hit
    }
}

/// Exact params from TracingManager.start (DevTools main).
fn chrome_tracing_start_params() -> Value {
    json!({
        "bufferUsageReportingInterval": 500,
        "transferMode": "ReportEvents",
        "traceConfig": {
            "recordMode": "recordUntilFull",
            "traceBufferSizeInKb": 1_200_000,
            "includedCategories": [
                "-*",
                "devtools.timeline",
                "disabled-by-default-devtools.timeline",
                "disabled-by-default-devtools.timeline.frame",
                "v8",
                "v8.execute",
                "egui",
                "blink.user_timing",
            ]
        }
    })
}

#[tokio::test]
async fn chrome_performance_report_events_path() {
    let hub = Hub::new(fixture());
    let session = hub.session.clone();
    let handle = server::start_hub("127.0.0.1:0".parse::<SocketAddr>().unwrap(), hub)
        .await
        .expect("bind");
    let addr = handle.addr();

    let mut c = CdpClient::connect(addr).await;

    // DevTools enable storm (subset)
    for m in [
        "Page.enable",
        "Runtime.enable",
        "Debugger.enable",
        "Network.enable",
        "Performance.enable",
        "Profiler.enable",
    ] {
        let r = c.call(m, json!({})).await;
        assert!(r.get("result").is_some(), "{m}: {r}");
        assert!(r.get("error").is_none(), "{m}: {r}");
    }

    // ── TimelinePanel.#evaluateInspectedURL path (the real UI crash) ──
    // Soft Page.getNavigationHistory → {} made:
    //   entries[currentIndex] → undefined[undefined]
    //   TypeError: Cannot read properties of undefined (reading 'undefined')
    let nav = c.call("Page.getNavigationHistory", json!({})).await;
    assert!(nav.get("error").is_none(), "getNavigationHistory: {nav}");
    let idx = nav["result"]["currentIndex"]
        .as_u64()
        .expect("currentIndex required") as usize;
    let entries = nav["result"]["entries"]
        .as_array()
        .expect("entries required");
    let url = entries
        .get(idx)
        .and_then(|e| e.get("url"))
        .and_then(|u| u.as_str())
        .unwrap_or_else(|| panic!("entries[{idx}].url missing — Chrome Perf UI crash path: {nav}"));
    assert!(!url.is_empty(), "empty url: {nav}");
    eprintln!("evaluateInspectedURL ok → {url}");

    // Resource tree (ResourceTreeModel)
    let tree = c.call("Page.getResourceTree", json!({})).await;
    assert!(
        tree["result"]["frameTree"]["frame"]["url"].is_string(),
        "{tree}"
    );

    // Start like Chrome Performance
    let start = c.call("Tracing.start", chrome_tracing_start_params()).await;
    assert!(
        start.get("result").is_some() && start.get("error").is_none(),
        "Tracing.start failed: {start}"
    );
    assert!(session.read().trace.is_recording());

    // Host records frames while recording (like eframe_demo)
    {
        let s = session.read();
        for i in 0..5u64 {
            let t0 = 10_000 + i * 10_000;
            s.trace.frame(
                t0,
                t0 + 8_000,
                &[
                    ("layout", t0 + 100, t0 + 1_500),
                    ("paint", t0 + 1_500, t0 + 4_000),
                    ("ui", t0 + 4_000, t0 + 7_500),
                ],
                Some(json!({"frameSeqId": i})),
            );
        }
    }

    // Chrome warmup after start
    let eval = c
        .call(
            "Runtime.evaluate",
            json!({
                "expression": "(async function(){ await 1; })()",
                "throwOnSideEffect": true
            }),
        )
        .await;
    assert!(eval.get("result").is_some(), "Runtime.evaluate: {eval}");
    assert!(
        eval["result"].get("result").is_some(),
        "evaluate must return RemoteObject under result: {eval}"
    );

    // Stop
    let end = c.call("Tracing.end", json!({})).await;
    assert!(end.get("result").is_some() && end.get("error").is_none(), "{end}");

    // Must receive dataCollected then tracingComplete (ReportEvents)
    let complete = c
        .wait_event("Tracing.tracingComplete", Duration::from_secs(3))
        .await;
    assert!(
        complete["params"].get("dataLossOccurred").is_some(),
        "tracingComplete needs dataLossOccurred: {complete}"
    );
    // ReportEvents: no stream required (stream would be optional)
    let data_events = c.take_events("Tracing.dataCollected");
    // complete was also pushed to events — also gather from events that arrived before wait
    let mut all_data = data_events;
    all_data.extend(
        c.events
            .iter()
            .filter(|e| e.get("method") == Some(&json!("Tracing.dataCollected")))
            .cloned(),
    );
    // Also the ones collected during wait_event before complete
    let mut total_events = 0usize;
    for batch in &all_data {
        let arr = batch["params"]["value"]
            .as_array()
            .unwrap_or_else(|| panic!("dataCollected.value must be array: {batch}"));
        for ev in arr {
            assert!(ev.get("name").is_some(), "event missing name: {ev}");
            assert!(ev.get("ph").is_some(), "event missing ph: {ev}");
            assert!(ev.get("ts").is_some(), "event missing ts: {ev}");
            assert!(ev.get("pid").is_some(), "event missing pid: {ev}");
            assert!(ev.get("tid").is_some(), "event missing tid: {ev}");
            total_events += 1;
        }
    }
    assert!(
        total_events >= 3,
        "expected frame samples in dataCollected, got {total_events} events in {} batches: {all_data:?}",
        all_data.len()
    );

    // Must stay generic: no TracingStartedInBrowser (hides custom slice names).
    for batch in &all_data {
        for ev in batch["params"]["value"].as_array().unwrap() {
            let name = ev["name"].as_str().unwrap_or("");
            assert_ne!(
                name, "TracingStartedInBrowser",
                "chrome-web marker would hide egui slices in Performance UI"
            );
            if ev["ph"] == "X" {
                assert!(
                    ev["dur"].as_u64().unwrap_or(0) > 0,
                    "complete event needs dur>0: {ev}"
                );
            }
        }
    }
    let has_runtask = all_data.iter().any(|b| {
        b["params"]["value"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["name"] == "RunTask")
    });
    assert!(has_runtask, "expected RunTask parent slices");

    println!("OK chrome ReportEvents path: {total_events} events (generic mode)");
    handle.shutdown().await;
}

#[tokio::test]
async fn chrome_return_as_stream_path() {
    let hub = Hub::new(fixture());
    let session = hub.session.clone();
    let handle = server::start_hub("127.0.0.1:0".parse::<SocketAddr>().unwrap(), hub)
        .await
        .expect("bind");
    let mut c = CdpClient::connect(handle.addr()).await;

    let start = c
        .call(
            "Tracing.start",
            json!({
                "transferMode": "ReturnAsStream",
                "streamFormat": "json",
                "traceConfig": {
                    "includedCategories": ["egui", "devtools.timeline"]
                }
            }),
        )
        .await;
    assert!(start.get("error").is_none(), "{start}");
    {
        let s = session.read();
        let t0 = s.trace.now_us();
        s.trace.complete("Frame", "egui", t0, t0 + 2000, None);
    }
    let end = c.call("Tracing.end", json!({})).await;
    assert!(end.get("error").is_none(), "{end}");

    let complete = c
        .wait_event("Tracing.tracingComplete", Duration::from_secs(3))
        .await;
    let stream = complete["params"]["stream"]
        .as_str()
        .unwrap_or_else(|| panic!("stream required: {complete}"));
    assert!(!stream.is_empty());

    let body = c
        .call("IO.read", json!({ "handle": stream }))
        .await;
    assert!(body.get("error").is_none(), "{body}");
    assert_eq!(body["result"]["eof"], true);
    let data = body["result"]["data"].as_str().expect("data");
    let parsed: Value = serde_json::from_str(data).expect("json array");
    assert!(parsed.as_array().unwrap().len() >= 1);

    let _ = c.call("IO.close", json!({ "handle": stream })).await;
    println!("OK chrome ReturnAsStream path");
    handle.shutdown().await;
}
