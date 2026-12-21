//! Persistent GPU health ledger inspired by Hex (`gpu-failures.json`).
//!
//! When a Vulkan/Metal GPU fails during model load or inference (e.g. device
//! lost, driver hang, unsupported shader), Whispera records `(device, driver)`
//! in the profile folder and automatically skips that GPU on subsequent loads
//! (falling back to another GPU or CPU) until the graphics driver changes or
//! the user resets GPU health.
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

const FILE_NAME: &str = "gpu-failures.json";
const MAX_KEPT: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuFailure {
    pub device: String,
    pub driver: String,
    pub reason: String,
    pub at: u64,
}

static CACHE: Mutex<Option<Vec<GpuFailure>>> = Mutex::new(None);

fn ledger_path() -> Option<PathBuf> {
    crate::profile::data_directory()
        .ok()
        .map(|dir| dir.join(FILE_NAME))
}

fn load_from(path: &Path) -> Vec<GpuFailure> {
    // A tiny ledger: ignore anything implausibly large instead of parsing it.
    if fs::metadata(path).is_ok_and(|m| m.len() > 256 * 1024) {
        return Vec::new();
    }
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut list = serde_json::from_str::<Vec<GpuFailure>>(&raw).unwrap_or_default();
    let excess = list.len().saturating_sub(MAX_KEPT);
    list.drain(0..excess);
    list
}

fn save_to(path: &Path, items: &[GpuFailure]) {
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(json) = serde_json::to_string_pretty(items) else {
        return;
    };
    let tmp = parent.join(format!("{FILE_NAME}.{}.tmp", uuid::Uuid::new_v4()));
    if fs::write(&tmp, json).is_ok() && fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

fn with_ledger<R>(work: impl FnOnce(&mut Vec<GpuFailure>, Option<&Path>) -> R) -> R {
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let path = ledger_path();
    let list = guard.get_or_insert_with(|| {
        path.as_deref().map(load_from).unwrap_or_default()
    });
    work(list, path.as_deref())
}

pub fn device_key(description: &str, kind: &str) -> String {
    format!("{} ({})", description.trim(), kind.trim().to_ascii_lowercase())
}

/// Whether a native error points at the GPU/driver itself, so the device should
/// be avoided until its driver changes. Out-of-memory, bad requests, audio
/// length limits, cancellations, decode-budget stops and a busy model are not
/// device faults: blocking the GPU for them would silently force CPU forever.
pub fn is_device_fault(err: &transcribe_cpp::Error) -> bool {
    matches!(err, transcribe_cpp::Error::Backend(_))
}

/// One hardware graphics adapter as the OS reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterInfo {
    pub name: String,
    pub vendor: u32,
    pub device: u32,
    /// Installed driver version (e.g. `31.0.15.5222`), when the OS exposes it.
    pub driver_version: Option<String>,
}

fn adapters() -> &'static [AdapterInfo] {
    // A driver update needs the app restarted (usually the PC); one query per process.
    static ADAPTERS: std::sync::OnceLock<Vec<AdapterInfo>> = std::sync::OnceLock::new();
    ADAPTERS.get_or_init(query_adapters)
}

/// Primary hardware GPU display name as reported by the OS (DXGI on Windows, Metal on macOS).
pub fn primary_gpu_name() -> String {
    adapters()
        .first()
        .map(|a| a.name.trim().to_string())
        .unwrap_or_default()
}

