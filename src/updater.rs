use serde::{Deserialize, Serialize};
#[cfg(not(feature = "store-msix"))]
use sha2::{Digest, Sha256};
#[cfg(not(feature = "store-msix"))]
use std::fs::{self, File};
#[cfg(not(feature = "store-msix"))]
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(feature = "store-msix"))]
use std::time::{Duration, Instant};

/// Currently running GuideSlide version from Cargo.toml.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Public open-source GitHub repository hosting GuideSlide source & official OTA releases.
#[cfg(not(feature = "store-msix"))]
pub const RELEASES_REPO: &str = "chendo24/Guideslide";

/// Direct CDN manifest URL (no GitHub API 60 req/hr rate limit!).
#[cfg(not(feature = "store-msix"))]
pub const LATEST_MANIFEST_URL: &str =
    "https://github.com/chendo24/Guideslide/releases/latest/download/latest.json";

/// Strict HTTPS origin prefix enforced on every update download URL.
#[cfg(not(feature = "store-msix"))]
pub const ALLOWED_DOWNLOAD_PREFIX: &str =
    "https://github.com/chendo24/Guideslide/releases/download/";

/// Sentinel error string returned when the user clicks "Annuleren" during an update download.
pub const UPDATE_CANCELLED_ERR: &str = "__GUIDESLIDE_UPDATE_CANCELLED__";

static UPDATE_CANCEL_FLAG: AtomicBool = AtomicBool::new(false);

pub fn reset_cancel_flag() {
    UPDATE_CANCEL_FLAG.store(false, Ordering::SeqCst);
}

pub fn request_cancel() {
    UPDATE_CANCEL_FLAG.store(true, Ordering::SeqCst);
}

