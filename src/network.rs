//! App HTTP → Chrome Network panel (CDP Network domain events).

use crate::bus::EventBus;
use crate::cdp::CdpEvent;
use crate::snapshot::InspectState;
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// One finished or in-flight logical HTTP exchange.
#[derive(Debug, Clone)]
pub struct NetRecord {
    pub request_id: String,
    pub url: String,
    pub method: String,
    pub request_headers: HashMap<String, String>,
    pub status: Option<u16>,
    pub status_text: String,
    pub response_headers: HashMap<String, String>,
    pub mime_type: String,
    pub resource_type: String,
    pub mono_start: f64,
    pub mono_end: Option<f64>,
    pub wall_start: f64,
    pub encoded_len: u64,
    pub body: Option<Vec<u8>>,
    pub failed: Option<String>,
    pub finished: bool,
}

/// Network side of inspect state.
#[derive(Debug)]
pub struct NetworkState {
    pub enabled: bool,
    pub next_id: AtomicU64,
    pub log: VecDeque<NetRecord>,
    pub max_log: usize,
    pub max_body_bytes: usize,
    pub max_total_body: usize,
    total_body: usize,
    process_start: Instant,
}

impl Default for NetworkState {
    fn default() -> Self {
        Self {
            enabled: false,
            next_id: AtomicU64::new(1),
            log: VecDeque::new(),
            max_log: 500,
            max_body_bytes: 1_048_576,
            max_total_body: 10_485_760,
            total_body: 0,
            process_start: Instant::now(),
        }
    }
}

impl NetworkState {
    pub fn mono_now(&self) -> f64 {
        self.process_start.elapsed().as_secs_f64()
    }

    pub fn wall_now() -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0)
    }

    pub fn alloc_id(&self) -> String {
        self.next_id.fetch_add(1, Ordering::Relaxed).to_string()
    }

    fn push_log(&mut self, rec: NetRecord) {
        while self.log.len() >= self.max_log {
            if let Some(old) = self.log.pop_front() {
                if let Some(b) = &old.body {
                    self.total_body = self.total_body.saturating_sub(b.len());
                }
            }
        }
        self.log.push_back(rec);
    }

    pub fn find(&self, id: &str) -> Option<&NetRecord> {
        self.log.iter().rev().find(|r| r.request_id == id)
    }

    pub fn find_mut(&mut self, id: &str) -> Option<&mut NetRecord> {
        self.log.iter_mut().rev().find(|r| r.request_id == id)
    }
}

/// Host-facing tap: wrap HTTP calls and feed the Network panel.
#[derive(Clone)]
pub struct NetworkTap {
    state: Arc<RwLock<InspectState>>,
    bus: EventBus,
}

impl NetworkTap {
    pub fn new(state: Arc<RwLock<InspectState>>, bus: EventBus) -> Self {
        Self { state, bus }
    }

    /// Begin a request; returns request_id.
    pub fn begin(&self, method: &str, url: &str, headers: HashMap<String, String>) -> String {
        let mut s = self.state.write();
        let id = s.network.alloc_id();
        let mono = s.network.mono_now();
        let wall = NetworkState::wall_now();
        let resource_type = guess_type(url, None);
        let rec = NetRecord {
            request_id: id.clone(),
            url: url.into(),
            method: method.into(),
            request_headers: headers.clone(),
            status: None,
            status_text: String::new(),
            response_headers: HashMap::new(),
            mime_type: String::new(),
            resource_type: resource_type.clone(),
            mono_start: mono,
            mono_end: None,
            wall_start: wall,
            encoded_len: 0,
            body: None,
            failed: None,
            finished: false,
        };
        let ev = event_request_will_be_sent(&rec);
        s.network.push_log(rec);
        let enabled = s.network.enabled;
        drop(s);
        if enabled {
            self.bus.emit(ev);
        }
        id
    }

    pub fn headers_received(
        &self,
        id: &str,
        status: u16,
        status_text: &str,
        headers: HashMap<String, String>,
        mime: &str,
    ) {
        let mut s = self.state.write();
        let mono = s.network.mono_now();
        let Some(rec) = s.network.find_mut(id) else {
            return;
        };
        rec.status = Some(status);
        rec.status_text = status_text.into();
        rec.response_headers = headers;
        rec.mime_type = mime.into();
        rec.resource_type = guess_type(&rec.url, Some(mime));
        let ev = event_response_received(rec, mono);
        let enabled = s.network.enabled;
        drop(s);
        if enabled {
            self.bus.emit(ev);
        }
    }

