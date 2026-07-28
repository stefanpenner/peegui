//! Headless fixture server for CDP attach tests and manual Chrome experiments.
//!
//! ```sh
//! cargo run -p peegui --example headless_harness --features server
//! # then: curl http://127.0.0.1:PORT/json/list
//! ```
//!
//! Env:
//! - `EGUI_CDP_PORT` — bind port (default `0` = ephemeral; printed on stdout)
//! - `EGUI_CDP_HOST` — bind host (default `127.0.0.1`)

use peegui::cdp::new_session;
use peegui::server;
use peegui::snapshot::{Rect, Snapshot, WidgetNode};
use std::net::SocketAddr;
use std::time::Duration;

fn fixture_snapshot() -> Snapshot {
    let root = WidgetNode::new(1, "Window", "peegui demo")
        .with_tag("html")
        .with_rect(Rect::new(0.0, 0.0, 800.0, 600.0))
        .with_children(vec![2]);
    let panel = WidgetNode::new(2, "Pane", "main")
        .with_parent(1)
        .with_tag("div")
        .with_rect(Rect::new(0.0, 0.0, 800.0, 600.0))
        .with_children(vec![3, 4, 5]);
    let title = WidgetNode::new(3, "StaticText", "Hello egui CDP")
        .with_parent(2)
        .with_rect(Rect::new(24.0, 24.0, 200.0, 24.0));
    let save = WidgetNode::new(4, "button", "Save")
        .with_parent(2)
        .with_rect(Rect::new(24.0, 64.0, 96.0, 32.0))
        .with_attr("data-test", "save")
        .with_style_source("theme.blend")
        .with_style("background-color", "rgb(30, 30, 30)")
        .with_style("color", "rgb(242, 244, 248)")
        .with_style("border-radius", "6px")
        .with_style("font-size", "13px");
    let cancel = WidgetNode::new(5, "button", "Cancel")
        .with_parent(2)
        .with_rect(Rect::new(136.0, 64.0, 96.0, 32.0))
        .with_style_source("theme.blend")
        .with_style("background-color", "rgb(38, 38, 38)")
        .with_style("color", "rgb(190, 191, 192)")
        .with_style("border-radius", "6px");
    Snapshot::from_nodes(
        1,
        vec![root, panel, title, save, cancel],
        Rect::new(0.0, 0.0, 800.0, 600.0),
        "peegui demo",
    )
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let host = std::env::var("EGUI_CDP_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port: u16 = std::env::var("EGUI_CDP_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(0);
    let bind: SocketAddr = format!("{host}:{port}")
        .parse()
        .expect("EGUI_CDP_HOST:PORT");

    let session = new_session(fixture_snapshot());
    let handle = server::start(bind, session).await?;
    let addr = handle.addr();

    println!("peegui headless harness");
    println!("discovery: http://{addr}/json/list");
    println!("version:   http://{addr}/json/version");
    println!("websocket: ws://{addr}/devtools/page/egui-target");
    println!(
        "Chrome:    chrome://inspect → configure {}:{}",
        host,
        addr.port()
    );
    println!("(running until killed)");

    // Stay alive.
    loop {
        tokio::time::sleep(Duration::from_secs(3600)).await;
    }
}