pub fn is_cancelled() -> bool {
    UPDATE_CANCEL_FLAG.load(Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum InstallMode {
    MsixStore,
    Installed,
    Portable,
}

impl InstallMode {
    pub fn label_nl(self) -> &'static str {
        match self {
            InstallMode::MsixStore => "Microsoft Store (MSIX)",
            InstallMode::Installed => "Geïnstalleerde app",
            InstallMode::Portable => "Losse draagbare versie",
        }
    }
}

/// Returns `true` when GuideSlide is running inside a Windows MSIX / Microsoft Store package.
/// Compiled unconditionally to `true` when `--features store-msix` is enabled; otherwise uses
/// the official Win32 `GetCurrentPackageFullName` API.
#[cfg(feature = "store-msix")]
pub fn is_running_as_msix() -> bool {
    true
}

#[cfg(all(windows, not(feature = "store-msix")))]
pub fn is_running_as_msix() -> bool {
    use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
    let mut len: u32 = 0;
    let err = unsafe { GetCurrentPackageFullName(&mut len, windows::core::PWSTR::null()) };
    err == ERROR_INSUFFICIENT_BUFFER && len > 0
}

#[cfg(all(not(windows), not(feature = "store-msix")))]
pub fn is_running_as_msix() -> bool {
    false
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateAsset {
    pub name: String,
    pub url: String,
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub published_at: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub release_url: String,
    pub installer: Option<UpdateAsset>,
    pub portable: Option<UpdateAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub install_mode: InstallMode,
    pub install_mode_label: String,
    pub notes: String,
    pub published_at: String,
    pub release_url: String,
    pub download_asset: Option<UpdateAsset>,
    /// True when the update will run the Inno Setup installer (including portable fallback if dir is read-only).
    pub uses_installer: bool,
}

#[derive(Debug, Clone)]
pub struct PreparedUpdate {
    pub file_path: PathBuf,
    pub version: String,
    pub uses_installer: bool,
}

/// Detects whether GuideSlide is running from the Microsoft Store (MSIX),
/// via Inno Setup (`unins000.exe`), or as a standalone portable `.exe`.
#[cfg(feature = "store-msix")]
pub fn detect_install_mode() -> InstallMode {
    InstallMode::MsixStore
}

#[cfg(not(feature = "store-msix"))]
pub fn detect_install_mode() -> InstallMode {
    if is_running_as_msix() {
        return InstallMode::MsixStore;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("unins000.exe").exists() {
                return InstallMode::Installed;
            }
        }
    }
    InstallMode::Portable
}

#[cfg(feature = "store-msix")]
pub fn cleanup_old_update_files() {}

#[cfg(feature = "store-msix")]
pub fn check_for_update() -> Result<UpdateCheckResult, String> {
    Ok(UpdateCheckResult {
        current_version: CURRENT_VERSION.to_string(),
        latest_version: CURRENT_VERSION.to_string(),
        update_available: false,
        install_mode: InstallMode::MsixStore,
        install_mode_label: InstallMode::MsixStore.label_nl().to_string(),
        notes: String::new(),
        published_at: String::new(),
        release_url: String::new(),
        download_asset: None,
        uses_installer: false,
    })
}

#[cfg(feature = "store-msix")]
pub fn download_and_verify_update(
    _info: &UpdateCheckResult,
    _on_progress: impl FnMut(f32, String),
) -> Result<PreparedUpdate, String> {
    Err("Updates worden automatisch beheerd via de Microsoft Store.".to_string())
}

#[cfg(feature = "store-msix")]
pub fn launch_prepared_update(_prepared: &PreparedUpdate) -> Result<(), String> {
    Err("Updates worden automatisch beheerd via de Microsoft Store.".to_string())
}

#[cfg(feature = "store-msix")]
pub fn run_portable_update_helper(_parent_pid: u32, _target_exe: &Path) -> Result<(), String> {
    Err("Updates worden automatisch beheerd via de Microsoft Store.".to_string())
}

#[cfg(not(feature = "store-msix"))]
mod standalone_ota {
    use super::*;

/// Staging folder inside `%LOCALAPPDATA%\Guideslide\Guideslide\data\updates`
/// (automatically removed when uninstalling GuideSlide).
pub fn updates_dir() -> PathBuf {
    directories::ProjectDirs::from("nl", "Guideslide", "Guideslide")
        .map(|d| d.data_local_dir().join("updates"))
        .unwrap_or_else(|| std::env::temp_dir().join("Guideslide-Updates"))
}

/// Removes leftover downloaded update installers and any prior portable `.old` backup on startup.
pub fn cleanup_old_update_files() {
    if is_running_as_msix() {
        return;
    }
    let dir = updates_dir();
    if dir.exists() {
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    let _ = fs::remove_file(path);
                }
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut old_os = exe.as_os_str().to_os_string();
        old_os.push(".old");
        let old_path = PathBuf::from(old_os);
        if old_path.exists() {
            let _ = fs::remove_file(old_path);
        }
    }
}

/// Parses a SemVer string like `"0.5.9"`, `"v0.5.10"`, or `"0.6.0-rc1"` into `(major, minor, patch)`.
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?.trim();
    if core.is_empty() {
        return None;
    }
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Returns true iff `candidate` is strictly newer than `current` using numeric SemVer ordering
/// (including proper SemVer prerelease ordering: `0.8.0-rc1 < 0.8.0`).
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let cur_pre = current.trim().trim_start_matches(['v', 'V']).contains('-');
    let cand_pre = candidate.trim().trim_start_matches(['v', 'V']).contains('-');
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(cur), Some(cand)) => {
            if cand != cur {
                cand > cur
            } else {
                // Same numeric version: final release (not prerelease) is newer than prerelease
                cur_pre && !cand_pre
            }
        }
        _ => false,
    }
}

/// Strict allowlist check ensuring downloads can only come from the official GuideSlide releases repo.
pub fn is_allowed_download_url(url: &str, allowed_prefix: &str) -> bool {
    url.starts_with(allowed_prefix)
        && !url.contains("..")
        && !url.contains('\\')
        && !url.chars().any(|c| c.is_control() || c.is_whitespace())
}

pub fn is_valid_sha256_hex(s: &str) -> bool {
    let t = s.trim();
    t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit())
}

fn sanitize_asset_filename(name: &str, fallback: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(fallback);
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned.starts_with('.') {
        fallback.to_string()
    } else {
        cleaned
    }
}

fn is_exe_dir_writable() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(dir) = exe.parent() else {
        return false;
    };
    let probe = dir.join(format!(".gs-write-test-{}.tmp", std::process::id()));
    match File::create(&probe) {
        Ok(f) => {
            drop(f);
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn build_http_agent() -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(12))
        .timeout_read(Duration::from_secs(25))
        .user_agent(&format!("GuideSlide/{CURRENT_VERSION}"));
    if let Ok(tls) = native_tls::TlsConnector::new() {
        builder = builder.tls_connector(std::sync::Arc::new(tls));
    }
    builder.build()
}

