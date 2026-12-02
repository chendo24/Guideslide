#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

pub use guideslide_core::{
    ai, brand_import, export, i18n, library, local_llm, local_ocr, manual_bundle, model, render,
    sample, settings_bundle, updater,
};

#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod ui;

use std::path::PathBuf;

fn main() {
    #[cfg(windows)]
    capture::screen::enable_per_monitor_dpi_awareness();

    let args: Vec<String> = std::env::args().collect();
    if let Some(pos) = args.iter().position(|a| a == "--test-exports") {
        let out_dir = args
            .get(pos + 1)
            .filter(|a| !a.starts_with("--"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("test-exports"));
        let skip_mp4 = args.iter().any(|a| a == "--no-mp4");
        if let Err(e) = run_export_selftest(&out_dir, skip_mp4) {
            eprintln!("SELFTEST FAILED: {e}");
            std::process::exit(1);
        }
        println!("SELFTEST PASSED: all exports verified in {}", out_dir.display());
        return;
    }

    #[cfg(not(windows))]
    {
        println!(
            "GuideSlide Core v{} — start de native macOS SwiftUI-app (GuideSlide.app) uit macos/.",
            env!("CARGO_PKG_VERSION")
        );
        return;
    }

    #[cfg(windows)]
    {
        let is_preview = args.iter().any(|a| a.starts_with("--open="));

        let _running_mutex = if is_preview {
            None
        } else {
            match acquire_app_running_mutex() {
                SingleInstanceResult::Primary(guard) => Some(guard),
                SingleInstanceResult::AlreadyRunning => {
                    // Forward any double-clicked `.guideslide` / `.gsconfig` / image files to the running window!
                    let handoff_paths: Vec<PathBuf> = args
                        .iter()
                        .skip(1)
                        .filter(|a| !a.starts_with("--"))
                        .map(PathBuf::from)
                        .filter(|p| p.is_file())
                        .collect();
                    if !handoff_paths.is_empty() {
                        library::enqueue_pending_open_files(&handoff_paths);
                    }
                    focus_existing_window();
                    return;
                }
                SingleInstanceResult::Unavailable => None,
            }
        };

        if let Err(e) = ui::webview::run_app() {
            eprintln!("GuideSlide kon niet starten: {e}");
            show_startup_error(&e);
        }
    }
}

#[cfg(windows)]
fn show_startup_error(msg: &str) {
    use windows::core::HSTRING;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    let text = HSTRING::from(format!(
        "GuideSlide kon niet starten:\n\n{msg}\n\nControleer of Microsoft Edge WebView2 op je computer staat en probeer opnieuw."
    ));
    let caption = HSTRING::from("GuideSlide");
    unsafe {
        let _ = MessageBoxW(None, &text, &caption, MB_OK | MB_ICONERROR);
    }
}

#[cfg(not(windows))]
fn show_startup_error(_msg: &str) {}

#[cfg(windows)]
struct AppRunningMutex(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for AppRunningMutex {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
enum SingleInstanceResult {
    Primary(AppRunningMutex),
    AlreadyRunning,
    Unavailable,
}

/// Holds a named Windows mutex while the GUI app is open so the GuideSlide installer
/// and uninstaller detect running instances and close them cleanly before modifying files,
/// and launching a second copy focuses the existing window instead of opening a blank duplicate.
#[cfg(windows)]
fn acquire_app_running_mutex() -> SingleInstanceResult {
    use windows::core::w;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    unsafe {
        match CreateMutexW(None, false, w!("GuideSlideAppRunningMutex")) {
            Ok(handle) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    let _ = windows::Win32::Foundation::CloseHandle(handle);
                    SingleInstanceResult::AlreadyRunning
                } else {
                    SingleInstanceResult::Primary(AppRunningMutex(handle))
                }
            }
            Err(_) => SingleInstanceResult::Unavailable,
        }
    }
}

#[cfg(windows)]
fn focus_existing_window() {
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };
    unsafe {
        if let Ok(hwnd) = FindWindowW(None, w!("GuideSlide — Handleiding Studio")) {
            if !hwnd.0.is_null() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }
}

fn run_export_selftest(out_dir: &std::path::Path, skip_mp4: bool) -> Result<(), String> {
    std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let project_dir = out_dir.join("demo-project");
    let mut project = sample::create_demo_project(&project_dir, model::BrandingConfig::default())?;

    let polished = ai::smart_offline_polish(&project, &project_dir);
    if polished.steps.len() != project.steps.len() {
        return Err("Offline polish step count mismatch.".to_string());
    }
    for s in &mut project.steps {
        s.duration_secs = 2.0;
    }

    let pdf_path = out_dir.join("voorbeeld_handleiding.pdf");
    export::pdf::export_pdf(&project, &project_dir, &pdf_path, 92)?;
    let pdf_len = std::fs::metadata(&pdf_path).map_err(|e| e.to_string())?.len();
    println!("PDF OK: {} ({} bytes)", pdf_path.display(), pdf_len);

    let docx_path = out_dir.join("voorbeeld_handleiding.docx");
    export::docx::export_docx(&project, &project_dir, &docx_path, 92)?;
    let docx_len = std::fs::metadata(&docx_path).map_err(|e| e.to_string())?.len();
    println!("DOCX OK: {} ({} bytes)", docx_path.display(), docx_len);

    let pptx_path = out_dir.join("voorbeeld_handleiding.pptx");
    export::pptx::export_pptx(&project, &project_dir, &pptx_path)?;
    let pptx_len = std::fs::metadata(&pptx_path).map_err(|e| e.to_string())?.len();
    println!("PPTX OK: {} ({} bytes)", pptx_path.display(), pptx_len);

    let html_path = out_dir.join("voorbeeld_handleiding.html");
    export::html::export_interactive_html(&project, &project_dir, &html_path, 92)?;
    let html_len = std::fs::metadata(&html_path).map_err(|e| e.to_string())?.len();
    println!("HTML OK: {} ({} bytes)", html_path.display(), html_len);

    if pdf_len < 10_000 || docx_len < 10_000 || pptx_len < 10_000 || html_len < 10_000 {
        return Err("Een of meer exportbestanden zijn onverwacht klein.".to_string());
    }

    if !skip_mp4 {
        let mp4_path = out_dir.join("voorbeeld_walkthrough_1080p.mp4");
        export::mp4::export_mp4(
            &project,
            &project_dir,
            &mp4_path,
            model::Mp4Quality::FullHd1080p,
            Some(2.0),
            |p, msg| {
                if (p * 100.0) as u32 % 25 == 0 {
                    println!("MP4 {:.0}%: {}", p * 100.0, msg);
                }
            },
        )?;
        let mp4_len = std::fs::metadata(&mp4_path).map_err(|e| e.to_string())?.len();
        println!("MP4 1080p OK: {} ({} bytes)", mp4_path.display(), mp4_len);
        if mp4_len < 40_000 {
            return Err("MP4 exportbestand is onverwacht klein.".to_string());
        }
    }

    Ok(())
}
