//! Chrome-style remote debugging discovery HTTP endpoints.
//!
//! Compatible with `chrome://inspect` and tools that GET `/json/list`.

use crate::cdp::Session;
use serde_json::{json, Value};

/// Fixed target id for the single egui page target.
pub const TARGET_ID: &str = "egui-target";

/// Build the JSON array returned by `/json` and `/json/list`.
pub fn json_list(host: &str, port: u16, session: &Session) -> Value {
    let title = {
        let s = session.read();
        if s.snapshot.title.is_empty() {
            "egui app".into()
        } else {
            s.snapshot.title.clone()
        }
    };
    let ws = format!("ws://{host}:{port}/devtools/page/{TARGET_ID}");
    let devtools = format!(
        "devtools://devtools/bundled/inspector.html?ws={host}:{port}/devtools/page/{TARGET_ID}"
    );
    json!([{
        "description": "egui Chrome Inspector bridge",
        "devtoolsFrontendUrl": devtools,
        "id": TARGET_ID,
        "title": title,
        "type": "page",
        "url": "egui://app",
        "webSocketDebuggerUrl": ws,
        "faviconUrl": "",
    }])
}

/// `/json/version` payload.
pub fn json_version(host: &str, port: u16) -> Value {
    let ws = format!("ws://{host}:{port}/devtools/browser/{TARGET_ID}");
    json!({
        "Browser": "peegui/0.1.0",
        "Protocol-Version": "1.3",
        "User-Agent": "peegui",
        "V8-Version": "",
        "WebKit-Version": "",
        "webSocketDebuggerUrl": ws,
    })
}

/// `/json/activate/{id}` — always succeeds for our single target.
pub fn json_activate(id: &str) -> Result<String, String> {
    if id == TARGET_ID || id.is_empty() {
        Ok("Target activated".into())
    } else {
        Err(format!("No such target id: {id}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdp::new_session;
    use crate::snapshot::Snapshot;

    #[test]
    fn list_contains_websocket_url() {
        let session = new_session(Snapshot::empty("T"));
        let list = json_list("127.0.0.1", 9222, &session);
        let arr = list.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        let ws = arr[0]["webSocketDebuggerUrl"].as_str().unwrap();
        assert!(ws.starts_with("ws://127.0.0.1:9222/"));
        assert_eq!(arr[0]["type"], "page");
    }
}
