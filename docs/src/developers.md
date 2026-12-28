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
