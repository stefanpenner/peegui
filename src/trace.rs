//! Chrome Trace Event format + CDP Tracing domain support.
//!
//! ## Why we stay "generic"
//!
//! Chrome Performance's new engine has two modes (`Meta.traceIsGeneric`):
//!
//! - **Generic** (default): every complete event is visible on a thread track.
//! - **Chrome web**: only events with known styles (RunTask, ParseHTML, …)
//!   are drawn. Emitting `TracingStartedInBrowser` flips into this mode, and
//!   our `egui` / `layout` / `Frame` names become invisible → empty profile.
//!
//! So we intentionally do **not** emit browser-only markers. We emit
//! `process_name` / `thread_name` metadata + complete (`ph: X`) slices.

use crate::bus::EventBus;
use crate::cdp::CdpEvent;
use crate::io_stream::IoStreams;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

/// Minimum duration (µs) so zero-cost work still draws a bar.
pub const MIN_SLICE_US: u64 = 50;

/// Thread ids used in our synthetic chrome-trace.
pub const TID_UI: u32 = 1;
/// Counter samples (FPS, frame ms, widget count) — from real host timers / counts.
pub const TID_COUNTERS: u32 = 2;

/// One chrome-trace event (`ph: X` complete slices preferred).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceEvent {
    pub name: String,
    pub cat: String,
    pub ph: String,
    pub ts: u64,
    pub pid: u32,
    pub tid: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dur: Option<u64>,
    /// Instant scope: `t` thread / `p` process / `g` global.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub s: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Value>,
}

/// How finished traces are delivered to the CDP client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TransferMode {
    /// `Tracing.dataCollected` event batches (Chrome Performance default).
    #[default]
    ReportEvents,
    /// `tracingComplete.stream` + `IO.read`.
    ReturnAsStream,
}

impl TransferMode {
    pub fn parse(s: &str) -> Self {
        match s {
            "ReturnAsStream" => Self::ReturnAsStream,
            _ => Self::ReportEvents,
        }
    }
}

/// Performance / Tracing buffer.
#[derive(Debug)]
pub struct TraceState {
    pub recording: AtomicBool,
    process_start: Instant,
    events: Mutex<Vec<TraceEvent>>,
    max_events: usize,
    dropped: AtomicU64,
    transfer_mode: Mutex<TransferMode>,
    stream_format: Mutex<String>,
}

impl Default for TraceState {
    fn default() -> Self {
        Self {
            recording: AtomicBool::new(false),
            process_start: Instant::now(),
            events: Mutex::new(Vec::with_capacity(4096)),
            max_events: 50_000,
            dropped: AtomicU64::new(0),
            transfer_mode: Mutex::new(TransferMode::ReportEvents),
            stream_format: Mutex::new("json".into()),
        }
    }
}

/// Result of ending a tracing session.
#[derive(Debug)]
pub struct TraceComplete {
    pub events: Vec<TraceEvent>,
    pub data_loss: bool,
    pub transfer_mode: TransferMode,
    pub stream_format: String,
    /// Present when `transfer_mode == ReturnAsStream`.
    pub stream_handle: Option<String>,
}

/// Host measurements for one displayed frame (real CPU scopes only).
#[derive(Debug, Clone)]
pub struct FrameReport {
    pub t0: u64,
    pub t_layout0: u64,
    pub t_layout1: u64,
    pub t_paint0: u64,
    pub t_paint1: u64,
    pub t_snapshot0: u64,
    pub t_snapshot1: u64,
    /// Optional interact/hit-test window (0 = skip).
    pub t_interact0: u64,
    pub t_interact1: u64,
    pub t1: u64,
    /// egui `unstable_dt` (seconds) — wall frame interval.
    pub dt_s: f32,
    pub widgets: usize,
    pub network_log: Option<usize>,
    pub args: Option<Value>,
}

impl TraceState {
    pub fn now_us(&self) -> u64 {
        self.process_start.elapsed().as_micros() as u64
    }

    pub fn is_recording(&self) -> bool {
        self.recording.load(Ordering::Relaxed)
    }