    pub fn finish(&self, id: &str, body: Option<Vec<u8>>) {
        let mut s = self.state.write();
        let mono = s.network.mono_now();
        let max_body = s.network.max_body_bytes;
        let max_total = s.network.max_total_body;
        let mut encoded_len = 0u64;
        {
            let Some(rec) = s.network.find_mut(id) else {
                return;
            };
            rec.mono_end = Some(mono);
            rec.finished = true;
            if let Some(b) = &body {
                encoded_len = b.len() as u64;
                rec.encoded_len = encoded_len;
            }
        }
        if let Some(mut b) = body {
            if b.len() > max_body {
                b.truncate(max_body);
            }
            while s.network.total_body + b.len() > max_total {
                let mut dropped = false;
                for old in s.network.log.iter_mut() {
                    if let Some(ob) = old.body.take() {
                        s.network.total_body = s.network.total_body.saturating_sub(ob.len());
                        dropped = true;
                        break;
                    }
                }
                if !dropped {
                    break;
                }
            }
            s.network.total_body += b.len();
            if let Some(rec) = s.network.find_mut(id) {
                rec.body = Some(b);
            }
        }
        let enabled = s.network.enabled;
        drop(s);
        if enabled {
            self.bus.emit(CdpEvent {
                method: "Network.dataReceived".into(),
                params: json_obj(&[
                    ("requestId", json!(id)),
                    ("timestamp", json!(mono)),
                    ("dataLength", json!(encoded_len)),
                    ("encodedDataLength", json!(encoded_len)),
                ]),
            });
            self.bus.emit(CdpEvent {
                method: "Network.loadingFinished".into(),
                params: json_obj(&[
                    ("requestId", json!(id)),
                    ("timestamp", json!(mono)),
                    ("encodedDataLength", json!(encoded_len)),
                ]),
            });
        }
    }

    pub fn fail(&self, id: &str, err: &str) {
        let mut s = self.state.write();
        let mono = s.network.mono_now();
        let rtype;
        if let Some(rec) = s.network.find_mut(id) {
            rec.failed = Some(err.into());
            rec.finished = true;
            rec.mono_end = Some(mono);
            rtype = rec.resource_type.clone();
        } else {
            return;
        }
        let enabled = s.network.enabled;
        drop(s);
        if enabled {
            self.bus.emit(CdpEvent {
                method: "Network.loadingFailed".into(),
                params: json_obj(&[
                    ("requestId", json!(id)),
                    ("timestamp", json!(mono)),
                    ("type", json!(rtype)),
                    ("errorText", json!(err)),
                    ("canceled", json!(false)),
                ]),
            });
        }
    }

}

fn guess_type(url: &str, mime: Option<&str>) -> String {
    if let Some(m) = mime {
        if m.contains("image/") {
            return "Image".into();
        }
        if m.contains("json") {
            return "XHR".into();
        }
        if m.contains("css") {
            return "Stylesheet".into();
        }
        if m.contains("javascript") {
            return "Script".into();
        }
    }
    let u = url.to_ascii_lowercase();
    if u.ends_with(".png") || u.ends_with(".jpg") || u.ends_with(".jpeg") || u.ends_with(".gif") {
        return "Image".into();
    }
    "XHR".into()
}

fn json_obj(fields: &[(&str, Value)]) -> Value {
    let mut m = serde_json::Map::new();
    for (k, v) in fields {
        m.insert((*k).into(), v.clone());
    }
    Value::Object(m)
}

fn headers_to_json(h: &HashMap<String, String>) -> Value {
    let mut m = serde_json::Map::new();
    for (k, v) in h {
        m.insert(k.clone(), json!(v));
    }
    Value::Object(m)
}

fn event_request_will_be_sent(rec: &NetRecord) -> CdpEvent {
    CdpEvent {
        method: "Network.requestWillBeSent".into(),
        params: json!({
            "requestId": rec.request_id,
            "loaderId": "egui-loader",
            "documentURL": "egui://app",
            "request": {
                "url": rec.url,
                "method": rec.method,
                "headers": headers_to_json(&rec.request_headers),
                "initialPriority": "High",
                "referrerPolicy": "no-referrer",
            },
            "timestamp": rec.mono_start,
            "wallTime": rec.wall_start,
            "initiator": { "type": "other" },
            "type": rec.resource_type,
            "frameId": "egui-frame",
            "hasUserGesture": false,
            "redirectHasExtraInfo": false,
        }),
    }
}

