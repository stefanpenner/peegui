//! Live probe that speaks like Chrome's Performance panel.
//!
//! ```sh
//! # against running demo/harness:
//! EGUI_CDP_HTTP=http://127.0.0.1:9222 cargo run -p peegui \
//!   --example chrome_perf_probe --features server
//! ```
//!
//! Exit 0 = Chrome-compatible Performance path works.

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

#[tokio::main]
async fn main() {
    let base = std::env::var("EGUI_CDP_HTTP").unwrap_or_else(|_| "http://127.0.0.1:9222".into());
    let list_url = format!("{}/json/list", base.trim_end_matches('/'));
    let body = http_get(&list_url);
    let json_start = body.find('[').unwrap_or_else(|| {
        eprintln!("FAIL discovery not JSON: {body}");
        std::process::exit(2);
    });
    let list: Value = serde_json::from_str(&body[json_start..]).expect("list");
    let ws_url = list[0]["webSocketDebuggerUrl"]
        .as_str()
        .expect("ws")
        .to_string();
    eprintln!("WS {ws_url}");

    let (ws, _) = tokio_tungstenite::connect_async(&ws_url)
        .await
        .expect("connect");
    let (mut w, mut r) = ws.split();
    let mut next_id = 1i64;
    let mut pending_events: Vec<Value> = Vec::new();

    async fn call(
        w: &mut (impl SinkExt<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin),
        r: &mut (impl StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
                  + Unpin),
        next_id: &mut i64,
        events: &mut Vec<Value>,
        method: &str,
        params: Value,
    ) -> Value {
        let id = *next_id;
        *next_id += 1;
        let msg = json!({"id": id, "method": method, "params": params});
        w.send(Message::Text(msg.to_string().into())).await.unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let item = tokio::time::timeout(left, r.next())
                .await
                .unwrap_or_else(|_| panic!("timeout on {method}"))
                .unwrap()
                .unwrap();
            match item {
                Message::Text(t) => {
                    let v: Value = serde_json::from_str(&t).unwrap();
                    if v.get("id") == Some(&json!(id)) {
                        return v;
                    }
                    if v.get("method").is_some() {
                        events.push(v);
                    }
                }
                Message::Ping(p) => {
                    let _ = w.send(Message::Pong(p)).await;
                }
                _ => {}
            }
        }
    }

    async fn wait_ev(
        r: &mut (impl StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
                  + Unpin),
        w: &mut (impl SinkExt<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin),
        events: &mut Vec<Value>,
        method: &str,
    ) -> Value {
        if let Some(e) = events
            .iter()
            .find(|e| e.get("method") == Some(&json!(method)))
        {
            return e.clone();
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let item = tokio::time::timeout(left, r.next())
                .await
                .unwrap_or_else(|_| panic!("timeout event {method}"))
                .unwrap()
                .unwrap();
            if let Message::Text(t) = item {
                let v: Value = serde_json::from_str(&t).unwrap();
                if v.get("method") == Some(&json!(method)) {
                    events.push(v.clone());
                    return v;
                }
                if v.get("method").is_some() {
                    events.push(v);
                }
            } else if let Message::Ping(p) = item {
                let _ = w.send(Message::Pong(p)).await;
            }
        }
    }

    let mut fails = Vec::new();

    // ── path 0: evaluateInspectedURL (the UI crash you hit) ───────────
    eprintln!("--- path 0: Page.getNavigationHistory (Perf UI preflight) ---");
    for m in ["Page.enable", "Runtime.enable", "Network.enable"] {
        let r = call(&mut w, &mut r, &mut next_id, &mut pending_events, m, json!({})).await;
        if r.get("error").is_some() {
            fails.push(format!("{m} error: {r}"));
        }
    }
    let nav = call(
        &mut w,
        &mut r,
        &mut next_id,
        &mut pending_events,
        "Page.getNavigationHistory",
        json!({}),
    )
    .await;
    match (
        nav["result"]["currentIndex"].as_u64(),
        nav["result"]["entries"].as_array(),
    ) {
        (Some(idx), Some(entries)) => {
            let entry = entries.get(idx as usize);
            match entry.and_then(|e| e.get("url")).and_then(|u| u.as_str()) {
                Some(url) if !url.is_empty() => {
                    eprintln!("evaluateInspectedURL ok → {url}");
                }
                _ => fails.push(format!(
                    "entries[{idx}].url missing (Chrome crash path): {nav}"
                )),
            }
        }
        _ => fails.push(format!(
            "Page.getNavigationHistory must return currentIndex+entries: {nav}"
        )),
    }

    // ── path A: ReportEvents (current Chrome Performance) ─────────────
    eprintln!("--- path A: ReportEvents (Chrome Performance) ---");
    for m in [
        "Performance.enable",
        "Profiler.enable",
    ] {
        let r = call(&mut w, &mut r, &mut next_id, &mut pending_events, m, json!({})).await;
        if r.get("error").is_some() {
            fails.push(format!("{m} error: {r}"));
        }
    }

    let start = call(
        &mut w,
        &mut r,
        &mut next_id,
        &mut pending_events,
        "Tracing.start",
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
                    "egui",
                    "v8"
                ]
            }
        }),
    )
    .await;
    if start.get("error").is_some() || start.get("result").is_none() {
        fails.push(format!("Tracing.start ReportEvents: {start}"));
    }

    // Warmup like TimelineController
    let eval = call(
        &mut w,
        &mut r,
        &mut next_id,
        &mut pending_events,
        "Runtime.evaluate",
        json!({
            "expression": "(async function(){ await 1; })()",
            "throwOnSideEffect": true
        }),
    )
    .await;
    if eval["result"].get("result").is_none() {
        fails.push(format!("Runtime.evaluate missing result.result: {eval}"));
    }

    // Give live demo time to emit frame scopes
    tokio::time::sleep(Duration::from_millis(400)).await;

    let end = call(
        &mut w,
        &mut r,
        &mut next_id,
        &mut pending_events,
        "Tracing.end",
        json!({}),
    )
    .await;
    if end.get("error").is_some() {
        fails.push(format!("Tracing.end: {end}"));
    }

    let complete = wait_ev(
        &mut r,
        &mut w,
        &mut pending_events,
        "Tracing.tracingComplete",
    )
    .await;
    if complete["params"].get("dataLossOccurred").is_none() {
        fails.push(format!("tracingComplete missing dataLossOccurred: {complete}"));
    }

    let mut n_events = 0usize;
    for e in &pending_events {
        if e.get("method") == Some(&json!("Tracing.dataCollected")) {
            if let Some(arr) = e["params"]["value"].as_array() {
                for ev in arr {
                    if ev.get("name").is_none() || ev.get("ts").is_none() {
                        fails.push(format!("bad event shape: {ev}"));
                    }
                    n_events += 1;
                }
            } else {
                fails.push(format!("dataCollected.value not array: {e}"));
            }
        }
    }
    eprintln!("ReportEvents: {n_events} events, complete={complete}");
    if n_events == 0 {
        fails.push("0 events in ReportEvents path".into());
    }
    // Generic mode: custom names only show if we avoid chrome-web markers.
    for e in &pending_events {
        if e.get("method") != Some(&json!("Tracing.dataCollected")) {
            continue;
        }
        if let Some(arr) = e["params"]["value"].as_array() {
            for ev in arr {
                if ev["name"] == "TracingStartedInBrowser" {
                    fails.push(
                        "TracingStartedInBrowser present — Performance hides custom slices"
                            .into(),
                    );
                }
                if ev["ph"] == "X" && ev["dur"].as_u64().unwrap_or(0) == 0 {
                    fails.push(format!("zero-dur complete event: {ev}"));
                }
            }
        }
    }
    let has_slice = pending_events.iter().any(|e| {
        e.get("method") == Some(&json!("Tracing.dataCollected"))
            && e["params"]["value"]
                .as_array()
                .map(|a| a.iter().any(|ev| ev["ph"] == "X"))
                .unwrap_or(false)
    });
    if !has_slice {
        fails.push("no ph:X complete slices for flame chart".into());
    }

    // ── path B: ReturnAsStream ────────────────────────────────────────
    eprintln!("--- path B: ReturnAsStream ---");
    pending_events.clear();
    let start = call(
        &mut w,
        &mut r,
        &mut next_id,
        &mut pending_events,
        "Tracing.start",
        json!({
            "transferMode": "ReturnAsStream",
            "streamFormat": "json",
            "traceConfig": { "includedCategories": ["egui"] }
        }),
    )
    .await;
    if start.get("error").is_some() {
        fails.push(format!("Tracing.start stream: {start}"));
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let end = call(
        &mut w,
        &mut r,
        &mut next_id,
        &mut pending_events,
        "Tracing.end",
        json!({}),
    )
    .await;
    if end.get("error").is_some() {
        fails.push(format!("Tracing.end stream: {end}"));
    }
    let complete = wait_ev(
        &mut r,
        &mut w,
        &mut pending_events,
        "Tracing.tracingComplete",
    )
    .await;
    match complete["params"]["stream"].as_str() {
        Some(stream) if !stream.is_empty() => {
            let body = call(
                &mut w,
                &mut r,
                &mut next_id,
                &mut pending_events,
                "IO.read",
                json!({ "handle": stream }),
            )
            .await;
            if body.get("error").is_some() {
                fails.push(format!("IO.read: {body}"));
            } else if body["result"]["data"].as_str().is_none() {
                fails.push(format!("IO.read missing data: {body}"));
            } else {
                eprintln!("ReturnAsStream: IO.read ok, eof={}", body["result"]["eof"]);
            }
            let _ = call(
                &mut w,
                &mut r,
                &mut next_id,
                &mut pending_events,
                "IO.close",
                json!({ "handle": stream }),
            )
            .await;
        }
        _ => fails.push(format!("ReturnAsStream missing stream: {complete}")),
    }

    if fails.is_empty() {
        eprintln!("CHROME_PERF_OK");
        std::process::exit(0);
    }
    eprintln!("CHROME_PERF_FAIL");
    for f in fails {
        eprintln!("  - {f}");
    }
    std::process::exit(1);
}

fn http_get(url: &str) -> String {
    let url = url.trim_start_matches("http://");
    let (hostport, path) = url.split_once('/').unwrap_or((url, ""));
    let path = format!("/{path}");
    let (host, port) = hostport.split_once(':').unwrap_or((hostport, "80"));
    use std::io::{Read, Write};
    use std::net::TcpStream;
    let mut s = TcpStream::connect(format!("{host}:{port}")).expect("connect");
    s.write_all(
        format!("GET {path} HTTP/1.1\r\nHost: {hostport}\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .unwrap();
    let mut buf = String::new();
    s.read_to_string(&mut buf).unwrap();
    buf
}