    pub fn transfer_mode(&self) -> TransferMode {
        *self.transfer_mode.lock()
    }

    /// Start recording. `transfer_mode` / `stream_format` come from CDP params.
    pub fn start(&self, transfer_mode: TransferMode, stream_format: &str) {
        self.events.lock().clear();
        self.dropped.store(0, Ordering::Relaxed);
        *self.transfer_mode.lock() = transfer_mode;
        *self.stream_format.lock() = if stream_format.is_empty() {
            "json".into()
        } else {
            stream_format.into()
        };
        self.recording.store(true, Ordering::Relaxed);

        // Metadata only — do NOT emit TracingStartedInBrowser (keeps generic mode).
        self.push_raw(TraceEvent {
            name: "process_name".into(),
            cat: "__metadata".into(),
            ph: "M".into(),
            ts: 0,
            pid: 1,
            tid: 0,
            dur: None,
            s: None,
            args: Some(json!({"name": "egui"})),
        });
        self.push_raw(TraceEvent {
            name: "thread_name".into(),
            cat: "__metadata".into(),
            ph: "M".into(),
            ts: 0,
            pid: 1,
            tid: TID_UI,
            dur: None,
            s: None,
            args: Some(json!({"name": "ui-main"})),
        });
        self.push_raw(TraceEvent {
            name: "thread_name".into(),
            cat: "__metadata".into(),
            ph: "M".into(),
            ts: 0,
            pid: 1,
            tid: TID_COUNTERS,
            dur: None,
            s: None,
            args: Some(json!({"name": "counters"})),
        });
        // Seed a tiny slice so an empty record still has visible content.
        let t0 = self.now_us().max(1);
        self.push_raw(TraceEvent {
            name: "Tracing.active".into(),
            cat: "egui".into(),
            ph: "X".into(),
            ts: t0,
            pid: 1,
            tid: TID_UI,
            dur: Some(MIN_SLICE_US),
            s: None,
            args: Some(json!({
                "source": "peegui",
                "note": "host CPU scopes + measured counters only"
            })),
        });
    }

    /// Stop and package for CDP delivery. For `ReturnAsStream`, stores body in `io`.
    pub fn stop(&self, io: &IoStreams) -> TraceComplete {
        self.recording.store(false, Ordering::Relaxed);
        let data_loss = self.dropped.load(Ordering::Relaxed) > 0;
        let events = std::mem::take(&mut *self.events.lock());
        let transfer_mode = *self.transfer_mode.lock();
        let stream_format = self.stream_format.lock().clone();

        let stream_handle = if transfer_mode == TransferMode::ReturnAsStream {
            let body = Self::stream_body(&events, &stream_format);
            Some(io.put(body))
        } else {
            None
        };

        TraceComplete {
            events,
            data_loss,
            transfer_mode,
            stream_format,
            stream_handle,
        }
    }

    /// JSON body Chrome expects when streamFormat=json (event array).
    pub fn stream_body(events: &[TraceEvent], format: &str) -> Vec<u8> {
        let _ = format;
        let values: Vec<Value> = events
            .iter()
            .filter_map(|e| serde_json::to_value(e).ok())
            .collect();
        serde_json::to_vec(&values).unwrap_or_else(|_| b"[]".to_vec())
    }

