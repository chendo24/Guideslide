#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

pub use guideslide_core::{
    ai, brand_import, export, i18n, library, local_ocr, manual_bundle, model, render, sample,
    settings_bundle, updater,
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

    // Native pure-Rust portable self-update helper (replaces legacy hidden PowerShell script!)
    if let Some(pos) = args.iter().position(|a| a == "--apply-portable-update") {
        let parent_pid = args
            .get(pos + 1)
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        if let Some(target) = args.get(pos + 2) {
            let _ = updater::run_portable_update_helper(parent_pid, &PathBuf::from(target));
        }
        return;
    }

    // Clean handoff when relaunching as Administrator after user approves UAC
    #[cfg(windows)]
    for arg in &args {
        if let Some(pid_str) = arg.strip_prefix("--wait-exit=") {
            if let Ok(pid) = pid_str.parse::<u32>() {
                capture::elevation::wait_for_pid_exit(pid, 8_000);
            }
        }
    }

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
        eprintln!("GuideSlide v{} vereist Windows 10 of Windows 11.", env!("CARGO_PKG_VERSION"));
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
                        signal_pending_open_event();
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
        "GuideSlide kon niet starten / GuideSlide could not start:\n\n{msg}\n\nControleer of Microsoft Edge WebView2 Runtime is geïnstalleerd en probeer opnieuw.\nPlease make sure Microsoft Edge WebView2 Runtime is installed and try again."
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
    use windows::Win32::Foundation::{GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS};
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
            Err(e) => {
                // If an elevated GuideSlide instance already owns the mutex, a Medium-IL
                // secondary launch gets ERROR_ACCESS_DENIED — treat as AlreadyRunning!
                if e.code() == ERROR_ACCESS_DENIED.to_hresult() {
                    SingleInstanceResult::AlreadyRunning
                } else {
                    SingleInstanceResult::Unavailable
                }
            }
        }
    }
}

#[cfg(windows)]
fn signal_pending_open_event() {
    use windows::core::w;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenEventW, SetEvent, EVENT_MODIFY_STATE,
    };
    unsafe {
        if let Ok(ev) = OpenEventW(EVENT_MODIFY_STATE, false, w!("GuideSlidePendingOpenEvent")) {
            let _ = SetEvent(ev);
            let _ = CloseHandle(ev);
        }
    }
}

#[cfg(windows)]
fn focus_existing_window() {
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };
    unsafe {
        if let Ok(hwnd) = FindWindowW(None, w!("GuideSlide — Handleiding Studio")) {
            if !hwnd.0.is_null() {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                } else {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                }
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }
}

fn run_export_selftest(out_dir: &std::path::Path, skip_mp4: bool) -> Result<(), String> {
    std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let project_dir = out_dir.join("demo-project");
    let mut project = sample::create_demo_project(&project_dir, model::BrandingConfig::default())?;

    // Also exercise DragDrop arrow rendering across PDF, DOCX, PPTX, HTML, .guideslide, and MP4!
    if let Some(last) = project.steps.last().cloned() {
        let mut drag_step = last;
        drag_step.id = uuid::Uuid::new_v4().to_string();
        drag_step.kind = model::StepKind::DragDrop;
        drag_step.title = "Sleep 'Facturen' naar 'Archief'".to_string();
        drag_step.description =
            "Sleep 'Facturen' vanuit 'Downloads' naar 'Archief' in Windows Verkenner.".to_string();
        drag_step.crop_mode = model::CropMode::FullScreen;
        drag_step.zoom_level = 1.0;
        drag_step.click_pos = Some((0.22, 0.35));
        drag_step.drag_to_pos = Some((0.76, 0.68));
        drag_step.show_click_indicator = true;
        drag_step.show_field_highlight = Some(false);
        project.steps.push(drag_step);
    }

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

    // Also test standalone DOCX with company logo AND corporate template injection!
    let logo_path = out_dir.join("test_logo.png");
    std::fs::write(&logo_path, include_bytes!("../assets/guideslide-icon-256.png"))
        .map_err(|e| e.to_string())?;
    let mut proj_logo = project.clone();
    proj_logo.branding.company_name = "GuideSlide QA B.V.".to_string();
    proj_logo.branding.logo_path = Some(logo_path.to_string_lossy().to_string());
    let docx_logo_path = out_dir.join("voorbeeld_handleiding_met_logo.docx");
    export::docx::export_docx(&proj_logo, &project_dir, &docx_logo_path, 92)?;
    let docx_logo_len = std::fs::metadata(&docx_logo_path).map_err(|e| e.to_string())?.len();
    println!("DOCX+LOGO OK: {} ({} bytes)", docx_logo_path.display(), docx_logo_len);

    let mut proj_tpl = project.clone();
    proj_tpl.branding.docx_template_path = Some(docx_logo_path.to_string_lossy().to_string());
    let docx_tpl_path = out_dir.join("voorbeeld_handleiding_sjabloon.docx");
    export::docx::export_docx(&proj_tpl, &project_dir, &docx_tpl_path, 92)?;
    let docx_tpl_len = std::fs::metadata(&docx_tpl_path).map_err(|e| e.to_string())?.len();
    println!("DOCX+TPL OK: {} ({} bytes)", docx_tpl_path.display(), docx_tpl_len);

    let gs_path = out_dir.join("voorbeeld_handleiding.guideslide");
    manual_bundle::export_manual_bundle(&project, &project_dir, &gs_path)?;
    let gs_len = std::fs::metadata(&gs_path).map_err(|e| e.to_string())?.len();
    println!("GUIDESLIDE OK: {} ({} bytes)", gs_path.display(), gs_len);

    let pptx_path = out_dir.join("voorbeeld_handleiding.pptx");
    export::pptx::export_pptx(&project, &project_dir, &pptx_path)?;
    let pptx_len = std::fs::metadata(&pptx_path).map_err(|e| e.to_string())?.len();
    println!("PPTX OK: {} ({} bytes)", pptx_path.display(), pptx_len);

    let html_path = out_dir.join("voorbeeld_handleiding.html");
    export::html::export_interactive_html(&project, &project_dir, &html_path, 92)?;
    let html_len = std::fs::metadata(&html_path).map_err(|e| e.to_string())?.len();
    println!("HTML OK: {} ({} bytes)", html_path.display(), html_len);

    if pdf_len < 10_000
        || docx_len < 10_000
        || docx_logo_len < 10_000
        || docx_tpl_len < 10_000
        || gs_len < 10_000
        || pptx_len < 10_000
        || html_len < 10_000
    {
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