fn event_response_received(rec: &NetRecord, mono: f64) -> CdpEvent {
    let status = rec.status.unwrap_or(0);
    CdpEvent {
        method: "Network.responseReceived".into(),
        params: json!({
            "requestId": rec.request_id,
            "loaderId": "egui-loader",
            "timestamp": mono,
            "type": rec.resource_type,
            "response": {
                "url": rec.url,
                "status": status,
                "statusText": rec.status_text,
                "headers": headers_to_json(&rec.response_headers),
                "mimeType": rec.mime_type,
                "connectionReused": false,
                "connectionId": 0,
                "fromDiskCache": false,
                "fromServiceWorker": false,
                "encodedDataLength": 0,
                "protocol": "http/1.1",
                "securityState": "unknown",
                "timing": {
                    "requestTime": rec.mono_start,
                    "proxyStart": -1, "proxyEnd": -1,
                    "dnsStart": -1, "dnsEnd": -1,
                    "connectStart": -1, "connectEnd": -1,
                    "sslStart": -1, "sslEnd": -1,
                    "workerStart": -1, "workerReady": -1,
                    "workerFetchStart": -1, "workerRespondWithSettled": -1,
                    "sendStart": 0, "sendEnd": 0,
                    "pushStart": 0, "pushEnd": 0,
                    "receiveHeadersStart": ((mono - rec.mono_start) * 1000.0).max(0.0),
                    "receiveHeadersEnd": ((mono - rec.mono_start) * 1000.0).max(0.0),
                }
            },
            "hasExtraInfo": false,
            "frameId": "egui-frame",
        }),
    }
}

/// Replay buffered network log as CDP events (for Network.enable).
pub fn replay_events(state: &NetworkState) -> Vec<CdpEvent> {
    let mut out = Vec::new();
    for rec in &state.log {
        out.push(event_request_will_be_sent(rec));
        if rec.status.is_some() {
            out.push(event_response_received(rec, rec.mono_end.unwrap_or(rec.mono_start)));
        }
        if let Some(err) = &rec.failed {
            out.push(CdpEvent {
                method: "Network.loadingFailed".into(),
                params: json!({
                    "requestId": rec.request_id,
                    "timestamp": rec.mono_end.unwrap_or(rec.mono_start),
                    "type": rec.resource_type,
                    "errorText": err,
                    "canceled": false,
                }),
            });
        } else if rec.finished {
            out.push(CdpEvent {
                method: "Network.loadingFinished".into(),
                params: json!({
                    "requestId": rec.request_id,
                    "timestamp": rec.mono_end.unwrap_or(rec.mono_start),
                    "encodedDataLength": rec.encoded_len,
                }),
            });
        }
    }
    out
}

/// CDP getResponseBody result.
pub fn response_body_json(state: &NetworkState, request_id: &str) -> Result<Value, String> {
    let rec = state
        .find(request_id)
        .ok_or_else(|| format!("No resource with given identifier: {request_id}"))?;
    let body = rec
        .body
        .as_ref()
        .ok_or_else(|| "No resource content".to_string())?;
    match std::str::from_utf8(body) {
        Ok(s) => Ok(json!({ "body": s, "base64Encoded": false })),
        Err(_) => Ok(json!({
            "body": base64_encode(body),
            "base64Encoded": true,
        })),
    }
}

fn base64_encode(data: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(T[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(T[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::{InspectState, Snapshot};

    #[test]
    fn tap_records_and_replays() {
        let state = Arc::new(RwLock::new(InspectState::new(Snapshot::empty("t"))));
        let bus = EventBus::default();
        let tap = NetworkTap::new(state.clone(), bus.clone());
        let id = tap.begin("GET", "http://example.com/api", HashMap::new());
        tap.headers_received(&id, 200, "OK", HashMap::new(), "application/json");
        tap.finish(&id, Some(b"{\"ok\":true}".to_vec()));
        let s = state.read();
        assert_eq!(s.network.log.len(), 1);
        let ev = replay_events(&s.network);
        assert!(ev.iter().any(|e| e.method == "Network.requestWillBeSent"));
        assert!(ev.iter().any(|e| e.method == "Network.loadingFinished"));
        let body = response_body_json(&s.network, &id).unwrap();
        assert_eq!(body["base64Encoded"], false);
    }
}
