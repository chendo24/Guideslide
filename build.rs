use std::env;
use std::fs;
use std::path::PathBuf;

/// On GNU / LLVM-MinGW Windows targets, `webview2-com-sys` dynamically links `WebView2Loader.dll`,
/// so copy it next to `guideslide.exe` automatically.
/// On MSVC (`x86_64-pc-windows-msvc`), `WebView2LoaderStatic.lib` is statically linked directly
/// inside `guideslide.exe`, producing a true single-file standalone executable with zero DLLs.
fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=build.rs");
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