/// Evaluates a parsed manifest against the currently running version and install mode.
pub fn evaluate_manifest(
    manifest: UpdateManifest,
    current_version: &str,
    install_mode: InstallMode,
    portable_dir_writable: bool,
    allowed_prefix: &str,
) -> Result<UpdateCheckResult, String> {
    let latest_clean = manifest
        .version
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_string();
    if parse_semver(&latest_clean).is_none() {
        return Err("Het update-overzicht bevat een ongeldig versienummer.".to_string());
    }

    if install_mode == InstallMode::MsixStore {
        return Ok(UpdateCheckResult {
            current_version: current_version.to_string(),
            latest_version: current_version.to_string(),
            update_available: false,
            install_mode,
            install_mode_label: install_mode.label_nl().to_string(),
            notes: String::new(),
            published_at: String::new(),
            release_url: format!("https://github.com/{RELEASES_REPO}/releases/latest"),
            download_asset: None,
            uses_installer: false,
        });
    }

    let update_available = is_newer_version(current_version, &latest_clean);
    let (chosen_asset, uses_installer) = match install_mode {
        InstallMode::MsixStore => (None, false),
        InstallMode::Installed => {
            if let Some(inst) = manifest.installer {
                (Some(inst), true)
            } else {
                (manifest.portable, false)
            }
        }
        InstallMode::Portable => {
            if portable_dir_writable {
                if let Some(port) = manifest.portable {
                    (Some(port), false)
                } else {
                    (manifest.installer, true)
                }
            } else if let Some(inst) = manifest.installer {
                (Some(inst), true)
            } else {
                (manifest.portable, false)
            }
        }
    };

    if update_available {
        let Some(ref asset) = chosen_asset else {
            return Err("Er is wel een nieuwe versie, maar het installatiebestand ontbreekt in de release.".to_string());
        };
        if !is_allowed_download_url(&asset.url, allowed_prefix) {
            return Err("De downloadlink van de update komt niet van het officiële GuideSlide-kanaal.".to_string());
        }
        if !is_valid_sha256_hex(&asset.sha256) {
            return Err("De veiligheidscontrole ontbreekt bij deze update.".to_string());
        }
    }

    let release_url = if manifest.release_url.starts_with("https://github.com/") {
        manifest.release_url
    } else {
        format!("https://github.com/{RELEASES_REPO}/releases/latest")
    };

    Ok(UpdateCheckResult {
        current_version: current_version.to_string(),
        latest_version: latest_clean,
        update_available,
        install_mode,
        install_mode_label: install_mode.label_nl().to_string(),
        notes: manifest.notes.trim().to_string(),
        published_at: manifest.published_at.trim().to_string(),
        release_url,
        download_asset: chosen_asset,
        uses_installer,
    })
}

/// Checks the public GuideSlide release channel for a newer version.
/// In Microsoft Store (MSIX) mode this returns immediately with zero filesystem probes and zero network traffic!
pub fn check_for_update() -> Result<UpdateCheckResult, String> {
    let mode = detect_install_mode();
    if mode == InstallMode::MsixStore {
        return Ok(UpdateCheckResult {
            current_version: CURRENT_VERSION.to_string(),
            latest_version: CURRENT_VERSION.to_string(),
            update_available: false,
            install_mode: InstallMode::MsixStore,
            install_mode_label: InstallMode::MsixStore.label_nl().to_string(),
            notes: String::new(),
            published_at: String::new(),
            release_url: String::new(),
            download_asset: None,
            uses_installer: false,
        });
    }
    let writable = if mode == InstallMode::Portable {
        is_exe_dir_writable()
    } else {
        false
    };
    check_for_update_from_url(
        LATEST_MANIFEST_URL,
        CURRENT_VERSION,
        mode,
        writable,
        ALLOWED_DOWNLOAD_PREFIX,
    )
}

