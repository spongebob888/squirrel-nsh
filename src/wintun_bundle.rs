//! Bundles the official Wintun 0.14.1 runtime (`wintun.dll`) with Windows builds so
//! `squirrel-nsh.exe` is self-contained without requiring a manual `wintun.dll` download.
//!
//! - On Windows MSVC (`x86`, `x86_64`, `aarch64`), `Cargo.toml` enables `tun-rs/wintun-embed`,
//!   which embeds the official Wintun DLL into the binary and loads it directly from memory.
//! - On other Windows toolchains (such as `x86_64-pc-windows-gnu`), where `tun-rs/wintun-embed`
//!   is unsupported, this module embeds the matching architecture DLL from
//!   `vendor/wintun-0.14.1/`, extracts it to `<private_root>/bin/wintun.dll`, and registers that
//!   directory with the Windows DLL loader before `shadowquic` opens the Wintun adapter.

use std::{
    fs,
    path::{Path, PathBuf},
};

/// Describes how `wintun.dll` is provided to `shadowquic` / `tun-rs` at runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WintunBinding {
    /// Embedded inside the executable and loaded in memory via `tun-rs/wintun-embed` (Windows MSVC).
    EmbeddedInMemory,
    /// Embedded inside the executable and materialized to disk for `LoadLibrary("wintun.dll")` (Windows GNU).
    ExtractedFile(PathBuf),
    /// Non-Windows target; Wintun is not used.
    NotApplicable,
}

/// Ensures the bundled `wintun.dll` is ready before creating a Windows TUN inbound.
pub fn ensure_wintun_ready(private_root: &Path) -> Result<WintunBinding, String> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = private_root;
        Ok(WintunBinding::NotApplicable)
    }

    #[cfg(all(
        target_os = "windows",
        any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64"),
        target_env = "msvc"
    ))]
    {
        let _ = private_root;
        tracing::debug!(
            target: "shadowquic::squirrel",
            "Using Wintun 0.14.1 embedded in-memory via tun-rs/wintun-embed"
        );
        Ok(WintunBinding::EmbeddedInMemory)
    }

    #[cfg(all(
        target_os = "windows",
        not(all(
            any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64"),
            target_env = "msvc"
        ))
    ))]
    {
        windows_gnu::ensure_extracted_and_registered(private_root)
    }
}

/// Writes `dll_bytes` to `<dir>/wintun.dll` if missing or different, avoiding unnecessary rewrites
/// when an identical file is already present (e.g. while already loaded by the current process).
pub fn materialize_dll(dir: &Path, dll_bytes: &[u8]) -> Result<PathBuf, String> {
    fs::create_dir_all(dir)
        .map_err(|e| format!("Failed creating Wintun directory '{}': {e}", dir.display()))?;
    let dll_path = dir.join("wintun.dll");

    if let Ok(existing) = fs::read(&dll_path)
        && existing == dll_bytes
    {
        return Ok(dll_path);
    }

    let tmp_path = dir.join(format!("wintun.dll.tmp.{}", std::process::id()));
    fs::write(&tmp_path, dll_bytes).map_err(|e| {
        format!(
            "Failed writing temporary Wintun DLL '{}': {e}",
            tmp_path.display()
        )
    })?;

    if let Err(rename_err) = fs::rename(&tmp_path, &dll_path) {
        let _ = fs::remove_file(&tmp_path);
        // On Windows, `rename` fails if the destination already exists; replace directly unless locked.
        if dll_path.exists() && fs::read(&dll_path).is_ok_and(|existing| existing == dll_bytes) {
            return Ok(dll_path);
        }
        fs::write(&dll_path, dll_bytes).map_err(|write_err| {
            format!(
                "Failed installing bundled wintun.dll at '{}': {rename_err}; fallback write failed: {write_err}",
                dll_path.display()
            )
        })?;
    }

    Ok(dll_path)
}

#[cfg(all(
    target_os = "windows",
    not(all(
        any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64"),
        target_env = "msvc"
    ))
))]
mod windows_gnu {
    use std::{
        os::windows::ffi::OsStrExt,
        path::{Path, PathBuf},
        sync::OnceLock,
    };

    use windows::{
        Win32::System::LibraryLoader::{LoadLibraryW, SetDllDirectoryW},
        core::PCWSTR,
    };

    use super::{WintunBinding, materialize_dll};

    #[cfg(target_arch = "x86_64")]
    const WINTUN_DLL: &[u8] = include_bytes!("../vendor/wintun-0.14.1/amd64.dll");
    #[cfg(target_arch = "x86")]
    const WINTUN_DLL: &[u8] = include_bytes!("../vendor/wintun-0.14.1/x86.dll");
    #[cfg(target_arch = "aarch64")]
    const WINTUN_DLL: &[u8] = include_bytes!("../vendor/wintun-0.14.1/arm64.dll");

    static LOADED_PATH: OnceLock<PathBuf> = OnceLock::new();

    fn to_wide_null(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    pub(super) fn ensure_extracted_and_registered(
        private_root: &Path,
    ) -> Result<WintunBinding, String> {
        if let Some(existing) = LOADED_PATH.get() {
            return Ok(WintunBinding::ExtractedFile(existing.clone()));
        }

        let bin_dir = private_root.join("bin");
        let dll_path = materialize_dll(&bin_dir, WINTUN_DLL)?;

        let wide_dir = to_wide_null(&bin_dir);
        let wide_dll = to_wide_null(&dll_path);

        // Register `<private_root>/bin` in the DLL search path and preload `wintun.dll`
        // so `tun-rs`'s `LoadLibrary("wintun.dll")` resolves the bundled module immediately.
        unsafe {
            let _ = SetDllDirectoryW(PCWSTR(wide_dir.as_ptr()));
            LoadLibraryW(PCWSTR(wide_dll.as_ptr())).map_err(|e| {
                format!(
                    "Failed loading bundled wintun.dll from '{}': {e}",
                    dll_path.display()
                )
            })?;
        }

        let _ = LOADED_PATH.set(dll_path.clone());
        tracing::info!(
            target: "shadowquic::squirrel",
            path = %dll_path.display(),
            "Extracted and preloaded bundled Wintun 0.14.1 DLL"
        );
        Ok(WintunBinding::ExtractedFile(dll_path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn materialize_dll_writes_and_reuses_identical_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join("bin");
        let payload = b"MZ-test-wintun-payload";

        let path = materialize_dll(&bin_dir, payload).expect("first write");
        assert_eq!(path, bin_dir.join("wintun.dll"));
        assert_eq!(fs::read(&path).unwrap(), payload);

        // Second call with identical contents succeeds without rewriting.
        let path2 = materialize_dll(&bin_dir, payload).expect("idempotent reuse");
        assert_eq!(path2, path);

        // Updated contents replace the existing file.
        let updated = b"MZ-updated-wintun-payload";
        let path3 = materialize_dll(&bin_dir, updated).expect("update write");
        assert_eq!(fs::read(&path3).unwrap(), updated);
    }
}
