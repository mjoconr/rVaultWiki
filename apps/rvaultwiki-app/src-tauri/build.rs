fn main() {
    // `tauri::generate_context!` needs the frontend dist folder to exist at
    // compile time. Create a placeholder so `cargo check --workspace` works
    // before `npm run build` has been run (a real build overwrites it).
    let dist = std::path::Path::new("../dist");
    if !dist.join("index.html").exists() {
        let _ = std::fs::create_dir_all(dist);
        let _ = std::fs::write(
            dist.join("index.html"),
            "<!doctype html><title>rVaultWiki</title><p>Run <code>npm run build</code> in apps/rvaultwiki-app.</p>",
        );
    }
    tauri_build::build()
}