pub fn check_for_update_from_url(
    manifest_url: &str,
    current_version: &str,
    install_mode: InstallMode,
    portable_dir_writable: bool,
    allowed_prefix: &str,
) -> Result<UpdateCheckResult, String> {
    if install_mode == InstallMode::MsixStore {
        return Ok(UpdateCheckResult {
            current_version: current_version.to_string(),
            latest_version: current_version.to_string(),
            update_available: false,
            install_mode: InstallMode::MsixStore,
            install_mode_label: InstallMode::MsixStore.label_nl().to_string(),
            notes: String::new(),
            published_at: String::new(),
            release_url: String::new(),
            download_asset: None,
            uses_installer: false,
        });
    }
    let agent = build_http_agent();
    let resp = match agent.get(manifest_url).call() {
        Ok(r) => r,
        Err(ureq::Error::Status(404, _)) => {
            return Ok(UpdateCheckResult {
                current_version: current_version.to_string(),
                latest_version: current_version.to_string(),
                update_available: false,
                install_mode,
                install_mode_label: install_mode.label_nl().to_string(),
                notes: String::new(),
                published_at: String::new(),
                release_url: format!("https://github.com/{RELEASES_REPO}/releases"),
                download_asset: None,
                uses_installer: install_mode == InstallMode::Installed,
            });
        }
        Err(_) => {
            return Err(
                "Kan op dit moment geen verbinding maken met het updatekanaal. Controleer je internetverbinding."
                    .to_string(),
            );
        }
    };

    let mut body = String::new();
    resp.into_reader()
        .take(256 * 1024)
        .read_to_string(&mut body)
        .map_err(|_| "Kon het update-overzicht niet uitlezen.".to_string())?;

    let manifest: UpdateManifest = serde_json::from_str(&body)
        .map_err(|_| "Het update-overzicht op GitHub heeft een ongeldig formaat.".to_string())?;

    evaluate_manifest(
        manifest,
        current_version,
        install_mode,
        portable_dir_writable,
        allowed_prefix,
    )
}

/// Downloads the update binary to `%LOCALAPPDATA%\Guideslide\Guideslide\data\updates`,
/// verifies exact SHA-256, file size, and Windows PE `"MZ"` header, and returns the ready path.
pub fn download_and_verify_update(
    info: &UpdateCheckResult,
    mut on_progress: impl FnMut(f32, String),
) -> Result<PreparedUpdate, String> {
    download_and_verify_update_with_prefix(info, ALLOWED_DOWNLOAD_PREFIX, &mut on_progress)
}

