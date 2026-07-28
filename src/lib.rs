//! # peegui
//!
//! Chrome DevTools Protocol bridge for live [egui](https://github.com/emilk/egui) apps.
//!
//! ## Domains
//!
//! - **DOM / CSS / Overlay** — Elements tree, styles, highlight
//! - **Network** — instrumented HTTP via [`network::NetworkTap`]
//! - **Tracing** — frame scopes via [`trace::TraceState`] → Performance / Perfetto
//! - **Layout** (feature `layout`) — flex/grid via **taffy**
//!
//! ## Quick start
//!
//! ```rust,no_run
//! # #[cfg(feature = "server")]
//! # async fn demo() -> std::io::Result<()> {
//! use peegui::{cdp, server, snapshot::{Rect, Snapshot, WidgetNode}};
//! let snap = Snapshot::empty("Demo");
//! let hub = cdp::Hub::new(snap);
//! let handle = server::start_hub("127.0.0.1:0".parse().unwrap(), hub).await?;
//! println!("http://{}/json/list", handle.addr());
//! # Ok(())
//! # }
//! ```

#![forbid(unsafe_code)]

pub mod bus;
pub mod cdp;
pub mod discovery;
pub mod dom_diff;
pub mod io_stream;
pub mod memory;
pub mod network;
pub mod project;
pub mod snapshot;
pub mod trace;
pub mod visuals;

#[cfg(feature = "layout")]
pub mod taffy_layout;

#[cfg(feature = "server")]
pub mod server;

#[cfg(feature = "plugin")]
pub mod plugin;

pub use bus::EventBus;
pub use cdp::{dispatch, dispatch_with_bus, new_session, CdpRequest, CdpResponse, Hub, Session, SUPPORTED_METHODS};
pub use network::NetworkTap;
pub use project::{ComputedProp, computed_props, computed_style_cdp, matched_styles_cdp};
pub use snapshot::{HighlightState, InspectState, NodeId, Rect, Snapshot, WidgetNode};
pub use trace::{FrameReport, TraceState, TID_COUNTERS, TID_UI};
pub use visuals::{
    parse_css_color, parse_css_px, resolve_visuals, Edges, FontWeight, Position, ResolvedVisuals,
    Rgba,
};

#[cfg(feature = "layout")]
pub use taffy_layout::{
    layout_tree, LayoutNode, LAYOUT_CSS_PROPS, PAINT_CSS_PROPS,
};
