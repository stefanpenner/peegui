//! HTTP discovery + CDP WebSocket server.
//!
//! Binds a single TCP port (Chrome-style remote debugging port).
//! Unsolicited Network/Tracing events are pushed via [`crate::bus::EventBus`].

use crate::bus::EventBus;
use crate::cdp::{self, DispatchOutcome, Hub, Session};
use crate::discovery::{self, TARGET_ID};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use std::convert::Infallible;
use std::net::SocketAddr;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;

/// Handle to a running inspector server.
pub struct ServerHandle {
    pub addr: SocketAddr,
    shutdown: watch::Sender<bool>,
    join: tokio::task::JoinHandle<()>,
}

impl ServerHandle {
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub async fn shutdown(self) {
        let _ = self.shutdown.send(true);
        let _ = self.join.await;
    }
}

/// Start with session only (creates a private bus for Network/Tracing fan-out).
pub async fn start(bind: SocketAddr, session: Session) -> std::io::Result<ServerHandle> {
    start_with_bus(bind, session, EventBus::new(512)).await
}

/// Start with a shared event bus (preferred for full Chrome inspector).
pub async fn start_hub(bind: SocketAddr, hub: Hub) -> std::io::Result<ServerHandle> {
    start_with_bus(bind, hub.session, hub.bus).await
}

pub async fn start_with_bus(
    bind: SocketAddr,
    session: Session,
    bus: EventBus,
) -> std::io::Result<ServerHandle> {
    let listener = TcpListener::bind(bind).await?;
    let addr = listener.local_addr()?;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let join = tokio::spawn(accept_loop(listener, session, bus, shutdown_rx, addr));

    Ok(ServerHandle {
        addr,
        shutdown: shutdown_tx,
        join,
    })
}

async fn accept_loop(
    listener: TcpListener,
    session: Session,
    bus: EventBus,
    mut shutdown: watch::Receiver<bool>,
    addr: SocketAddr,
) {
    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    break;
                }
            }
            accept = listener.accept() => {
                match accept {
                    Ok((stream, _peer)) => {
                        let session = session.clone();
                        let bus = bus.clone();
                        let host = host_for(addr);
                        let port = addr.port();
                        tokio::spawn(async move {
                            if let Err(e) = handle_connection(stream, session, bus, host, port).await {
                                log::debug!("connection error: {e}");
                            }
                        });
                    }
                    Err(e) => {
                        log::warn!("accept error: {e}");
                        break;
                    }
                }
            }
        }
    }
}

fn host_for(addr: SocketAddr) -> String {
    match addr.ip() {
        std::net::IpAddr::V4(v4) if v4.is_unspecified() => "127.0.0.1".into(),
        std::net::IpAddr::V6(v6) if v6.is_unspecified() => "127.0.0.1".into(),
        other => other.to_string(),
    }
}

async fn handle_connection(
    stream: tokio::net::TcpStream,
    session: Session,
    bus: EventBus,
    host: String,
    port: u16,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let io = TokioIo::new(stream);
    hyper::server::conn::http1::Builder::new()
        .serve_connection(
            io,
            service_fn(move |req| {
                let session = session.clone();
                let bus = bus.clone();
                let host = host.clone();
                async move { Ok::<_, Infallible>(route(req, session, bus, &host, port).await) }
            }),
        )
        .with_upgrades()
        .await?;
    Ok(())
}

async fn route(
    mut req: Request<Incoming>,
    session: Session,
    bus: EventBus,
    host: &str,
    port: u16,
) -> Response<Full<Bytes>> {
    let path = req.uri().path().to_string();
    let method = req.method().clone();

    if is_devtools_ws_path(&path) && is_upgrade_request(&req) {
        let key = req
            .headers()
            .get(hyper::header::SEC_WEBSOCKET_KEY)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let session2 = session.clone();
        let bus2 = bus.clone();
        tokio::spawn(async move {
            match hyper::upgrade::on(&mut req).await {
                Ok(upgraded) => {
                    if let Err(e) = run_cdp_ws(upgraded, session2, bus2).await {
                        log::debug!("cdp ws: {e}");
                    }
                }
                Err(e) => log::debug!("upgrade: {e}"),
            }
        });
        return ws_switch_response(&key);
    }

    match (method, path.as_str()) {
        (Method::GET, "/") | (Method::GET, "/json") | (Method::GET, "/json/list") => {
            json_response(discovery::json_list(host, port, &session))
        }
        (Method::GET, "/json/version") => json_response(discovery::json_version(host, port)),
        (Method::GET, p) if p.starts_with("/json/activate/") => {
            let id = p.trim_start_matches("/json/activate/");
            match discovery::json_activate(id) {
                Ok(msg) => text_response(StatusCode::OK, msg),
                Err(msg) => text_response(StatusCode::NOT_FOUND, msg),
            }
        }
        (Method::GET, p) if p.starts_with("/json/new") => {
            json_response(discovery::json_list(host, port, &session))
        }
        (Method::GET, "/json/protocol") => json_response(serde_json::json!({ "domains": [] })),
        _ => text_response(StatusCode::NOT_FOUND, "not found"),
    }
}

fn is_devtools_ws_path(path: &str) -> bool {
    path.starts_with("/devtools/") || path.contains(TARGET_ID)
}