pub fn download_and_verify_update_with_prefix(
    info: &UpdateCheckResult,
    allowed_prefix: &str,
    on_progress: &mut dyn FnMut(f32, String),
) -> Result<PreparedUpdate, String> {
    if is_running_as_msix() || info.install_mode == InstallMode::MsixStore {
        return Err("Updates worden automatisch beheerd via de Microsoft Store.".to_string());
    }
    let asset = info
        .download_asset
        .as_ref()
        .ok_or_else(|| "Geen updatebestand beschikbaar voor deze installatie.".to_string())?;

    if !is_allowed_download_url(&asset.url, allowed_prefix) {
        return Err("De downloadlink van deze update is niet toegestaan.".to_string());
    }
    if !is_valid_sha256_hex(&asset.sha256) {
        return Err("Ongeldige veiligheidscontrole voor deze update.".to_string());
    }

    let dir = updates_dir();
    fs::create_dir_all(&dir)
        .map_err(|_| "Kon de tijdelijke updatemap niet aanmaken.".to_string())?;

    let fallback_name = if info.uses_installer {
        format!("GuideSlide-Setup-{}.exe", info.latest_version)
    } else {
        format!("Guideslide-{}.exe", info.latest_version)
    };
    let safe_name = sanitize_asset_filename(&asset.name, &fallback_name);
    let final_path = dir.join(&safe_name);
    let part_path = dir.join(format!("{safe_name}.part"));

    let _ = fs::remove_file(&part_path);
    let _ = fs::remove_file(&final_path);

    on_progress(
        0.04,
        format!("Update v{} downloaden…", info.latest_version),
    );

    let agent = build_http_agent();
    let resp = agent.get(&asset.url).call().map_err(|_| {
        "Downloaden van de update is mislukt. Controleer je internetverbinding en probeer opnieuw."
            .to_string()
    })?;

    const MAX_UPDATE_BYTES: u64 = 128 * 1024 * 1024;
    let header_len = resp
        .header("Content-Length")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let total = if asset.size > 0 {
        asset.size
    } else {
        header_len
    };
    if total > MAX_UPDATE_BYTES || header_len > MAX_UPDATE_BYTES {
        return Err("Het updatebestand is onverwacht groot en wordt voor de zekerheid geweigerd.".to_string());
    }

    let mut reader = resp.into_reader();
    let mut out = File::create(&part_path)
        .map_err(|_| "Kon het updatebestand niet opslaan op je computer.".to_string())?;

    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut downloaded: u64 = 0;
    let mut first_two = [0u8; 2];
    let mut first_two_len = 0usize;
    let mut last_report = Instant::now();

    loop {
        if is_cancelled() {
            drop(out);
            let _ = fs::remove_file(&part_path);
            return Err(UPDATE_CANCELLED_ERR.to_string());
        }
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => {
                drop(out);
                let _ = fs::remove_file(&part_path);
                return Err("De verbinding werd onderbroken tijdens het downloaden van de update.".to_string());
            }
        };

        if first_two_len < 2 {
            let take = (2 - first_two_len).min(n);
            first_two[first_two_len..first_two_len + take].copy_from_slice(&buf[..take]);
            first_two_len += take;
        }

        if out.write_all(&buf[..n]).is_err() {
            drop(out);
            let _ = fs::remove_file(&part_path);
            return Err("Kon niet naar schijf schrijven tijdens het downloaden van de update.".to_string());
        }
        hasher.update(&buf[..n]);
        downloaded += n as u64;
        if downloaded > MAX_UPDATE_BYTES {
            drop(out);
            let _ = fs::remove_file(&part_path);
            return Err("Het updatebestand overschrijdt de maximale grootte en is verwijderd.".to_string());
        }

        if last_report.elapsed() >= Duration::from_millis(120) {
            last_report = Instant::now();
            let frac = if total > 0 {
                0.05 + 0.85 * (downloaded as f32 / total as f32).clamp(0.0, 1.0)
            } else {
                0.45
            };
            let msg = if total > 0 {
                format!(
                    "Update v{} downloaden ({:.1} / {:.1} MB)…",
                    info.latest_version,
                    downloaded as f64 / 1_048_576.0,
                    total as f64 / 1_048_576.0
                )
            } else {
                format!(
                    "Update v{} downloaden ({:.1} MB)…",
                    info.latest_version,
                    downloaded as f64 / 1_048_576.0
                )
            };
            on_progress(frac, msg);
        }
    }

    let _ = out.flush();
    drop(out);

    on_progress(
        0.94,
        format!("Update v{} controleren…", info.latest_version),
    );

    #[cfg(windows)]
    if first_two_len < 2 || &first_two != b"MZ" {
        let _ = fs::remove_file(&part_path);
        return Err("Het gedownloade bestand is geen geldig Windows-programma en is verwijderd.".to_string());
    }
    #[cfg(not(windows))]
    {
        let _ = (first_two, first_two_len);
        if downloaded < 100_000 {
            let _ = fs::remove_file(&part_path);
            return Err("Het gedownloade updatebestand is onvolledig en is verwijderd.".to_string());
        }
    }

    if asset.size > 0 && downloaded != asset.size {
        let _ = fs::remove_file(&part_path);
        return Err("De download was onvolledig en is afgebroken. Probeer het opnieuw.".to_string());
    }

    let actual_sha = hex_lower(&hasher.finalize());
    let expected_sha = asset.sha256.trim().to_ascii_lowercase();
    if actual_sha != expected_sha {
        let _ = fs::remove_file(&part_path);
        return Err(
            "Het gedownloade updatebestand kwam niet door de veiligheidscontrole en is voor de zekerheid verwijderd."
                .to_string(),
        );
    }

    fs::rename(&part_path, &final_path).map_err(|_| {
        let _ = fs::remove_file(&part_path);
        "Kon het gecontroleerde updatebestand niet klaarzetten.".to_string()
    })?;

    on_progress(
        0.99,
        format!("Update v{} wordt geïnstalleerd…", info.latest_version),
    );

    Ok(PreparedUpdate {
        file_path: final_path,
        version: info.latest_version.clone(),
        uses_installer: info.uses_installer,
    })
}

