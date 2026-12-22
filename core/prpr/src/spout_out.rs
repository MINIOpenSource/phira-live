//! Zero-copy Windows Spout2 GPU compositor & transmitter for Phira Live:
//! - Composites offscreen 2x-SSAA PL (2348x1760), PLT (3072x400), and PLM (724x1760)
//!   on the GPU into a unified 3072x2160 broadcast canvas (`"PhiraLive"`).
//! - Optionally switches live to 3 independent Spout2 senders (`"PhiraLive-PL"`,
//!   `"PhiraLive-PLT"`, `"PhiraLive-PLM"`).
//! - Uses Direct3D 11 DXGI shared `B8G8R8A8_UNORM` textures + `WGL_NV_DX_interop2`
//!   for zero-CPU-readback sharing directly into OBS (`obs-spout2-plugin`).

use macroquad::prelude::*;
use once_cell::sync::OnceCell;
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering},
    Mutex,
};
use std::time::{Duration, Instant};

pub const SPOUT_TARGET_FPS: u32 = 60;
const SPOUT_FRAME_INTERVAL: Duration = Duration::from_nanos(16_666_667); // 60.000 Hz exact

pub const COMP_W: u32 = 3072;
pub const COMP_H: u32 = 2160;
pub const PL_W: u32 = 2348;
pub const PL_H: u32 = 1760;
pub const PLT_W: u32 = 3072;
pub const PLT_H: u32 = 400;
pub const PLM_W: u32 = 724;
pub const PLM_H: u32 = 1760;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SpoutTopology {
    /// Pre-composited single 3072x2160 Spout2 stream `"PhiraLive"` (Recommended default)
    Composite = 0,
    /// 3 separate Spout2 streams: `"PhiraLive-PL"`, `"PhiraLive-PLT"`, `"PhiraLive-PLM"`
    SplitThree = 1,
}

static TOPOLOGY: AtomicU8 = AtomicU8::new(0);
static INTEROP_ACTIVE: AtomicBool = AtomicBool::new(false);
static SPOUT_READY: AtomicBool = AtomicBool::new(false);
static SPOUT_CLOCK_STARTED: AtomicBool = AtomicBool::new(false);
static SPOUT_CLOCK_TICK: AtomicU64 = AtomicU64::new(1);
static SPOUT_MEASURED_FPS: AtomicU32 = AtomicU32::new(60);
static STATUS_TEXT: OnceCell<Mutex<String>> = OnceCell::new();

pub fn get_spout_fps() -> u32 {
    SPOUT_MEASURED_FPS.load(Ordering::Relaxed)
}

/// Returns `true` whenever the independent 60.000 Hz Spout2 clock has advanced since `last_seen`.
pub fn take_spout_60fps_tick(last_seen: &mut u64) -> bool {
    let cur = SPOUT_CLOCK_TICK.load(Ordering::Acquire);
    if cur != *last_seen {
        *last_seen = cur;
        true
    } else {
        false
    }
}

/// Starts the independent drift-free 60.000 Hz pacing timer thread for Spout2 output.
pub fn ensure_spout_clock_started() {
    if SPOUT_CLOCK_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("phira-spout-60fps-clock".to_string())
        .spawn(|| {
            #[cfg(windows)]
            {
                #[link(name = "winmm")]
                extern "system" {
                    fn timeBeginPeriod(u_period: u32) -> u32;
                }
                unsafe {
                    timeBeginPeriod(1);
                }
            }
            let mut next_deadline = Instant::now() + SPOUT_FRAME_INTERVAL;
            loop {
                let now = Instant::now();
                if now < next_deadline {
                    let rem = next_deadline - now;
                    if rem > Duration::from_millis(2) {
                        std::thread::sleep(rem - Duration::from_millis(2));
                    } else if rem > Duration::from_micros(250) {
                        std::thread::yield_now();
                    } else {
                        std::hint::spin_loop();
                    }
                    continue;
                }
                SPOUT_CLOCK_TICK.fetch_add(1, Ordering::Release);
                next_deadline += SPOUT_FRAME_INTERVAL;
                // Catch up cleanly if the OS paused the process (e.g. sleep/hibernate)
                let after = Instant::now();
                if after > next_deadline + Duration::from_millis(100) {
                    next_deadline = after + SPOUT_FRAME_INTERVAL;
                }
            }
        });
}

pub fn get_topology() -> SpoutTopology {
    if TOPOLOGY.load(Ordering::Relaxed) == 1 {
        SpoutTopology::SplitThree
    } else {
        SpoutTopology::Composite
    }
}

pub fn set_topology(mode: SpoutTopology) {
    TOPOLOGY.store(mode as u8, Ordering::SeqCst);
}

pub fn is_spout_ready() -> bool {
    SPOUT_READY.load(Ordering::Relaxed)
}

pub fn is_gpu_interop_active() -> bool {
    INTEROP_ACTIVE.load(Ordering::Relaxed)
}

pub fn get_status_label() -> String {
    STATUS_TEXT
        .get()
        .and_then(|c| c.lock().ok().map(|g| g.clone()))
        .unwrap_or_else(|| "Spout2 初始化中...".to_string())
}

fn set_status_label(s: impl Into<String>) {
    let cell = STATUS_TEXT.get_or_init(|| Mutex::new(String::new()));
    if let Ok(mut g) = cell.lock() {
        *g = s.into();
    }
}

#[cfg(not(windows))]
pub struct BroadcastCompositor;