#[cfg(windows)]
fn query_adapters() -> Vec<AdapterInfo> {
    use windows::core::Interface;
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIDevice, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
    };
    let mut out = Vec::new();
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return out;
        };
        for idx in 0..8u32 {
            let Ok(adapter) = factory.EnumAdapters1(idx) else {
                break;
            };
            let Ok(desc) = adapter.GetDesc1() else {
                continue;
            };
            // Skip "Microsoft Basic Render Driver" and other software adapters.
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
            let name = String::from_utf16_lossy(&desc.Description[..end]).trim().to_owned();
            // `GetDesc1` has no driver version; `CheckInterfaceSupport(IDXGIDevice)`
            // returns the user-mode driver version as four 16-bit fields.
            let driver_version = adapter
                .CheckInterfaceSupport(&IDXGIDevice::IID)
                .ok()
                .map(format_driver_version);
            out.push(AdapterInfo {
                name,
                vendor: desc.VendorId,
                device: desc.DeviceId,
                driver_version,
            });
        }
    }
    out
}

#[cfg(target_os = "macos")]
fn query_adapters() -> Vec<AdapterInfo> {
    // Metal drivers ship with macOS: the OS build is the driver version.
    let build = std::process::Command::new("/usr/bin/sw_vers")
        .arg("-buildVersion")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    vec![AdapterInfo {
        name: "metal".into(),
        vendor: 0,
        device: 0,
        driver_version: build,
    }]
}

#[cfg(not(any(windows, target_os = "macos")))]
fn query_adapters() -> Vec<AdapterInfo> {
    Vec::new()
}

pub fn format_driver_version(raw: i64) -> String {
    let v = raw as u64;
    format!(
        "{}.{}.{}.{}",
        (v >> 48) & 0xffff,
        (v >> 32) & 0xffff,
        (v >> 16) & 0xffff,
        v & 0xffff
    )
}

/// Description part of a `device_key` (`"NVIDIA GeForce GTX 1660 Ti (vulkan)"`).
fn key_description(device_key: &str) -> &str {
    device_key
        .rsplit_once(" (")
        .map_or(device_key, |(name, _)| name)
        .trim()
}

/// Driver fingerprint of the adapter behind `device_key`, so updating that
/// GPU's driver re-enables it automatically while plugging in or removing
/// another adapter (eGPU, remote display, iGPU toggled in BIOS) does not.
pub fn driver_signature_for(device_key: &str, adapters: &[AdapterInfo]) -> String {
    let wanted = key_description(device_key).to_ascii_lowercase();
    let matched = adapters.iter().find(|a| a.name.eq_ignore_ascii_case(&wanted)).or_else(|| {
        adapters.iter().find(|a| {
            let name = a.name.to_ascii_lowercase();
            !name.is_empty() && !wanted.is_empty() && (name.contains(&wanted) || wanted.contains(&name))
        })
    });
    let matched = matched.or_else(|| (adapters.len() == 1).then(|| &adapters[0]));
    match matched {
        Some(a) => format!(
            "{:04x}:{:04x}:{}",
            a.vendor,
            a.device,
            a.driver_version.as_deref().unwrap_or("unknown")
        ),
        None if adapters.is_empty() => "unknown".into(),
        None => adapters
            .iter()
            .map(|a| format!("{:04x}:{:04x}:{}", a.vendor, a.device, a.driver_version.as_deref().unwrap_or("unknown")))
            .collect::<Vec<_>>()
            .join("|"),
    }
}

pub fn current_driver_signature(device_key: &str) -> String {
    driver_signature_for(device_key, adapters())
}

pub fn is_blocked(device_id: &str) -> bool {
    let driver = current_driver_signature(device_id);
    with_ledger(|list, _| {
        list.iter()
            .any(|f| f.device == device_id && f.driver == driver)
    })
}

pub fn record_failure(device_id: &str, reason: &str) {
    if cfg!(test) {
        return;
    }
    let driver = current_driver_signature(device_id);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let clean_reason: String = reason.trim().chars().take(240).collect();
    with_ledger(|list, path| {
        list.retain(|f| !(f.device == device_id && f.driver == driver));
        list.push(GpuFailure {
            device: device_id.to_owned(),
            driver,
            reason: clean_reason,
            at: now,
        });
        if list.len() > MAX_KEPT {
            let excess = list.len() - MAX_KEPT;
            list.drain(0..excess);
        }
        if let Some(path) = path {
            save_to(path, list);
        }
    });
}