/// Launches the verified update so GuideSlide can exit cleanly and restart on the new version.
pub fn launch_prepared_update(prepared: &PreparedUpdate) -> Result<(), String> {
    if is_running_as_msix() {
        return Err("Updates worden automatisch beheerd via de Microsoft Store.".to_string());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        if prepared.uses_installer {
            if detect_install_mode() == InstallMode::Installed && !is_exe_dir_writable() {
                // Machine-wide installation (e.g. C:\Program Files\GuideSlide):
                // launch the verified installer with official Windows UAC elevation + /ALLUSERS
                // so it upgrades Program Files cleanly in-place instead of failing or duplicating!
                use std::os::windows::ffi::OsStrExt;
                use windows::core::{w, PCWSTR};
                use windows::Win32::Foundation::HWND;
                use windows::Win32::UI::Shell::ShellExecuteW;
                use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

                let exe_w: Vec<u16> = prepared
                    .file_path
                    .as_os_str()
                    .encode_wide()
                    .chain(Some(0))
                    .collect();
                let params = w!("/ALLUSERS /SILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS /OTAUPDATE");
                let hinst = unsafe {
                    ShellExecuteW(
                        HWND::default(),
                        w!("runas"),
                        PCWSTR(exe_w.as_ptr()),
                        params,
                        PCWSTR::null(),
                        SW_SHOWNORMAL,
                    )
                };
                if (hinst.0 as isize) <= 32 {
                    return Err(format!(
                        "Kon het installatieprogramma voor v{} niet met beheerdersrechten starten.",
                        prepared.version
                    ));
                }
                return Ok(());
            }

            Command::new(&prepared.file_path)
                .args([
                    "/SILENT",
                    "/SUPPRESSMSGBOXES",
                    "/NORESTART",
                    "/CLOSEAPPLICATIONS",
                    "/OTAUPDATE",
                ])
                .spawn()
                .map_err(|_| {
                    format!(
                        "Kon het installatieprogramma voor v{} niet starten.",
                        prepared.version
                    )
                })?;
            Ok(())
        } else {
            let cur_exe = std::env::current_exe()
                .map_err(|_| "Kon het huidige programmapad niet bepalen.".to_string())?;
            // 100% pure-Rust in-place NTFS executable replacement:
            // Zero PowerShell, zero cmd.exe, zero executing from %LOCALAPPDATA%\updates\.
            // Works cleanly across drive letters (e.g. C: -> D:\GuideSlide\Guideslide.exe)!
            apply_portable_binary_swap(
                &prepared.file_path,
                &cur_exe,
                8,
                Duration::from_millis(120),
            )?;
            let wait_arg = format!("--wait-exit={}", std::process::id());
            Command::new(&cur_exe)
                .arg(&wait_arg)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|_| {
                    format!(
                        "Update v{} is klaargezet, maar GuideSlide kon niet automatisch herstarten.",
                        prepared.version
                    )
                })?;
            Ok(())
        }
    }
    #[cfg(not(windows))]
    {
        let _ = prepared;
        Err("Automatisch bijwerken wordt alleen op Windows ondersteund.".to_string())
    }
}

/// Native pure-Rust portable self-update helper invoked via:
/// `Guideslide-<ver>.exe --apply-portable-update <parent_pid> <target_exe>`
/// Waits for the previous process to exit, atomically swaps the executable, and relaunches it.
#[cfg(windows)]
pub fn run_portable_update_helper(parent_pid: u32, target_exe: &Path) -> Result<(), String> {
    use std::process::Command;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };

    let cur_exe = std::env::current_exe()
        .map_err(|e| format!("Kon eigen programmapad niet bepalen: {e}"))?;
    let target_ext_ok = target_exe
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    if !target_ext_ok {
        return Err("Ongeldig doelbestand voor portable update.".to_string());
    }
    if cur_exe == target_exe {
        return Err("Bron- en doelbestand zijn identiek.".to_string());
    }

    // Wait cleanly for the parent GuideSlide process to exit and release its file mapping
    if parent_pid != 0 && parent_pid != std::process::id() {
        unsafe {
            if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, parent_pid) {
                let _ = WaitForSingleObject(handle, 15_000);
                let _ = CloseHandle(handle);
            }
        }
    }
    std::thread::sleep(Duration::from_millis(250));

    let swap_res = apply_portable_binary_swap(&cur_exe, target_exe, 30, Duration::from_millis(250));
    // Always relaunch target_exe (even if swap failed, restore rolled back cleanly)
    let _ = Command::new(target_exe).spawn();
    swap_res
}

