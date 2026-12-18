use std::fs;
use std::path::Path;

fn main() {
    // Ensure `../dist` exists so `tauri::generate_context!()` validates cleanly on fresh
    // checkouts before `npm run build` populates the Vite bundle.
    let dist_dir = Path::new("../dist");
    if !dist_dir.exists() {
        let _ = fs::create_dir_all(dist_dir);
    }

    tauri_build::build();
}
