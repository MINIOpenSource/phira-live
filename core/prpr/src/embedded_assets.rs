use once_cell::sync::OnceCell;
use std::collections::HashMap;
use std::path::PathBuf;

static EMBEDDED_MAP: OnceCell<HashMap<String, Vec<u8>>> = OnceCell::new();

/// Parse a flat archive packed as repeated `[u32_le path_len][path_utf8][u32_le data_len][data]`
/// after zstd decompression, and register it with both `prpr` and `miniquad::fs`.
pub fn register_embedded_pack(raw_pack: Vec<u8>) {
    let mut map = HashMap::new();
    let mut pos = 0usize;
    let len = raw_pack.len();
    while pos + 4 <= len {
        let path_len = u32::from_le_bytes(raw_pack[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        if pos + path_len + 4 > len {
            break;
        }
        let path = String::from_utf8_lossy(&raw_pack[pos..pos + path_len]).replace('\\', "/");
        pos += path_len;
        let data_len = u32::from_le_bytes(raw_pack[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        if pos + data_len > len {
            break;
        }
        let data = raw_pack[pos..pos + data_len].to_vec();
        pos += data_len;
        map.insert(path, data);
    }
    let _ = EMBEDDED_MAP.set(map);
    #[cfg(not(any(
        target_arch = "wasm32",
        target_os = "android",
        target_os = "ios",
        target_env = "ohos"
    )))]
    miniquad::fs::set_embedded_loader(load_embedded_only);
}

pub fn load_embedded_only(rel_path: &str) -> Option<Vec<u8>> {
    let norm = rel_path.replace('\\', "/");
    let key = norm
        .strip_prefix("assets/")
        .or_else(|| norm.strip_prefix("./assets/"))
        .unwrap_or(&norm);
    EMBEDDED_MAP.get()?.get(key).cloned()
}

/// Read an asset from embedded single-file pack first, then fall back to disk (`assets/<rel>`).
pub fn read_asset(rel_path: &str) -> Option<Vec<u8>> {
    if let Some(bytes) = load_embedded_only(rel_path) {
        return Some(bytes);
    }
    let candidates = [
        PathBuf::from("assets").join(rel_path),
        PathBuf::from(rel_path),
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("assets").join(rel_path)))
            .unwrap_or_default(),
    ];
    candidates.iter().find_map(|p| {
        if p.as_os_str().is_empty() {
            None
        } else {
            std::fs::read(p).ok()
        }
    })
}

/// Resolve the per-role desktop runtime data directory:
/// - Windows: `%APPDATA%\PhiraLive\<role>` (fallback `%USERPROFILE%\.phira-live\<role>`)
/// - Other desktops: `~/.phira-live/<role>`
pub fn desktop_app_dir(role: &str) -> PathBuf {
    if let Some(override_dir) = std::env::var_os("PHIRA_LIVE_DATA_DIR") {
        let p = PathBuf::from(override_dir).join(role);
        let _ = std::fs::create_dir_all(&p);
        return p;
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let p = PathBuf::from(appdata).join("PhiraLive").join(role);
            let _ = std::fs::create_dir_all(&p);
            return p;
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            let p = PathBuf::from(profile).join(".phira-live").join(role);
            let _ = std::fs::create_dir_all(&p);
            return p;
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let p = PathBuf::from(home).join(".phira-live").join(role);
            let _ = std::fs::create_dir_all(&p);
            return p;
        }
    }
    let fallback = PathBuf::from(format!("phira-live-{role}"));
    let _ = std::fs::create_dir_all(&fallback);
    fallback
}