#[cfg(not(windows))]
pub fn run_portable_update_helper(_parent_pid: u32, _target_exe: &Path) -> Result<(), String> {
    Err("Portable self-update wordt alleen op Windows ondersteund.".to_string())
}

fn backup_exe_path(target_exe: &Path) -> PathBuf {
    let mut bak_os = target_exe.as_os_str().to_os_string();
    bak_os.push(".old");
    PathBuf::from(bak_os)
}

fn apply_portable_binary_swap(
    source_exe: &Path,
    target_exe: &Path,
    max_attempts: usize,
    retry_delay: Duration,
) -> Result<(), String> {
    let expected_len = fs::metadata(source_exe)
        .map_err(|e| format!("Bronbestand niet leesbaar: {e}"))?
        .len();
    if expected_len == 0 {
        return Err("Bronbestand is leeg.".to_string());
    }
    let bak = backup_exe_path(target_exe);
    let mut tmp_os = target_exe.as_os_str().to_os_string();
    tmp_os.push(".new.tmp");
    let staged_new = PathBuf::from(tmp_os);

    // Stage the full copy onto the target volume FIRST so the swap is an instant same-volume rename!
    let _ = fs::remove_file(&staged_new);
    let copied = fs::copy(source_exe, &staged_new)
        .map_err(|e| format!("Kon updatebestand niet klaarzetten naast GuideSlide: {e}"))?;
    if copied != expected_len {
        let _ = fs::remove_file(&staged_new);
        return Err("Onvolledige kopie tijdens portable update.".to_string());
    }

    let mut last_err = String::from("Onbekende fout bij vervangen van uitvoerbaar bestand.");

    for attempt in 0..max_attempts.max(1) {
        if bak.exists() {
            let _ = fs::remove_file(&bak);
        }
        let moved_old = if target_exe.exists() {
            match fs::rename(target_exe, &bak) {
                Ok(()) => true,
                Err(e) => {
                    last_err = e.to_string();
                    if attempt + 1 < max_attempts {
                        std::thread::sleep(retry_delay);
                    }
                    continue;
                }
            }
        } else {
            false
        };

        match fs::rename(&staged_new, target_exe) {
            Ok(()) => {
                // Best-effort cleanup of `.old` backup (startup cleanup removes it on next boot when running exe is renamed)
                let _ = fs::remove_file(&bak);
                return Ok(());
            }
            Err(e) => {
                last_err = e.to_string();
                if moved_old && bak.exists() && !target_exe.exists() {
                    let _ = fs::rename(&bak, target_exe);
                }
            }
        }
        if attempt + 1 < max_attempts {
            std::thread::sleep(retry_delay);
        }
    }
    let _ = fs::remove_file(&staged_new);
    Err(format!("Kon GuideSlide niet bijwerken: {last_err}"))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_v_prefix_and_double_digits() {
        assert_eq!(parse_semver("0.5.9"), Some((0, 5, 9)));
        assert_eq!(parse_semver("v0.5.10"), Some((0, 5, 10)));
        assert_eq!(parse_semver("V1.2.3-beta.1"), Some((1, 2, 3)));
        assert_eq!(parse_semver("not-a-version"), None);

        assert!(is_newer_version("0.5.9", "0.5.10"));
        assert!(is_newer_version("0.5.9", "v0.6.0"));
        assert!(is_newer_version("0.5.9", "1.0.0"));
        assert!(!is_newer_version("0.5.9", "0.5.9"));
        assert!(!is_newer_version("0.5.10", "0.5.9"));
        assert!(!is_newer_version("0.6.0", "0.5.9"));
    }

    #[test]
    fn url_validation_allows_only_official_guideslide_releases_https() {
        let ok = "https://github.com/chendo24/Guideslide/releases/download/v0.6.0/GuideSlide-Setup-0.6.0.exe";
        assert!(is_allowed_download_url(ok, ALLOWED_DOWNLOAD_PREFIX));

        assert!(!is_allowed_download_url(
            "http://github.com/chendo24/Guideslide/releases/download/v0.6.0/a.exe",
            ALLOWED_DOWNLOAD_PREFIX
        ));
        assert!(!is_allowed_download_url(
            "https://evil.example.com/GuideSlide-Setup-0.6.0.exe",
            ALLOWED_DOWNLOAD_PREFIX
        ));
        assert!(!is_allowed_download_url(
            "https://github.com/chendo24/Guideslide/releases/download/../evil.exe",
            ALLOWED_DOWNLOAD_PREFIX
        ));
    }

    #[test]
    fn manifest_evaluation_selects_installer_or_portable_cleanly() {
        let valid_sha = "a".repeat(64);
        let manifest = UpdateManifest {
            version: "0.7.0".to_string(),
            tag: "v0.7.0".to_string(),
            published_at: "2026-12-02T14:00:00Z".to_string(),
            notes: "Nieuwe functies".to_string(),
            release_url: "https://github.com/chendo24/Guideslide/releases/tag/v0.7.0"
                .to_string(),
            installer: Some(UpdateAsset {
                name: "GuideSlide-Setup-0.7.0.exe".to_string(),
                url: format!("{ALLOWED_DOWNLOAD_PREFIX}v0.7.0/GuideSlide-Setup-0.7.0.exe"),
                sha256: valid_sha.clone(),
                size: 4_000_000,
            }),
            portable: Some(UpdateAsset {
                name: "Guideslide.exe".to_string(),
                url: format!("{ALLOWED_DOWNLOAD_PREFIX}v0.7.0/Guideslide.exe"),
                sha256: valid_sha,
                size: 7_500_000,
            }),
        };

        let msix = evaluate_manifest(
            manifest.clone(),
            "0.6.2",
            InstallMode::MsixStore,
            false,
            ALLOWED_DOWNLOAD_PREFIX,
        )
        .unwrap();
        assert!(!msix.update_available);
        assert!(msix.download_asset.is_none());

        let installed = evaluate_manifest(
            manifest.clone(),
            "0.6.2",
            InstallMode::Installed,
            true,
            ALLOWED_DOWNLOAD_PREFIX,
        )
        .unwrap();
        assert!(installed.update_available);
        assert!(installed.uses_installer);
        assert_eq!(
            installed.download_asset.as_ref().unwrap().name,
            "GuideSlide-Setup-0.7.0.exe"
        );

        let portable_rw = evaluate_manifest(
            manifest.clone(),
            "0.6.2",
            InstallMode::Portable,
            true,
            ALLOWED_DOWNLOAD_PREFIX,
        )
        .unwrap();
        assert!(portable_rw.update_available);
        assert!(!portable_rw.uses_installer);
        assert_eq!(
            portable_rw.download_asset.as_ref().unwrap().name,
            "Guideslide.exe"
        );

        // Read-only portable dir safely falls back to the installer
        let portable_ro = evaluate_manifest(
            manifest,
            "0.6.2",
            InstallMode::Portable,
            false,
            ALLOWED_DOWNLOAD_PREFIX,
        )
        .unwrap();
        assert!(portable_ro.uses_installer);
    }

    #[test]
    fn native_portable_binary_swap_replaces_target_cleanly() {
        let dir = std::env::temp_dir().join(format!("gs_swap_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let old_exe = dir.join("Guideslide.exe");
        let new_exe = dir.join("Guideslide-0.7.1.exe");
        fs::write(&old_exe, b"MZ-old-binary").unwrap();
        fs::write(&new_exe, b"MZ-new-binary-v071").unwrap();

        apply_portable_binary_swap(&new_exe, &old_exe, 3, Duration::from_millis(10)).unwrap();
        assert_eq!(fs::read(&old_exe).unwrap(), b"MZ-new-binary-v071");
        assert!(!backup_exe_path(&old_exe).exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
} // mod standalone_ota

#[cfg(not(feature = "store-msix"))]
pub use standalone_ota::{
    check_for_update, check_for_update_from_url, cleanup_old_update_files,
    download_and_verify_update, download_and_verify_update_with_prefix, evaluate_manifest,
    is_allowed_download_url, is_newer_version, is_valid_sha256_hex, launch_prepared_update,
    parse_semver, run_portable_update_helper, updates_dir,
};
