/// Embeds the official GuideSlide Windows `.ico` & PE version metadata into `Guideslide.exe`
/// (works on both MSVC `rc.exe` and LLVM-MinGW `windres.exe`), and copies `WebView2Loader.dll`
/// next to the binary on non-MSVC Windows targets.
fn main() {
    #[cfg(windows)]
    {
        use std::env;
        use std::fs;
        use std::path::PathBuf;

        println!("cargo:rerun-if-changed=build.rs");
        println!("cargo:rerun-if-changed=assets/guideslide.ico");

        // 1. Embed Windows executable icon & metadata
        let ico_path = PathBuf::from("assets/guideslide.ico");
        if ico_path.exists() {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("assets/guideslide.ico");
            res.set("ProductName", "GuideSlide");
            res.set("FileDescription", "GuideSlide — Lokale Windows Handleiding Studio");
            res.set("OriginalFilename", "Guideslide.exe");
            res.set("LegalCopyright", "GuideSlide");
            if let Err(e) = res.compile() {
                println!("cargo:warning=Kon Windows-icoon resource niet inbouwen: {e}");
            }
        }

        // 2. Copy WebView2Loader.dll only on non-MSVC targets (MSVC statically links WebView2LoaderStatic.lib)
        let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
        if target_env == "msvc" {
            return;
        }
        let Ok(out_dir) = env::var("OUT_DIR") else {
            return;
        };
        let out_path = PathBuf::from(&out_dir);
        // OUT_DIR is e.g. target/release/build/guideslide-<hash>/out -> walk up 3 levels to target/release
        let Some(profile_dir) = out_path.ancestors().nth(3) else {
            return;
        };
        let build_root = profile_dir.join("build");
        if let Ok(entries) = fs::read_dir(&build_root) {
            for ent in entries.flatten() {
                let name = ent.file_name().to_string_lossy().to_string();
                if name.starts_with("webview2-com-sys") {
                    let candidate = ent.path().join("out").join("x64").join("WebView2Loader.dll");
                    if candidate.exists() {
                        let _ = fs::copy(&candidate, profile_dir.join("WebView2Loader.dll"));
                        break;
                    }
                }
            }
        }
    }
}