pub fn failures() -> Vec<GpuFailure> {
    with_ledger(|list, _| list.clone())
}

pub fn reset() -> Result<(), String> {
    with_ledger(|list, path| {
        list.clear();
        if let Some(path) = path {
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("No se pudo restablecer el estado de GPU: {e}")),
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ledger_roundtrip_and_driver_scoping() {
        let dir = std::env::temp_dir().join(format!("whispera-gpu-health-{}", uuid::Uuid::new_v4()));
        let file = dir.join(FILE_NAME);
        let entry = GpuFailure {
            device: device_key("NVIDIA GeForce GTX 1660 Ti", "vulkan"),
            driver: "drv-1".into(),
            reason: "VK_ERROR_DEVICE_LOST".into(),
            at: 1700000000,
        };
        save_to(&file, &[entry.clone()]);
        let loaded = load_from(&file);
        assert_eq!(loaded, vec![entry]);
        assert!(loaded.iter().any(|f| f.driver == "drv-1"));
        assert!(!loaded.iter().any(|f| f.driver == "drv-2"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_backend_faults_block_a_gpu() {
        use transcribe_cpp::Error;
        assert!(is_device_fault(&Error::Backend("vk::DeviceLost".into())));
        for err in [
            Error::OutOfMemory("vram".into()),
            Error::InvalidArgument("bad".into()),
            Error::Unsupported("language".into()),
            Error::InputTooLong("40s".into()),
            Error::InputTooShort("0.1s".into()),
            Error::ModelLoad("corrupt gguf".into()),
            Error::ModelFileNotFound("x".into()),
            Error::Busy("stream".into()),
            Error::Aborted { message: "cancel".into(), partial: None },
            Error::OutputTruncated { message: "budget".into(), partial: None },
            Error::OutputRepetition { message: "loop".into(), partial: None },
        ] {
            assert!(!is_device_fault(&err), "{err} must not block the GPU");
        }
    }

    #[test]
    fn driver_signature_tracks_only_the_failed_adapter_and_its_driver_version() {
        let nvidia = |version: &str| AdapterInfo {
            name: "NVIDIA GeForce GTX 1660 Ti".into(),
            vendor: 0x10de,
            device: 0x2191,
            driver_version: Some(version.into()),
        };
        let intel = |version: &str| AdapterInfo {
            name: "Intel(R) UHD Graphics 630".into(),
            vendor: 0x8086,
            device: 0x3e9b,
            driver_version: Some(version.into()),
        };
        let key = device_key("NVIDIA GeForce GTX 1660 Ti", "Vulkan");
        let before = driver_signature_for(&key, &[nvidia("31.0.15.5222"), intel("1.0")]);
        assert_eq!(before, "10de:2191:31.0.15.5222");
        // Another adapter changing (or disappearing) keeps the block in place.
        assert_eq!(driver_signature_for(&key, &[nvidia("31.0.15.5222"), intel("2.0")]), before);
        assert_eq!(driver_signature_for(&key, &[nvidia("31.0.15.5222")]), before);
        // Updating the failed GPU's own driver lifts it.
        assert_ne!(driver_signature_for(&key, &[nvidia("32.0.15.6094"), intel("1.0")]), before);
        // Vulkan names can carry extra suffixes; containment still matches.
        let suffixed = device_key("NVIDIA GeForce GTX 1660 Ti with Max-Q Design", "vulkan");
        assert_eq!(
            driver_signature_for(&suffixed, &[AdapterInfo { name: "NVIDIA GeForce GTX 1660 Ti with Max-Q Design".into(), ..nvidia("1") }]),
            "10de:2191:1"
        );
        assert_eq!(driver_signature_for(&key, &[]), "unknown");
        assert_eq!(format_driver_version(0x001f_0000_000f_1466), "31.0.15.5222");
    }
}