#[cfg(not(windows))]
impl BroadcastCompositor {
    pub fn new() -> Self {
        ensure_spout_clock_started();
        Self
    }
    pub fn preview_texture(&self) -> Option<Texture2D> {
        None
    }
    pub fn composite_and_publish(&mut self, pl_ssaa_tex: Texture2D) -> Texture2D {
        pl_ssaa_tex
    }
}

#[cfg(windows)]
mod win_spout {
    use super::*;
    use miniquad::gl::*;
    use std::ffi::{c_void, CString};
    use std::ptr::{null, null_mut};
    use windows::{
        core::Interface,
        Win32::{
            Foundation::HMODULE,
            Graphics::{
                Direct3D::{
                    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0,
                    D3D_FEATURE_LEVEL_11_1,
                },
                Direct3D11::{
                    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
                    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_RESOURCE_MISC_SHARED,
                    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
                },
                Dxgi::{
                    Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
                    CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory1, IDXGIResource,
                },
            },
        },
    };

    const GL_BGRA_EXT: u32 = 0x80E1;
    const WGL_ACCESS_READ_WRITE_NV: u32 = 0x0001;
    const WGL_ACCESS_WRITE_DISCARD_NV: u32 = 0x0002;

    const PAGE_READWRITE: u32 = 0x04;
    const FILE_MAP_ALL_ACCESS: u32 = 0x000F_001F;
    const INVALID_HANDLE: *mut c_void = -1isize as *mut c_void;
    const SPOUT_NAME_LEN: usize = 256;
    const DEFAULT_MAX_SENDERS: usize = 64;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SharedTextureInfo {
        share_handle: u32,
        width: u32,
        height: u32,
        format: u32,
        usage: u32,
        description: [u8; 256],
        partner_id: u32,
    }

    const _: [(); 280] = [(); std::mem::size_of::<SharedTextureInfo>()];

    #[repr(C)]
    struct MemoryBasicInfo {
        base_address: *mut c_void,
        allocation_base: *mut c_void,
        allocation_protect: u32,
        partition_id: u16,
        region_size: usize,
        state: u32,
        protect: u32,
        type_: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileMappingA(
            file: *mut c_void,
            sec: *mut c_void,
            protect: u32,
            max_hi: u32,
            max_lo: u32,
            name: *const u8,
        ) -> *mut c_void;
        fn OpenFileMappingA(access: u32, inherit: i32, name: *const u8) -> *mut c_void;
        fn MapViewOfFile(
            map: *mut c_void,
            access: u32,
            off_hi: u32,
            off_lo: u32,
            bytes: usize,
        ) -> *mut c_void;
        fn UnmapViewOfFile(addr: *const c_void) -> i32;
        fn VirtualQuery(
            addr: *const c_void,
            buf: *mut MemoryBasicInfo,
            len: usize,
        ) -> usize;
        fn CreateMutexA(sec: *mut c_void, initial: i32, name: *const u8) -> *mut c_void;
        fn WaitForSingleObject(handle: *mut c_void, ms: u32) -> u32;
        fn ReleaseMutex(handle: *mut c_void) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn LoadLibraryA(name: *const u8) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }

    type FnWglGetProcAddress = unsafe extern "system" fn(*const u8) -> *mut c_void;
    type FnWglDXOpenDeviceNV = unsafe extern "system" fn(*mut c_void) -> *mut c_void;
    type FnWglDXCloseDeviceNV = unsafe extern "system" fn(*mut c_void) -> i32;
    type FnWglDXRegisterObjectNV =
        unsafe extern "system" fn(*mut c_void, *mut c_void, u32, u32, u32) -> *mut c_void;
    type FnWglDXUnregisterObjectNV =
        unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32;
    type FnWglDXLockObjectsNV =
        unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> i32;
    type FnWglDXUnlockObjectsNV =
        unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> i32;

    #[derive(Clone, Copy)]
    struct WglDxFuncs {
        open_device: FnWglDXOpenDeviceNV,
        close_device: FnWglDXCloseDeviceNV,
        register_obj: FnWglDXRegisterObjectNV,
        unregister_obj: FnWglDXUnregisterObjectNV,
        lock_objs: FnWglDXLockObjectsNV,
        unlock_objs: FnWglDXUnlockObjectsNV,
    }

    impl WglDxFuncs {
        unsafe fn load() -> Option<Self> {
            let ogl = LoadLibraryA(b"opengl32.dll\0".as_ptr());
            if ogl.is_null() {
                return None;
            }
            let get_proc_raw = GetProcAddress(ogl, b"wglGetProcAddress\0".as_ptr());
            if get_proc_raw.is_null() {
                return None;
            }
            let wgl_get: FnWglGetProcAddress = std::mem::transmute(get_proc_raw);
            let load_fn = |name: &[u8]| -> Option<*mut c_void> {
                let p = wgl_get(name.as_ptr());
                let addr = p as usize;
                if addr == 0 || addr == 1 || addr == 2 || addr == 3 || addr == usize::MAX {
                    None
                } else {
                    Some(p)
                }
            };
            Some(Self {
                open_device: std::mem::transmute(load_fn(b"wglDXOpenDeviceNV\0")?),
                close_device: std::mem::transmute(load_fn(b"wglDXCloseDeviceNV\0")?),
                register_obj: std::mem::transmute(load_fn(b"wglDXRegisterObjectNV\0")?),
                unregister_obj: std::mem::transmute(load_fn(b"wglDXUnregisterObjectNV\0")?),
                lock_objs: std::mem::transmute(load_fn(b"wglDXLockObjectsNV\0")?),
                unlock_objs: std::mem::transmute(load_fn(b"wglDXUnlockObjectsNV\0")?),
            })
        }
    }