fn is_upgrade_request(req: &Request<Incoming>) -> bool {
    req.headers()
        .get(hyper::header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.eq_ignore_ascii_case("websocket"))
        .unwrap_or(false)
}

fn ws_switch_response(key: &str) -> Response<Full<Bytes>> {
    use hyper::header::{HeaderValue, CONNECTION, SEC_WEBSOCKET_ACCEPT, UPGRADE};

    let accept = tungstenite_accept(key);
    let mut res = Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .body(Full::new(Bytes::new()))
        .unwrap();
    let h = res.headers_mut();
    h.insert(UPGRADE, HeaderValue::from_static("websocket"));
    h.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
    h.insert(
        SEC_WEBSOCKET_ACCEPT,
        HeaderValue::from_str(&accept).unwrap_or_else(|_| HeaderValue::from_static("")),
    );
    res
}

fn tungstenite_accept(key: &str) -> String {
    const MAGIC: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    let mut sha = Sha1::new();
    sha.update(key.as_bytes());
    sha.update(MAGIC.as_bytes());
    base64_encode(&sha.finish())
}

async fn run_cdp_ws(
    upgraded: hyper::upgrade::Upgraded,
    session: Session,
    bus: EventBus,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let io = TokioIo::new(upgraded);
    let ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
        io,
        tokio_tungstenite::tungstenite::protocol::Role::Server,
        None,
    )
    .await;

    let (mut write, mut read) = ws.split();
    let mut ev_rx = bus.subscribe();

    loop {
        tokio::select! {
            msg = read.next() => {
                let Some(msg) = msg else { break; };
                let msg = msg?;
                match msg {
                    Message::Text(text) => {
                        for out in handle_text(&session, &bus, &text) {
                            if let Some(resp) = out.response {
                                let payload = serde_json::to_string(&resp.to_json())?;
                                write.send(Message::Text(payload.into())).await?;
                            }
                            for ev in out.events {
                                let payload = serde_json::json!({
                                    "method": ev.method,
                                    "params": ev.params,
                                });
                                write
                                    .send(Message::Text(serde_json::to_string(&payload)?.into()))
                                    .await?;
                            }
                        }
                    }
                    Message::Ping(p) => write.send(Message::Pong(p)).await?,
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            ev = ev_rx.recv() => {
                match ev {
                    Ok(ev) => {
                        let payload = serde_json::json!({
                            "method": ev.method,
                            "params": ev.params,
                        });
                        write
                            .send(Message::Text(serde_json::to_string(&payload)?.into()))
                            .await?;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
    Ok(())
}

fn handle_text(session: &Session, bus: &EventBus, text: &str) -> Vec<DispatchOutcome> {
    match serde_json::from_str::<cdp::CdpRequest>(text) {
        Ok(req) => vec![cdp::dispatch_with_bus(session, Some(bus), req)],
        Err(e) => {
            log::debug!("bad cdp json: {e}");
            vec![DispatchOutcome {
                response: Some(cdp::CdpResponse::err(
                    serde_json::Value::Null,
                    -32700,
                    format!("parse error: {e}"),
                )),
                events: vec![],
            }]
        }
    }
}

fn json_response(value: serde_json::Value) -> Response<Full<Bytes>> {
    let body = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    Response::builder()
        .status(StatusCode::OK)
        .header(hyper::header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header(hyper::header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(Full::new(Bytes::from(body)))
        .unwrap()
}

fn text_response(status: StatusCode, body: impl Into<String>) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header(hyper::header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Full::new(Bytes::from(body.into())))
        .unwrap()
}

// ── minimal SHA-1 + base64 for Sec-WebSocket-Accept ─────────────────────────

struct Sha1 {
    state: [u32; 5],
    buf: [u8; 64],
    buf_len: usize,
    bit_len: u64,
}

impl Sha1 {
    fn new() -> Self {
        Self {
            state: [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0],
            buf: [0; 64],
            buf_len: 0,
            bit_len: 0,
        }
    }

    fn update(&mut self, data: &[u8]) {
        for &b in data {
            self.buf[self.buf_len] = b;
            self.buf_len += 1;
            if self.buf_len == 64 {
                self.transform();
                self.bit_len += 512;
                self.buf_len = 0;
            }
        }
    }

    fn finish(mut self) -> [u8; 20] {
        let bit_len = self.bit_len + (self.buf_len as u64) * 8;
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            while self.buf_len < 64 {
                self.buf[self.buf_len] = 0;
                self.buf_len += 1;
            }
            self.transform();
            self.buf_len = 0;
        }
        while self.buf_len < 56 {
            self.buf[self.buf_len] = 0;
            self.buf_len += 1;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        self.transform();
        let mut out = [0u8; 20];
        for (i, s) in self.state.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&s.to_be_bytes());
        }
        out
    }

    fn transform(&mut self) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                self.buf[i * 4],
                self.buf[i * 4 + 1],
                self.buf[i * 4 + 2],
                self.buf[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let mut a = self.state[0];
        let mut b = self.state[1];
        let mut c = self.state[2];
        let mut d = self.state[3];
        let mut e = self.state[4];
        for i in 0..80 {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(w[i]);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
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
mod sha_tests {
    use super::*;

    #[test]
    fn websocket_accept_key_matches_rfc_example() {
        let accept = tungstenite_accept("dGhlIHNhbXBsZSBub25jZQ==");
        assert_eq!(accept, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }
}
