pub mod docx;
pub mod html;
pub mod mp4;
pub mod pdf;
pub mod pptx;

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Builds a unique sibling temporary path (`<dest>.<uuid>.tmp`) without mutating extensions.
pub fn sibling_temp_path(dest: &Path) -> PathBuf {
    let mut os = OsString::from(dest.as_os_str());
    os.push(format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
    PathBuf::from(os)
}

/// Atomically replaces `dest` with `tmp` on Windows (never deletes `dest` before replacement!).
/// Cleans up `tmp` on error so orphaned `.tmp` files are never left behind.
pub fn atomic_replace_file(tmp: &Path, dest: &Path) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::{
            MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        };
        let src_w: Vec<u16> = tmp.as_os_str().encode_wide().chain(Some(0)).collect();
        let dst_w: Vec<u16> = dest.as_os_str().encode_wide().chain(Some(0)).collect();

        // Short retry loop handles transient Defender/Explorer read locks cleanly
        let mut last_err = None;
        for attempt in 0..4u64 {
            let res = unsafe {
                MoveFileExW(
                    PCWSTR(src_w.as_ptr()),
                    PCWSTR(dst_w.as_ptr()),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            };
            if res.is_ok() {
                return Ok(());
            }
            last_err = res.err();
            std::thread::sleep(std::time::Duration::from_millis(45 * (attempt + 1)));
        }
        let _ = std::fs::remove_file(tmp);
        return Err(format!(
            "Kon bestand '{}' niet opslaan (mogelijk geopend in een ander programma): {}",
            dest.display(),
            last_err.map(|e| e.to_string()).unwrap_or_default()
        ));
    }

    #[cfg(not(windows))]
    {
        if let Err(e) = std::fs::rename(tmp, dest) {
            let _ = std::fs::remove_file(tmp);
            return Err(format!("Kon bestand '{}' niet opslaan: {e}", dest.display()));
        }
        Ok(())
    }
}

/// Writes raw bytes atomically to `dest` (write temp -> flush -> sync_all -> MoveFileExW).
pub fn atomic_write_bytes(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Kon map '{}' niet aanmaken: {e}", parent.display()))?;
        }
    }
    let tmp = sibling_temp_path(dest);
    let write_res: Result<(), String> = (|| {
        let mut f = std::fs::File::create(&tmp)
            .map_err(|e| format!("Kon tijdelijk bestand niet aanmaken: {e}"))?;
        f.write_all(bytes)
            .map_err(|e| format!("Kon bestand niet schrijven: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("Kon bestand niet synchroniseren: {e}"))?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    atomic_replace_file(&tmp, dest)
}
