# peegui

**Peek into live [egui](https://github.com/emilk/egui) with Chrome DevTools.**

Layout with **taffy**.  
Paint from CSS.  
Inspect with the tools you already know.

---

## Why

egui is immediate-mode.  
Chrome DevTools expects a document.

**peegui** bridges them.

You get:

- **Elements** — widget tree + highlight  
- **Styles** — live flex, gap, padding, colors  
- **Network** — instrumented HTTP  
- **Performance** — real host CPU scopes  
- **Memory** — host-accounted heap snapshot  

No browser. No JS VM.  
A CDP server your native app owns.

---

## Pitch in one line

```
egui + taffy + Chrome Inspector  →  peegui
```

---

## Screenshots

Real images from this repo’s code paths  
(**not** AI mockups):

### Demo UI (taffy + paint)

Produced by `examples/export_docs_images.rs`  
using the same `layout_tree` + `resolve_visuals` as the live demo.

![Demo UI](docs/screenshots/01-demo-ui.png)

### Elements + computed styles

Drawn from real CDP handlers:

- `DOM.getDocument`
- `CSS.getComputedStyleForNode`

![Elements from CDP](docs/screenshots/02-elements-from-cdp.png)

Regenerate:

```sh
cargo run --example export_docs_images --features "server,layout"
```

---

## 60-second try

```sh
git clone https://github.com/stefanpenner/peegui
cd peegui

cargo run --example eframe_demo --features "server,plugin,layout"
```

Then:

1. Open Chrome → `chrome://inspect`  
2. Add `127.0.0.1:9222`  
3. Inspect the target  
4. Edit a style. Scrub the filmstrip. Record Performance.

---

## How it works

```
your egui frame
    │
    ├─ style bag (CSS-ish)
    │     ├─ taffy  → rects
    │     └─ paint  → colors / borders
    │
    └─ CDP :9222  → Chrome DevTools
```

Style edits from Chrome are stored.  
They survive the next frame rebuild.

---

## Wire it up

```toml
[dependencies]
peegui = { git = "https://github.com/stefanpenner/peegui", features = ["server", "plugin", "layout"] }
```

```rust
use peegui::{
    cdp::Hub,
    plugin::InspectorPlugin,
    server,
    snapshot::Snapshot,
};

// once
let hub = Hub::new(Snapshot::empty("MyApp"));
let _srv = server::start_hub("127.0.0.1:9222".parse()?, hub.clone()).await?;
let mut plugin = InspectorPlugin::from_hub(&hub, "MyApp");

// each frame
// plugin.push_snapshot(your_snapshot);
// plugin.paint_highlight(ctx);
```

---

## Live CSS

**Layout (taffy)**  
`display` · `flex-*` · `gap` · `margin` · `padding`  
`width` / `height` · `position` · `left` / `top`

**Paint**  
`background-color` · `color` · `border-*` · `border-radius`  
`font-size` · `opacity` · `visibility`

See `LAYOUT_CSS_PROPS` and `PAINT_CSS_PROPS` in the crate.

---

## Honest limits

| Chrome panel | What you get |
|--------------|----------------|
| Elements | Projected widget tree |
| Styles | Live edits you map to taffy + paint |
| Network | Calls you wrap with `NetworkTap` |
| Performance | Host CPU scopes you time |
| Memory | Host-accounted snapshot (widgets / net / edits) |

**Not included:**

- Real GPU pipeline timers  
- V8 / JS heap  
- Full CSS cascade  

We only ship what we can measure.

---

## Features

| Feature | Default | Role |
|---------|---------|------|
| `server` | yes | HTTP discovery + CDP WebSocket |
| `plugin` | no | egui snapshot + highlight |
| `layout` | yes | taffy flex layout |

---

## Tests

```sh
cargo test --features "server,plugin,layout"
```

---

## License

MIT OR Apache-2.0

---

## Name

**peegui** = *peek* + *egui*.  
See through your UI.
