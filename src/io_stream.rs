//! CDP IO domain — stream handles for Tracing.ReturnAsStream.

use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

/// In-memory readable stream for CDP `IO.read`.
#[derive(Debug, Clone)]
pub struct IoStream {
    pub handle: String,
    pub data: Vec<u8>,
    pub offset: usize,
}

/// Session-owned stream table.
#[derive(Debug, Default)]
pub struct IoStreams {
    next: AtomicU64,
    streams: Mutex<HashMap<String, IoStream>>,
}

impl IoStreams {
    pub fn put(&self, data: Vec<u8>) -> String {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let handle = format!("egui-stream-{id}");
        self.streams.lock().insert(
            handle.clone(),
            IoStream {
                handle: handle.clone(),
                data,
                offset: 0,
            },
        );
        handle
    }

    pub fn close(&self, handle: &str) -> bool {
        self.streams.lock().remove(handle).is_some()
    }

    /// Read up to `size` bytes (default 1 MiB). Returns (base64, data, eof).
    pub fn read(&self, handle: &str, size: Option<usize>) -> Result<(bool, String, bool), String> {
        let mut g = self.streams.lock();
        let stream = g
            .get_mut(handle)
            .ok_or_else(|| format!("Invalid stream handle: {handle}"))?;
        let chunk = size.unwrap_or(1_048_576).max(1);
        let end = (stream.offset + chunk).min(stream.data.len());
        let slice = &stream.data[stream.offset..end];
        stream.offset = end;
        let eof = stream.offset >= stream.data.len();
        // Prefer plain text for JSON traces (Chrome accepts either).
        let is_text = slice.is_ascii();
        if is_text {
            Ok((
                false,
                String::from_utf8_lossy(slice).into_owned(),
                eof,
            ))
        } else {
            Ok((true, base64_encode(slice), eof))
        }
    }

    pub fn read_json(&self, handle: &str, size: Option<usize>) -> Result<Value, String> {
        let (b64, data, eof) = self.read(handle, size)?;
        Ok(json!({
            "base64Encoded": b64,
            "data": data,
            "eof": eof,
        }))
    }
}

fn base64_encode(data: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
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

    #[test]
    fn put_read_close_roundtrip() {
        let io = IoStreams::default();
        let h = io.put(b"{\"traceEvents\":[]}".to_vec());
        let (b64, data, eof) = io.read(&h, Some(4)).unwrap();
        assert!(!b64);
        assert_eq!(data, "{\"tr");
        assert!(!eof);
        let (_, data2, eof2) = io.read(&h, None).unwrap();
        assert!(data2.starts_with("aceEvents"));
        assert!(eof2);
        assert!(io.close(&h));
        assert!(io.read(&h, None).is_err());
    }
}