    struct MutexGuard(*mut c_void);
    impl MutexGuard {
        unsafe fn lock(name_c: &[u8]) -> Self {
            let mtx = CreateMutexA(null_mut(), 0, name_c.as_ptr());
            if !mtx.is_null() {
                WaitForSingleObject(mtx, 100);
            }
            Self(mtx)
        }
    }
    impl Drop for MutexGuard {
        fn drop(&mut self) {
            unsafe {
                if !self.0.is_null() {
                    ReleaseMutex(self.0);
                    CloseHandle(self.0);
                }
            }
        }
    }

    /// Persistent handle to `"SpoutSenderNames"` & `"SpoutSenderActive"` so our mappings
    /// remain alive even if Phira Live starts before OBS is opened.
    struct GlobalSpoutRegistry {
        names_map: *mut c_void,
        active_map: *mut c_void,
    }

    unsafe impl Send for GlobalSpoutRegistry {}
    unsafe impl Sync for GlobalSpoutRegistry {}

    static GLOBAL_REG: OnceCell<Mutex<GlobalSpoutRegistry>> = OnceCell::new();

    unsafe fn ensure_global_maps() -> &'static Mutex<GlobalSpoutRegistry> {
        GLOBAL_REG.get_or_init(|| {
            let names_map = {
                let existing = OpenFileMappingA(
                    FILE_MAP_ALL_ACCESS,
                    0,
                    b"SpoutSenderNames\0".as_ptr(),
                );
                if !existing.is_null() {
                    existing
                } else {
                    let h = CreateFileMappingA(
                        INVALID_HANDLE,
                        null_mut(),
                        PAGE_READWRITE,
                        0,
                        (DEFAULT_MAX_SENDERS * SPOUT_NAME_LEN) as u32,
                        b"SpoutSenderNames\0".as_ptr(),
                    );
                    if !h.is_null() {
                        let ptr = MapViewOfFile(h, FILE_MAP_ALL_ACCESS, 0, 0, 0) as *mut u8;
                        if !ptr.is_null() {
                            std::ptr::write_bytes(ptr, 0, DEFAULT_MAX_SENDERS * SPOUT_NAME_LEN);
                            UnmapViewOfFile(ptr as *const c_void);
                        }
                    }
                    h
                }
            };
            let active_map = {
                let existing = OpenFileMappingA(
                    FILE_MAP_ALL_ACCESS,
                    0,
                    b"SpoutSenderActive\0".as_ptr(),
                );
                if !existing.is_null() {
                    existing
                } else {
                    let h = CreateFileMappingA(
                        INVALID_HANDLE,
                        null_mut(),
                        PAGE_READWRITE,
                        0,
                        SPOUT_NAME_LEN as u32,
                        b"SpoutSenderActive\0".as_ptr(),
                    );
                    if !h.is_null() {
                        let ptr = MapViewOfFile(h, FILE_MAP_ALL_ACCESS, 0, 0, SPOUT_NAME_LEN) as *mut u8;
                        if !ptr.is_null() {
                            std::ptr::write_bytes(ptr, 0, SPOUT_NAME_LEN);
                            UnmapViewOfFile(ptr as *const c_void);
                        }
                    }
                    h
                }
            };
            Mutex::new(GlobalSpoutRegistry {
                names_map,
                active_map,
            })
        })
    }

    fn write_fixed_cstr(dst: &mut [u8], s: &str) {
        dst.fill(0);
        let bytes = s.as_bytes();
        let n = bytes.len().min(dst.len().saturating_sub(1));
        dst[..n].copy_from_slice(&bytes[..n]);
    }

    fn read_fixed_cstr(src: &[u8]) -> &[u8] {
        let end = src.iter().position(|&b| b == 0).unwrap_or(src.len());
        &src[..end]
    }

    unsafe fn register_spout_sender_name(sender_name: &str, make_active: bool) {
        let reg_lock = ensure_global_maps();
        let Ok(reg) = reg_lock.lock() else {
            return;
        };
        let _mtx = MutexGuard::lock(b"SpoutSenderNames_mutex\0");
        if !reg.names_map.is_null() {
            let base = MapViewOfFile(reg.names_map, FILE_MAP_ALL_ACCESS, 0, 0, 0) as *mut u8;
            if !base.is_null() {
                let mut mbi: MemoryBasicInfo = std::mem::zeroed();
                let q = VirtualQuery(
                    base as *const c_void,
                    &mut mbi,
                    std::mem::size_of::<MemoryBasicInfo>(),
                );
                let max_slots = if q > 0 && mbi.region_size >= SPOUT_NAME_LEN {
                    mbi.region_size / SPOUT_NAME_LEN
                } else {
                    DEFAULT_MAX_SENDERS
                };
                let slice = std::slice::from_raw_parts_mut(base, max_slots * SPOUT_NAME_LEN);
                let target = sender_name.as_bytes();
                let mut already = false;
                let mut empty_idx = None;
                for i in 0..max_slots {
                    let slot = &slice[i * SPOUT_NAME_LEN..(i + 1) * SPOUT_NAME_LEN];
                    if slot[0] == 0 {
                        if empty_idx.is_none() {
                            empty_idx = Some(i);
                        }
                        break;
                    }
                    if read_fixed_cstr(slot) == target {
                        already = true;
                        break;
                    }
                }
                if !already {
                    if let Some(idx) = empty_idx {
                        let slot = &mut slice[idx * SPOUT_NAME_LEN..(idx + 1) * SPOUT_NAME_LEN];
                        write_fixed_cstr(slot, sender_name);
                    }
                }
                UnmapViewOfFile(base as *const c_void);
            }
        }
        if make_active && !reg.active_map.is_null() {
            let ptr = MapViewOfFile(reg.active_map, FILE_MAP_ALL_ACCESS, 0, 0, SPOUT_NAME_LEN)
                as *mut u8;
            if !ptr.is_null() {
                let slot = std::slice::from_raw_parts_mut(ptr, SPOUT_NAME_LEN);
                write_fixed_cstr(slot, sender_name);
                UnmapViewOfFile(ptr as *const c_void);
            }
        }
    }

    unsafe fn unregister_spout_sender_name(sender_name: &str) {
        let Some(reg_lock) = GLOBAL_REG.get() else {
            return;
        };
        let Ok(reg) = reg_lock.lock() else {
            return;
        };
        let _mtx = MutexGuard::lock(b"SpoutSenderNames_mutex\0");
        if !reg.names_map.is_null() {
            let base = MapViewOfFile(reg.names_map, FILE_MAP_ALL_ACCESS, 0, 0, 0) as *mut u8;
            if !base.is_null() {
                let mut mbi: MemoryBasicInfo = std::mem::zeroed();
                let q = VirtualQuery(
                    base as *const c_void,
                    &mut mbi,
                    std::mem::size_of::<MemoryBasicInfo>(),
                );
                let max_slots = if q > 0 && mbi.region_size >= SPOUT_NAME_LEN {
                    mbi.region_size / SPOUT_NAME_LEN
                } else {
                    DEFAULT_MAX_SENDERS
                };
                let slice = std::slice::from_raw_parts_mut(base, max_slots * SPOUT_NAME_LEN);
                let target = sender_name.as_bytes();
                // Compact contiguous non-empty names so Spout2's scan-until-null invariant holds!
                let mut kept: Vec<[u8; SPOUT_NAME_LEN]> = Vec::new();
                for i in 0..max_slots {
                    let slot = &slice[i * SPOUT_NAME_LEN..(i + 1) * SPOUT_NAME_LEN];
                    if slot[0] == 0 {
                        break;
                    }
                    if read_fixed_cstr(slot) != target {
                        let mut arr = [0u8; SPOUT_NAME_LEN];
                        arr.copy_from_slice(slot);
                        kept.push(arr);
                    }
                }
                slice.fill(0);
                for (i, arr) in kept.iter().enumerate() {
                    slice[i * SPOUT_NAME_LEN..(i + 1) * SPOUT_NAME_LEN].copy_from_slice(arr);
                }
                UnmapViewOfFile(base as *const c_void);
            }
        }
        if !reg.active_map.is_null() {
            let ptr = MapViewOfFile(reg.active_map, FILE_MAP_ALL_ACCESS, 0, 0, SPOUT_NAME_LEN)
                as *mut u8;
            if !ptr.is_null() {
                let slot = std::slice::from_raw_parts_mut(ptr, SPOUT_NAME_LEN);
                if read_fixed_cstr(slot) == sender_name.as_bytes() {
                    slot.fill(0);
                }
                UnmapViewOfFile(ptr as *const c_void);
            }
        }
    }

    struct SpoutDeviceCtx {
        d3d_dev: ID3D11Device,
        d3d_ctx: ID3D11DeviceContext,
        wgl: Option<WglDxFuncs>,
        interop_dev: *mut c_void,
    }

    impl SpoutDeviceCtx {
        unsafe fn init() -> Option<Self> {
            let wgl = WglDxFuncs::load();
            let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];

            // First try enumerating DXGI hardware adapters to find the exact GPU bound to OpenGL
            if let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() {
                for idx in 0..8 {
                    let Ok(adapter1) = factory.EnumAdapters1(idx) else {
                        break;
                    };
                    let Ok(adapter) = adapter1.cast::<IDXGIAdapter>() else {
                        continue;
                    };
                    let mut dev_opt: Option<ID3D11Device> = None;
                    let mut ctx_opt: Option<ID3D11DeviceContext> = None;
                    if D3D11CreateDevice(
                        &adapter,
                        D3D_DRIVER_TYPE_UNKNOWN,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        Some(&levels),
                        D3D11_SDK_VERSION,
                        Some(&mut dev_opt),
                        None,
                        Some(&mut ctx_opt),
                    )
                    .is_ok()
                    {
                        if let (Some(dev), Some(ctx)) = (dev_opt, ctx_opt) {
                            if let Some(funcs) = wgl {
                                let h_dev = (funcs.open_device)(dev.as_raw());
                                if !h_dev.is_null() {
                                    return Some(Self {
                                        d3d_dev: dev,
                                        d3d_ctx: ctx,
                                        wgl: Some(funcs),
                                        interop_dev: h_dev,
                                    });
                                }
                            }
                        }
                    }
                }
            }

            // Fallback: default hardware D3D11 device (with or without WGL interop)
            let mut dev_opt: Option<ID3D11Device> = None;
            let mut ctx_opt: Option<ID3D11DeviceContext> = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut dev_opt),
                None,
                Some(&mut ctx_opt),
            )
            .ok()?;
            let d3d_dev = dev_opt?;
            let d3d_ctx = ctx_opt?;
            let interop_dev = wgl
                .map(|f| (f.open_device)(d3d_dev.as_raw()))
                .unwrap_or(null_mut());
            Some(Self {
                d3d_dev,
                d3d_ctx,
                wgl,
                interop_dev,
            })
        }
    }

    impl Drop for SpoutDeviceCtx {
        fn drop(&mut self) {
            unsafe {
                if !self.interop_dev.is_null() {
                    if let Some(wgl) = self.wgl {
                        (wgl.close_device)(self.interop_dev);
                    }
                }
            }
        }
    }

    struct SpoutSenderSlot {
        name: String,
        w: u32,
        h: u32,
        d3d_tex: ID3D11Texture2D,
        info_map: *mut c_void,
        interop_obj: *mut c_void,
        gl_tex: u32,
        gl_fbo: u32,
        fbo_attached: bool,
        cpu_staging: Vec<u8>,
    }

    impl SpoutSenderSlot {
        unsafe fn create(
            ctx: &SpoutDeviceCtx,
            name: &str,
            w: u32,
            h: u32,
            make_active: bool,
        ) -> Option<Self> {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
            };
            let mut tex_opt: Option<ID3D11Texture2D> = None;
            ctx.d3d_dev
                .CreateTexture2D(&desc, None, Some(&mut tex_opt))
                .ok()?;
            let d3d_tex = tex_opt?;
            let dxgi_res: IDXGIResource = d3d_tex.cast().ok()?;
            let share_handle = dxgi_res.GetSharedHandle().ok()?;

            let name_c = CString::new(name).ok()?;
            let mtx_name = CString::new(format!("{name}_mutex")).ok()?;
            let _guard = MutexGuard::lock(mtx_name.as_bytes_with_nul());
            let info_map = CreateFileMappingA(
                INVALID_HANDLE,
                null_mut(),
                PAGE_READWRITE,
                0,
                std::mem::size_of::<SharedTextureInfo>() as u32,
                name_c.as_bytes_with_nul().as_ptr(),
            );
            if info_map.is_null() {
                return None;
            }
            let view = MapViewOfFile(
                info_map,
                FILE_MAP_ALL_ACCESS,
                0,
                0,
                std::mem::size_of::<SharedTextureInfo>(),
            ) as *mut SharedTextureInfo;
            if view.is_null() {
                CloseHandle(info_map);
                return None;
            }
            let mut description = [0u8; 256];
            let exe_desc = std::env::current_exe()
                .ok()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Phira Live Spout2".to_string());
            write_fixed_cstr(&mut description, &exe_desc);
            *view = SharedTextureInfo {
                share_handle: share_handle.0 as usize as u32,
                width: w,
                height: h,
                format: DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32, // 87
                usage: 0,
                description,
                partner_id: 0,
            };
            UnmapViewOfFile(view as *const c_void);

            register_spout_sender_name(name, make_active);

            let mut gl_tex = 0u32;
            let mut gl_fbo = 0u32;
            let mut interop_obj = null_mut();
            if !ctx.interop_dev.is_null() {
                if let Some(wgl) = ctx.wgl {
                    glGenTextures(1, &mut gl_tex);
                    glGenFramebuffers(1, &mut gl_fbo);
                    interop_obj = (wgl.register_obj)(
                        ctx.interop_dev,
                        d3d_tex.as_raw(),
                        gl_tex,
                        GL_TEXTURE_2D,
                        WGL_ACCESS_WRITE_DISCARD_NV,
                    );
                    if interop_obj.is_null() {
                        interop_obj = (wgl.register_obj)(
                            ctx.interop_dev,
                            d3d_tex.as_raw(),
                            gl_tex,
                            GL_TEXTURE_2D,
                            WGL_ACCESS_READ_WRITE_NV,
                        );
                    }
                    if interop_obj.is_null() {
                        glDeleteFramebuffers(1, &gl_fbo);
                        glDeleteTextures(1, &gl_tex);
                        gl_fbo = 0;
                        gl_tex = 0;
                    }
                }
            }

            Some(Self {
                name: name.to_string(),
                w,
                h,
                d3d_tex,
                info_map,
                interop_obj,
                gl_tex,
                gl_fbo,
                fbo_attached: false,
                cpu_staging: Vec::new(),
            })
        }

        /// Copies `src_fbo` (`sx0, sy0 -> sx1, sy1`) into the shared Spout2 D3D11 texture.
        #[allow(clippy::too_many_arguments)]
        unsafe fn submit_from_fbo(
            &mut self,
            ctx: &SpoutDeviceCtx,
            src_fbo: u32,
            sx0: i32,
            sy0: i32,
            sx1: i32,
            sy1: i32,
            filter: u32,
        ) {
            if !self.interop_obj.is_null() && !ctx.interop_dev.is_null() {
                if let Some(wgl) = ctx.wgl {
                    let mut obj = self.interop_obj;
                    if (wgl.lock_objs)(ctx.interop_dev, 1, &mut obj) != 0 {
                        if !self.fbo_attached {
                            glBindFramebuffer(GL_DRAW_FRAMEBUFFER, self.gl_fbo);
                            glFramebufferTexture2D(
                                GL_DRAW_FRAMEBUFFER,
                                GL_COLOR_ATTACHMENT0,
                                GL_TEXTURE_2D,
                                self.gl_tex,
                                0,
                            );
                            self.fbo_attached = true;
                        }
                        glBindFramebuffer(GL_READ_FRAMEBUFFER, src_fbo);
                        glBindFramebuffer(GL_DRAW_FRAMEBUFFER, self.gl_fbo);
                        glBlitFramebuffer(
                            sx0,
                            sy0,
                            sx1,
                            sy1,
                            0,
                            0,
                            self.w as i32,
                            self.h as i32,
                            GL_COLOR_BUFFER_BIT,
                            filter,
                        );
                        glBindFramebuffer(GL_FRAMEBUFFER, 0);
                        (wgl.unlock_objs)(ctx.interop_dev, 1, &mut obj);
                        return;
                    }
                }
            }

            // Fallback path if WGL_NV_DX_interop2 is absent on unusual drivers
            let need_bytes = (self.w * self.h * 4) as usize;
            if self.cpu_staging.len() != need_bytes {
                self.cpu_staging.resize(need_bytes, 0);
            }
            glBindFramebuffer(GL_READ_FRAMEBUFFER, src_fbo);
            glReadPixels(
                0,
                0,
                self.w as i32,
                self.h as i32,
                GL_BGRA_EXT,
                GL_UNSIGNED_BYTE,
                self.cpu_staging.as_mut_ptr() as *mut c_void,
            );
            glBindFramebuffer(GL_READ_FRAMEBUFFER, 0);
            ctx.d3d_ctx.UpdateSubresource(
                &self.d3d_tex,
                0,
                None,
                self.cpu_staging.as_ptr() as *const c_void,
                self.w * 4,
                need_bytes as u32,
            );
        }

        unsafe fn destroy(&mut self, ctx: Option<&SpoutDeviceCtx>) {
            unregister_spout_sender_name(&self.name);
            if !self.interop_obj.is_null() {
                if let Some(c) = ctx {
                    if !c.interop_dev.is_null() {
                        if let Some(wgl) = c.wgl {
                            (wgl.unregister_obj)(c.interop_dev, self.interop_obj);
                        }
                    }
                }
                self.interop_obj = null_mut();
            }
            if self.gl_fbo != 0 {
                glDeleteFramebuffers(1, &self.gl_fbo);
                self.gl_fbo = 0;
            }
            if self.gl_tex != 0 {
                glDeleteTextures(1, &self.gl_tex);
                self.gl_tex = 0;
            }
            if !self.info_map.is_null() {
                CloseHandle(self.info_map);
                self.info_map = null_mut();
            }
        }
    }

    enum ActiveSpoutSenders {
        None,
        Composite(SpoutSenderSlot),
        Split {
            pl: SpoutSenderSlot,
            plt: SpoutSenderSlot,
            plm: SpoutSenderSlot,
        },
    }

    pub struct BroadcastCompositor {
        comp_tex: Texture2D,
        comp_fbo: u32,
        pl_read_fbo: u32,
        last_pl_gl_id: u32,
        plt_gl_tex: u32,
        plt_fbo: u32,
        last_plt_seq: u64,
        plm_gl_tex: u32,
        plm_fbo: u32,
        last_plm_seq: u64,
        dev_ctx: Option<SpoutDeviceCtx>,
        senders: ActiveSpoutSenders,
        cur_topology: SpoutTopology,
        fps_win_start: Instant,
        fps_win_frames: u32,
    }

    unsafe fn alloc_bgra_fbo_tex(w: u32, h: u32) -> (u32, u32) {
        let mut tex = 0u32;
        let mut fbo = 0u32;
        glGenTextures(1, &mut tex);
        glBindTexture(GL_TEXTURE_2D, tex);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR as i32);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR as i32);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE as i32);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE as i32);
        glTexImage2D(
            GL_TEXTURE_2D,
            0,
            GL_RGBA8 as i32,
            w as i32,
            h as i32,
            0,
            GL_BGRA_EXT,
            GL_UNSIGNED_BYTE,
            null(),
        );
        glGenFramebuffers(1, &mut fbo);
        glBindFramebuffer(GL_FRAMEBUFFER, fbo);
        glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, tex, 0);
        glClearColor(0.03, 0.04, 0.07, 1.0);
        glClear(GL_COLOR_BUFFER_BIT);
        glBindFramebuffer(GL_FRAMEBUFFER, 0);
        glBindTexture(GL_TEXTURE_2D, 0);
        (tex, fbo)
    }

    impl BroadcastCompositor {
        pub fn new() -> Self {
            ensure_spout_clock_started();
            unsafe {
                let mut mq_gl = get_internal_gl();
                mq_gl.flush();

                let comp_mq_tex = miniquad::Texture::new_render_texture(
                    mq_gl.quad_context,
                    miniquad::TextureParams {
                        width: COMP_W,
                        height: COMP_H,
                        format: miniquad::TextureFormat::RGBA8,
                        filter: FilterMode::Linear,
                        wrap: miniquad::TextureWrap::Clamp,
                    },
                );
                let comp_tex = Texture2D::from_miniquad_texture(comp_mq_tex);
                let comp_gl_id = comp_tex.raw_miniquad_texture_handle().gl_internal_id();

                let mut comp_fbo = 0u32;
                glGenFramebuffers(1, &mut comp_fbo);
                glBindFramebuffer(GL_FRAMEBUFFER, comp_fbo);
                glFramebufferTexture2D(
                    GL_FRAMEBUFFER,
                    GL_COLOR_ATTACHMENT0,
                    GL_TEXTURE_2D,
                    comp_gl_id,
                    0,
                );
                glClearColor(0.03, 0.04, 0.07, 1.0);
                glClear(GL_COLOR_BUFFER_BIT);

                let mut pl_read_fbo = 0u32;
                glGenFramebuffers(1, &mut pl_read_fbo);

                let (plt_gl_tex, plt_fbo) = alloc_bgra_fbo_tex(PLT_W, PLT_H);
                let (plm_gl_tex, plm_fbo) = alloc_bgra_fbo_tex(PLM_W, PLM_H);

                glBindFramebuffer(GL_FRAMEBUFFER, 0);
                glBindTexture(GL_TEXTURE_2D, 0);

                let dev_ctx = SpoutDeviceCtx::init();
                let mut this = Self {
                    comp_tex,
                    comp_fbo,
                    pl_read_fbo,
                    last_pl_gl_id: 0,
                    plt_gl_tex,
                    plt_fbo,
                    last_plt_seq: 0,
                    plm_gl_tex,
                    plm_fbo,
                    last_plm_seq: 0,
                    dev_ctx,
                    senders: ActiveSpoutSenders::None,
                    cur_topology: get_topology(),
                    fps_win_start: Instant::now(),
                    fps_win_frames: 0,
                };
                this.rebuild_senders(this.cur_topology);
                mq_gl.quad_gl.render_pass(None);
                mq_gl.quad_gl.viewport(None);
                this
            }
        }

        pub fn preview_texture(&self) -> Option<Texture2D> {
            Some(self.comp_tex)
        }

        unsafe fn teardown_senders(&mut self) {
            let ctx_ref = self.dev_ctx.as_ref();
            match &mut self.senders {
                ActiveSpoutSenders::None => {}
                ActiveSpoutSenders::Composite(s) => s.destroy(ctx_ref),
                ActiveSpoutSenders::Split { pl, plt, plm } => {
                    pl.destroy(ctx_ref);
                    plt.destroy(ctx_ref);
                    plm.destroy(ctx_ref);
                }
            }
            self.senders = ActiveSpoutSenders::None;
        }

        unsafe fn rebuild_senders(&mut self, topo: SpoutTopology) {
            self.teardown_senders();
            self.cur_topology = topo;
            let Some(ctx) = self.dev_ctx.as_ref() else {
                SPOUT_READY.store(false, Ordering::Relaxed);
                INTEROP_ACTIVE.store(false, Ordering::Relaxed);
                set_status_label("Spout2 未就绪 (D3D11 初始化失败)");
                return;
            };
            match topo {
                SpoutTopology::Composite => {
                    if let Some(slot) =
                        SpoutSenderSlot::create(ctx, "PhiraLive", COMP_W, COMP_H, true)
                    {
                        let gpu_direct = !slot.interop_obj.is_null();
                        INTEROP_ACTIVE.store(gpu_direct, Ordering::Relaxed);
                        SPOUT_READY.store(true, Ordering::Relaxed);
                        let tag = if gpu_direct { "GPU Direct" } else { "D3D11 Shared" };
                        set_status_label(format!("{tag} · PhiraLive (3072×2160)"));
                        self.senders = ActiveSpoutSenders::Composite(slot);
                    } else {
                        SPOUT_READY.store(false, Ordering::Relaxed);
                        set_status_label("Spout2 共享纹理创建失败");
                    }
                }
                SpoutTopology::SplitThree => {
                    let pl = SpoutSenderSlot::create(ctx, "PhiraLive-PL", PL_W, PL_H, true);
                    let plt = SpoutSenderSlot::create(ctx, "PhiraLive-PLT", PLT_W, PLT_H, false);
                    let plm = SpoutSenderSlot::create(ctx, "PhiraLive-PLM", PLM_W, PLM_H, false);
                    if let (Some(pl), Some(plt), Some(plm)) = (pl, plt, plm) {
                        let gpu_direct = !pl.interop_obj.is_null();
                        INTEROP_ACTIVE.store(gpu_direct, Ordering::Relaxed);
                        SPOUT_READY.store(true, Ordering::Relaxed);
                        let tag = if gpu_direct { "GPU Direct" } else { "D3D11 Shared" };
                        set_status_label(format!("{tag} · PhiraLive-PL / PLT / PLM"));
                        self.senders = ActiveSpoutSenders::Split { pl, plt, plm };
                    } else {
                        SPOUT_READY.store(false, Ordering::Relaxed);
                        set_status_label("Spout2 三路纹理创建失败");
                    }
                }
            }
        }

        pub fn composite_and_publish(&mut self, pl_ssaa_tex: Texture2D) -> Texture2D {
            unsafe {
                let mut mq_gl = get_internal_gl();
                mq_gl.flush();

                let wanted_topo = get_topology();
                let mut force_split_refresh = false;
                if wanted_topo != self.cur_topology {
                    self.rebuild_senders(wanted_topo);
                    force_split_refresh = true;
                }

                // 1. Upload offscreen PLT (3072x400) if a newer 2x-SSAA frame arrived
                let mut plt_dirty = force_split_refresh;
                if let Some((seq, buf)) = crate::track_window::latest_offscreen_bgra() {
                    if seq != self.last_plt_seq && buf.len() >= (PLT_W * PLT_H * 4) as usize {
                        self.last_plt_seq = seq;
                        plt_dirty = true;
                        glBindTexture(GL_TEXTURE_2D, self.plt_gl_tex);
                        glTexSubImage2D(
                            GL_TEXTURE_2D,
                            0,
                            0,
                            0,
                            PLT_W as i32,
                            PLT_H as i32,
                            GL_BGRA_EXT,
                            GL_UNSIGNED_BYTE,
                            buf.as_ptr() as *const c_void,
                        );
                    }
                }

                // 2. Upload offscreen PLM (724x1760) ONLY when its state digest changed
                let mut plm_dirty = force_split_refresh;
                if let Some((seq, buf)) = crate::meta_window::latest_offscreen_bgra() {
                    if seq != self.last_plm_seq && buf.len() >= (PLM_W * PLM_H * 4) as usize {
                        self.last_plm_seq = seq;
                        plm_dirty = true;
                        glBindTexture(GL_TEXTURE_2D, self.plm_gl_tex);
                        glTexSubImage2D(
                            GL_TEXTURE_2D,
                            0,
                            0,
                            0,
                            PLM_W as i32,
                            PLM_H as i32,
                            GL_BGRA_EXT,
                            GL_UNSIGNED_BYTE,
                            buf.as_ptr() as *const c_void,
                        );
                    }
                }
                glBindTexture(GL_TEXTURE_2D, 0);

                // 3. Bind PL 2x-SSAA texture (4696x3520) to pl_read_fbo
                let pl_gl_id = pl_ssaa_tex.raw_miniquad_texture_handle().gl_internal_id();
                let pl_src_w = pl_ssaa_tex.width().round() as i32;
                let pl_src_h = pl_ssaa_tex.height().round() as i32;
                if pl_gl_id != self.last_pl_gl_id {
                    self.last_pl_gl_id = pl_gl_id;
                    glBindFramebuffer(GL_READ_FRAMEBUFFER, self.pl_read_fbo);
                    glFramebufferTexture2D(
                        GL_READ_FRAMEBUFFER,
                        GL_COLOR_ATTACHMENT0,
                        GL_TEXTURE_2D,
                        pl_gl_id,
                        0,
                    );
                }

                // CRITICAL: disable GL_SCISSOR_TEST during FBO blits so Macroquad UI clips don't crop blits!
                mq_gl.quad_gl.scissor(None);
                glDisable(GL_SCISSOR_TEST);

                // 4. Composite unified 3072x2160 top-down canvas (used by BOTH Spout2 Composite & PLD Monitor!)
                glBindFramebuffer(GL_DRAW_FRAMEBUFFER, self.comp_fbo);

                // Top: PLT [0..3072, 0..400]
                glBindFramebuffer(GL_READ_FRAMEBUFFER, self.plt_fbo);
                glBlitFramebuffer(
                    0,
                    0,
                    PLT_W as i32,
                    PLT_H as i32,
                    0,
                    0,
                    PLT_W as i32,
                    PLT_H as i32,
                    GL_COLOR_BUFFER_BIT,
                    GL_NEAREST,
                );

                // Bottom-Left: PL [0..2348, 400..2160] (hardware 2x->1x downsample + OpenGL->TopDown Y-flip!)
                glBindFramebuffer(GL_READ_FRAMEBUFFER, self.pl_read_fbo);
                glBlitFramebuffer(
                    0,
                    pl_src_h,
                    pl_src_w,
                    0,
                    0,
                    PLT_H as i32,
                    PL_W as i32,
                    COMP_H as i32,
                    GL_COLOR_BUFFER_BIT,
                    GL_LINEAR,
                );

                // Bottom-Right: PLM [2348..3072, 400..2160]
                glBindFramebuffer(GL_READ_FRAMEBUFFER, self.plm_fbo);
                glBlitFramebuffer(
                    0,
                    0,
                    PLM_W as i32,
                    PLM_H as i32,
                    PL_W as i32,
                    PLT_H as i32,
                    COMP_W as i32,
                    COMP_H as i32,
                    GL_COLOR_BUFFER_BIT,
                    GL_NEAREST,
                );

                // 5. Publish zero-copy to Spout2!
                if let Some(ctx) = self.dev_ctx.as_ref() {
                    match &mut self.senders {
                        ActiveSpoutSenders::None => {}
                        ActiveSpoutSenders::Composite(slot) => {
                            slot.submit_from_fbo(
                                ctx,
                                self.comp_fbo,
                                0,
                                0,
                                COMP_W as i32,
                                COMP_H as i32,
                                GL_NEAREST,
                            );
                            ctx.d3d_ctx.Flush();
                        }
                        ActiveSpoutSenders::Split { pl, plt, plm } => {
                            pl.submit_from_fbo(
                                ctx,
                                self.pl_read_fbo,
                                0,
                                pl_src_h,
                                pl_src_w,
                                0,
                                GL_LINEAR,
                            );
                            if plt_dirty {
                                plt.submit_from_fbo(
                                    ctx,
                                    self.plt_fbo,
                                    0,
                                    0,
                                    PLT_W as i32,
                                    PLT_H as i32,
                                    GL_NEAREST,
                                );
                            }
                            if plm_dirty {
                                plm.submit_from_fbo(
                                    ctx,
                                    self.plm_fbo,
                                    0,
                                    0,
                                    PLM_W as i32,
                                    PLM_H as i32,
                                    GL_NEAREST,
                                );
                            }
                            ctx.d3d_ctx.Flush();
                        }
                    }
                }

                glBindFramebuffer(GL_FRAMEBUFFER, 0);
                mq_gl.quad_gl.render_pass(None);
                mq_gl.quad_gl.viewport(None);
            }
            self.fps_win_frames = self.fps_win_frames.saturating_add(1);
            let dt = self.fps_win_start.elapsed().as_secs_f64();
            if dt >= 0.5 {
                let fps = (self.fps_win_frames as f64 / dt).round().clamp(0.0, 240.0) as u32;
                SPOUT_MEASURED_FPS.store(fps, Ordering::Relaxed);
                self.fps_win_frames = 0;
                self.fps_win_start = Instant::now();
            }
            self.comp_tex
        }
    }

    impl Drop for BroadcastCompositor {
        fn drop(&mut self) {
            unsafe {
                self.teardown_senders();
                if self.comp_fbo != 0 {
                    glDeleteFramebuffers(1, &self.comp_fbo);
                }
                if self.pl_read_fbo != 0 {
                    glDeleteFramebuffers(1, &self.pl_read_fbo);
                }
                if self.plt_fbo != 0 {
                    glDeleteFramebuffers(1, &self.plt_fbo);
                }
                if self.plt_gl_tex != 0 {
                    glDeleteTextures(1, &self.plt_gl_tex);
                }
                if self.plm_fbo != 0 {
                    glDeleteFramebuffers(1, &self.plm_fbo);
                }
                if self.plm_gl_tex != 0 {
                    glDeleteTextures(1, &self.plm_gl_tex);
                }
            }
        }
    }
}

#[cfg(windows)]
pub use win_spout::BroadcastCompositor;