    fn push_raw(&self, ev: TraceEvent) {
        let mut g = self.events.lock();
        if g.len() >= self.max_events {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        g.push(ev);
    }

    /// Complete slice on UI thread (`ph: X`). Duration floored to [`MIN_SLICE_US`].
    pub fn complete(&self, name: &str, cat: &str, start_us: u64, end_us: u64, args: Option<Value>) {
        self.complete_on(TID_UI, name, cat, start_us, end_us, args);
    }

    /// Complete slice on an explicit thread id.
    pub fn complete_on(
        &self,
        tid: u32,
        name: &str,
        cat: &str,
        start_us: u64,
        end_us: u64,
        args: Option<Value>,
    ) {
        if !self.is_recording() {
            return;
        }
        let dur = end_us.saturating_sub(start_us).max(MIN_SLICE_US);
        self.push_raw(TraceEvent {
            name: name.into(),
            cat: cat.into(),
            ph: "X".into(),
            ts: start_us,
            pid: 1,
            tid,
            dur: Some(dur),
            s: None,
            args,
        });
    }

    /// Instant marker (`ph: I`) on the UI thread.
    pub fn instant(&self, name: &str, cat: &str, args: Option<Value>) {
        if !self.is_recording() {
            return;
        }
        self.push_raw(TraceEvent {
            name: name.into(),
            cat: cat.into(),
            ph: "I".into(),
            ts: self.now_us(),
            pid: 1,
            tid: TID_UI,
            dur: None,
            s: Some("t".into()),
            args,
        });
    }

    /// Counter sample (`ph: C`) — shows as a chart in Performance / Perfetto.
    pub fn counter(&self, name: &str, value: f64) {
        if !self.is_recording() {
            return;
        }
        self.push_raw(TraceEvent {
            name: name.into(),
            cat: "egui,counters".into(),
            ph: "C".into(),
            ts: self.now_us(),
            pid: 1,
            tid: TID_COUNTERS,
            dur: None,
            s: None,
            args: Some(json!({ "value": value })),
        });
    }

    /// One UI frame as nested slices (parent RunTask + children).
    ///
    /// Nesting is pure timestamp containment — child intervals must lie inside parent.
    pub fn frame(
        &self,
        frame_start: u64,
        frame_end: u64,
        children: &[(&str, u64, u64)],
        args: Option<Value>,
    ) {
        if !self.is_recording() {
            return;
        }
        let frame_end = frame_end.max(frame_start + MIN_SLICE_US * 3);
        self.complete(
            "RunTask",
            "disabled-by-default-devtools.timeline",
            frame_start,
            frame_end,
            args.or_else(|| Some(json!({"frame": true}))),
        );
        for (name, a, b) in children {
            let a = (*a).max(frame_start);
            let b = (*b).min(frame_end).max(a + 1);
            self.complete(name, "egui", a, b, None);
        }
    }

    /// Per-frame accounting: **only measured host scopes + counters**.
    ///
    /// Emits:
    /// - UI: `RunTask` → layout / paint / cdp.snapshot / interact (wall-clock)
    /// - Counters: fps, frame_ms, cpu_ms, widgets (from `dt_s` + counts)
    ///
    /// No GPU / compositor / present tracks — we do not have real GPU timers.
    pub fn frame_report(&self, r: &FrameReport) {
        if !self.is_recording() {
            return;
        }
        let t0 = r.t0;
        let t1 = r.t1.max(t0 + MIN_SLICE_US * 4);
        let cpu_us = t1.saturating_sub(t0);

        let mut args = r.args.clone().unwrap_or_else(|| json!({}));
        if let Some(obj) = args.as_object_mut() {
            obj.insert("cpu_us".into(), json!(cpu_us));
            obj.insert("dt_ms".into(), json!(r.dt_s * 1000.0));
            obj.insert("widgets".into(), json!(r.widgets));
        }

        self.complete(
            "RunTask",
            "disabled-by-default-devtools.timeline",
            t0,
            t1,
            Some(args),
        );

        let clamp = |a: u64, b: u64| {
            let a = a.clamp(t0, t1);
            let b = b.clamp(a + 1, t1.max(a + 1));
            (a, b)
        };
        let (a, b) = clamp(r.t_layout0, r.t_layout1);
        self.complete("layout", "egui,cpu", a, b, None);
        let (a, b) = clamp(r.t_paint0, r.t_paint1);
        self.complete("paint (cpu draw lists)", "egui,cpu", a, b, None);
        let (a, b) = clamp(r.t_snapshot0, r.t_snapshot1);
        self.complete("cdp.snapshot", "egui,cdp", a, b, None);
        if r.t_interact0 > 0 {
            let (a, b) = clamp(r.t_interact0, r.t_interact1);
            self.complete("input/interact", "egui,cpu", a, b, None);
        }

        // Measured counters only (dt from egui; cpu from our Instant scopes).
        let fps = if r.dt_s > 1e-6 { 1.0 / r.dt_s as f64 } else { 0.0 };
        self.counter("fps", fps.min(240.0));
        self.counter("frame_ms", (r.dt_s as f64) * 1000.0);
        self.counter("cpu_ms", cpu_us as f64 / 1000.0);
        self.counter("widgets", r.widgets as f64);
        if let Some(n) = r.network_log {
            self.counter("network_log", n as f64);
        }
    }

    /// Instant scope helper.
    pub fn scope<'a>(&'a self, name: &'a str, cat: &'a str) -> TraceScope<'a> {
        TraceScope {
            state: self,
            name,
            cat,
            start: self.now_us(),
            args: None,
        }
    }

    pub fn to_chrome_json(events: &[TraceEvent]) -> Value {
        json!({
            "traceEvents": events,
            "displayTimeUnit": "ms",
        })
    }

    /// True if events would flip DevTools out of generic mode (hides custom names).
    pub fn contains_chrome_web_marker(events: &[TraceEvent]) -> bool {
        events.iter().any(|e| {
            matches!(
                e.name.as_str(),
                "TracingStartedInBrowser"
                    | "TracingStartedInPage"
                    | "TracingSessionIdForWorker"
                    | "CpuProfile"
            )
        })
    }

    pub fn events_to_cdp_batches(events: &[TraceEvent], batch: usize) -> Vec<CdpEvent> {
        let mut out = Vec::new();
        for chunk in events.chunks(batch.max(1)) {
            let values: Vec<Value> = chunk
                .iter()
                .filter_map(|e| serde_json::to_value(e).ok())
                .collect();
            out.push(CdpEvent {
                method: "Tracing.dataCollected".into(),
                params: json!({ "value": values }),
            });
        }
        out
    }

    /// Build the unsolicited CDP events for a completed trace.
    pub fn complete_events(complete: &TraceComplete) -> Vec<CdpEvent> {
        match complete.transfer_mode {
            TransferMode::ReportEvents => {
                let mut out = Self::events_to_cdp_batches(&complete.events, 256);
                out.push(CdpEvent {
                    method: "Tracing.tracingComplete".into(),
                    params: json!({ "dataLossOccurred": complete.data_loss }),
                });
                out
            }
            TransferMode::ReturnAsStream => {
                let handle = complete
                    .stream_handle
                    .clone()
                    .unwrap_or_else(|| "egui-stream-missing".into());
                vec![CdpEvent {
                    method: "Tracing.tracingComplete".into(),
                    params: json!({
                        "dataLossOccurred": complete.data_loss,
                        "stream": handle,
                        "traceFormat": complete.stream_format,
                        "streamCompression": "none",
                    }),
                }]
            }
        }
    }
}

