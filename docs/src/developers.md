# Building from source

Prerequisites: Rust ≥ 1.89 and Node 22. On Linux, also the Tauri system packages (`libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev libsoup-3.0-dev libssl-dev`).

```bash
git clone https://github.com/mjoconr/rVaultWiki
cd rVaultWiki
cargo test --workspace
(cd apps/rvaultwiki-app && npm ci && npm run build)
cd apps/rvaultwiki-app && npm run tauri dev
```

## Building rvaultwiki-cli

```bash
cargo build --locked --release -p rvaultwiki-cli
./target/release/rvaultwiki-cli --help
```

## Building this manual

This site is an [mdBook](https://rust-lang.github.io/mdBook/). The sources are in `docs/src`.

```bash
mdbook serve docs
```

Pushing changes under `docs/` to `main` builds and publishes the site with GitHub Pages.
## Contributing: phone layouts

All phone sheets and modals must use the shared safe-area wrapper/class: use the
`Modal` component, or add `safe-area` (from `apps/rvaultwiki-app/src/styles.css`)
to a full-screen sheet, drawer or view. For a floating dialog, put
`safe-area safe-area-dialog` on its backdrop instead. For scrollable content
already below the main toolbar, use `safe-area safe-area-content`. These classes
use the same safe-area variables as the main toolbar and apply in both portrait
and landscape, without changing the desktop layout. Check new screens in both
orientations, including after scrolling to the bottom.
