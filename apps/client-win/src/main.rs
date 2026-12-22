#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

static EMBEDDED_ASSETS_ZST: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/client_assets.zst"));

fn main() {
    if let Ok(raw) = zstd::stream::decode_all(EMBEDDED_ASSETS_ZST) {
        prpr::embedded_assets::register_embedded_pack(raw);
    }
    phira::quad_main();
}