pub struct TraceScope<'a> {
    state: &'a TraceState,
    name: &'a str,
    cat: &'a str,
    start: u64,
    args: Option<Value>,
}

impl<'a> TraceScope<'a> {
    pub fn args(mut self, args: Value) -> Self {
        self.args = Some(args);
        self
    }
}

impl Drop for TraceScope<'_> {
    fn drop(&mut self) {
        let end = self.state.now_us();
        self.state
            .complete(self.name, self.cat, self.start, end, self.args.take());
    }
}

/// Emit tracing complete sequence on the bus.
pub fn emit_tracing_complete(bus: &EventBus, complete: &TraceComplete) {
    bus.emit_many(TraceState::complete_events(complete));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io_stream::IoStreams;

    #[test]
    fn scope_records_complete_event() {
        let t = TraceState::default();
        t.start(TransferMode::ReportEvents, "json");
        {
            let _g = t.scope("ui", "egui");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let io = IoStreams::default();
        let c = t.stop(&io);
        assert!(!c.data_loss);
        assert!(c.stream_handle.is_none());
        assert!(c.events.iter().any(|e| e.name == "ui" && e.ph == "X"));
        let j = TraceState::to_chrome_json(&c.events);
        assert!(j["traceEvents"].as_array().unwrap().len() >= 2);
    }

    #[test]
    fn start_stays_generic_no_chrome_web_markers() {
        let t = TraceState::default();
        t.start(TransferMode::ReportEvents, "json");
        t.complete("layout", "egui", 100, 200, None);
        let io = IoStreams::default();
        let c = t.stop(&io);
        assert!(
            !TraceState::contains_chrome_web_marker(&c.events),
            "TracingStartedInBrowser flips DevTools out of generic mode and hides custom events"
        );
        // Has drawable complete slices
        assert!(c.events.iter().any(|e| e.ph == "X" && e.dur.unwrap_or(0) > 0));
    }

    #[test]
    fn complete_enforces_min_duration() {
        let t = TraceState::default();
        t.start(TransferMode::ReportEvents, "json");
        t.complete("instant", "egui", 1000, 1000, None); // zero real work
        let io = IoStreams::default();
        let c = t.stop(&io);
        let e = c.events.iter().find(|e| e.name == "instant").unwrap();
        assert!(e.dur.unwrap() >= MIN_SLICE_US);
    }

    #[test]
    fn frame_nests_children_inside_runtask() {
        let t = TraceState::default();
        t.start(TransferMode::ReportEvents, "json");
        t.frame(10_000, 20_000, &[("layout", 11_000, 13_000), ("paint", 13_000, 18_000)], None);
        let io = IoStreams::default();
        let c = t.stop(&io);
        let run = c.events.iter().find(|e| e.name == "RunTask").unwrap();
        let layout = c.events.iter().find(|e| e.name == "layout").unwrap();
        assert!(layout.ts >= run.ts);
        assert!(layout.ts + layout.dur.unwrap() <= run.ts + run.dur.unwrap());
    }

    #[test]
    fn frame_report_emits_real_cpu_scopes_and_counters_only() {
        let t = TraceState::default();
        t.start(TransferMode::ReportEvents, "json");
        t.frame_report(&FrameReport {
            t0: 1_000,
            t_layout0: 1_100,
            t_layout1: 2_000,
            t_paint0: 2_000,
            t_paint1: 5_000,
            t_snapshot0: 5_000,
            t_snapshot1: 5_500,
            t_interact0: 0,
            t_interact1: 0,
            t1: 6_000,
            dt_s: 1.0 / 60.0,
            widgets: 12,
            network_log: Some(2),
            args: Some(json!({"selected": 1})),
        });
        let io = IoStreams::default();
        let c = t.stop(&io);
        assert!(c.events.iter().any(|e| e.name == "layout" && e.tid == TID_UI));
        assert!(c.events.iter().any(|e| e.name == "paint (cpu draw lists)"));
        assert!(c.events.iter().any(|e| e.ph == "C" && e.name == "fps"));
        assert!(c.events.iter().any(|e| e.ph == "C" && e.name == "widgets"));
        assert!(
            !c.events.iter().any(|e| e.name.to_ascii_lowercase().contains("gpu")),
            "no fake GPU tracks: {:?}",
            c.events.iter().map(|e| &e.name).collect::<Vec<_>>()
        );
        assert!(!TraceState::contains_chrome_web_marker(&c.events));
    }

    #[test]
    fn return_as_stream_puts_handle_and_readable_json() {
        let t = TraceState::default();
        t.start(TransferMode::ReturnAsStream, "json");
        let t0 = t.now_us();
        t.complete("Frame", "egui", t0, t0 + 1500, None);
        let io = IoStreams::default();
        let c = t.stop(&io);
        assert_eq!(c.transfer_mode, TransferMode::ReturnAsStream);
        let handle = c.stream_handle.clone().expect("stream handle");
        let events = TraceState::complete_events(&c);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].method, "Tracing.tracingComplete");
        assert_eq!(events[0].params["stream"], handle);

        let body = io.read_json(&handle, None).unwrap();
        assert_eq!(body["eof"], true);
        let data = body["data"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(data).unwrap();
        assert!(
            parsed
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["name"] == "Frame")
        );
    }
}
