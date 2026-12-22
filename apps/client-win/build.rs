use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let assets_dir = manifest_dir.join("..").join("..").join("assets");
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let out_path = out_dir.join("client_assets.zst");

    println!("cargo:rerun-if-changed={}", assets_dir.display());

    let mut raw = Vec::with_capacity(64 * 1024 * 1024);
    for entry in WalkDir::new(&assets_dir).into_iter().filter_map(|e| e.ok()) {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let rel = path
            .strip_prefix(&assets_dir)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if rel.ends_with(".bak") {
            continue;
        }
        let data = std::fs::read(path).expect("read asset");
        raw.extend_from_slice(&(rel.len() as u32).to_le_bytes());
        raw.extend_from_slice(rel.as_bytes());
        raw.extend_from_slice(&(data.len() as u32).to_le_bytes());
        raw.extend_from_slice(&data);
    }

    let compressed = zstd::bulk::compress(&raw, 6).expect("zstd compress client assets");
    let mut f = File::create(&out_path).expect("create client_assets.zst");
    f.write_all(&compressed).expect("write client_assets.zst");
    let _ = Path::new(&out_path);

    embed_windows_icon(&assets_dir, &out_dir);
}

fn embed_windows_icon(assets_dir: &Path, out_dir: &Path) {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let ico = assets_dir.join("icon.ico");
    if !ico.exists() {
        return;
    }
    println!("cargo:rerun-if-changed={}", ico.display());
    let rc_path = out_dir.join("app.rc");
    let res_path = out_dir.join("app.res");
    let ico_esc = ico.to_string_lossy().replace('\\', "/");
    std::fs::write(&rc_path, format!("1 ICON \"{ico_esc}\"\r\n")).expect("write app.rc");

    let rc_bin = find_rc_exe();
    if let Some(rc) = rc_bin {
        let status = std::process::Command::new(rc)
            .args(["/nologo", "/fo"])
            .arg(&res_path)
            .arg(&rc_path)
            .status();
        if let Ok(s) = status {
            if s.success() && res_path.exists() {
                println!("cargo:rustc-link-arg={}", res_path.display());
            }
        }
    }
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(status) = std::process::Command::new("rc.exe").arg("/?").output() {
        if status.status.success() || !status.stdout.is_empty() || !status.stderr.is_empty() {
            return Some(PathBuf::from("rc.exe"));
        }
    }
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut best: Option<PathBuf> = None;
    if let Ok(entries) = std::fs::read_dir(kits) {
        for entry in entries.flatten() {
            let cand = entry.path().join("x64").join("rc.exe");
            if cand.exists() && best.as_ref().is_none_or(|b| cand > *b) {
                best = Some(cand);
            }
        }
    }
    best
}
