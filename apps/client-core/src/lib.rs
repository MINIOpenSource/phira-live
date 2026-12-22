prpr_l10n::tl_file!("common" ttl crate::);

#[rustfmt::skip]
#[cfg(closed)]
mod inner;

mod anim;
mod charts_view;
mod client;
mod crash;
mod data;
pub mod deeplink;
mod icons;
mod images;
mod page;
mod popup;
mod rate;
mod scene;
mod tabs;
mod tags;
mod threed;

use anyhow::Result;
use data::Data;
use macroquad::prelude::*;
use prpr::{
    build_conf,
    core::{init_assets, PGR_FONT},
    ext::SafeTexture,
    log,
    scene::show_error,
    time::TimeManager,
    ui::{cleanup_audio, FontArc, TextPainter},
    Main,
};
#[cfg(not(feature = "hykb"))]
use prpr_l10n::GLOBAL;
use prpr_l10n::{set_prefered_locale, LANGS};
use scene::MainScene;
use std::{
    collections::VecDeque,
    sync::{mpsc, Mutex},
};
use tracing::{error, info};

#[cfg(target_os = "android")]
use jni::{
    objects::{JClass, JString},
    sys::jint,
    EnvUnowned,
};

static MESSAGES_TX: Mutex<Option<mpsc::Sender<bool>>> = Mutex::new(None);
static DATA_PATH: Mutex<Option<String>> = Mutex::new(None);
static CACHE_DIR: Mutex<Option<String>> = Mutex::new(None);
pub static mut DATA: Option<Data> = None;

#[cfg(target_env = "ohos")]
use napi_derive_ohos::napi;

#[cfg(closed)]
pub async fn load_res(name: &str) -> Vec<u8> {
    let bytes = load_file(name).await.unwrap();
    inner::resolve_data(bytes)
}

#[allow(unused)]
pub async fn load_res_tex(name: &str) -> SafeTexture {
    #[cfg(closed)]
    {
        let bytes = load_res(name).await;
        let image = image::load_from_memory(&bytes).unwrap();
        image.into()
    }
    #[cfg(not(closed))]
    prpr::ext::BLACK_TEXTURE.clone()
}

/// Languages offered in the settings language picker, as indices into
/// `LANGS`. The HYKB channel only allows English and Simplified Chinese.
pub fn selectable_langs() -> impl Iterator<Item = usize> {
    #[cfg(feature = "hykb")]
    const ALLOWED: Option<&[&str]> = Some(&["en-US", "zh-CN"]);
    #[cfg(not(feature = "hykb"))]
    const ALLOWED: Option<&[&str]> = None;
    (0..LANGS.len()).filter(|&id| ALLOWED.is_none_or(|allowed| allowed.contains(&LANGS[id])))
}

pub fn sync_data() {
    // A language chosen before the HYKB channel restricted the picker (or
    // carried over from another build) falls back to the channel default.
    #[cfg(feature = "hykb")]
    if get_data()
        .language
        .as_ref()
        .is_some_and(|lang| !selectable_langs().any(|id| LANGS[id] == lang))
    {
        get_data_mut().language = None;
    }
    if get_data().language.is_none() {
        #[cfg(feature = "hykb")]
        let default_lang = "zh-CN".to_owned();
        #[cfg(not(feature = "hykb"))]
        let default_lang = LANGS[GLOBAL.order.lock().unwrap()[0]].to_owned();
        get_data_mut().language = Some(default_lang);
    }
    set_prefered_locale(get_data().language.as_ref().and_then(|it| it.parse().ok()));
    let _ = client::set_access_token_sync(get_data().tokens.as_ref().map(|it| &*it.0));
}

pub fn set_data(data: Data) {
    unsafe {
        DATA = Some(data);
    }
}

#[allow(static_mut_refs)]
pub fn get_data() -> &'static Data {
    unsafe { DATA.as_ref().unwrap() }
}

#[allow(static_mut_refs)]
pub fn get_data_mut() -> &'static mut Data {
    unsafe { DATA.as_mut().unwrap() }
}

pub fn save_data() -> Result<()> {
    std::fs::write(format!("{}/data.json", dir::root()?), serde_json::to_string(get_data())?)?;
    Ok(())
}

mod dir {
    use anyhow::Result;

    use crate::{CACHE_DIR, DATA_PATH};

    fn ensure(s: &str) -> Result<String> {
        let s = format!("{}/{}", DATA_PATH.lock().unwrap().as_ref().map(|it| it.as_str()).unwrap_or("."), s);
        let path = std::path::Path::new(&s);
        if !path.exists() {
            std::fs::create_dir_all(path)?;
        }
        Ok(s)
    }

    pub fn cache() -> Result<String> {
        if let Some(cache) = &*CACHE_DIR.lock().unwrap() {
            ensure(cache)
        } else {
            ensure("cache")
        }
    }

    pub fn bold_font_path() -> Result<String> {
        Ok(format!("{}/bold.ttf", root()?))
    }

    pub fn cache_image_local() -> Result<String> {
        ensure(&format!("{}/image", cache()?))
    }

    pub fn root() -> Result<String> {
        ensure("data")
    }

    pub fn charts() -> Result<String> {
        ensure("data/charts")
    }

    pub fn collections() -> Result<String> {
        ensure("data/collections")
    }

    pub fn custom_charts() -> Result<String> {
        ensure("data/charts/custom")
    }

    pub fn downloaded_charts() -> Result<String> {
        ensure("data/charts/download")
    }

    pub fn respacks() -> Result<String> {
        ensure("data/respack")
    }
}

async fn the_main() -> Result<()> {
    #[cfg(target_env = "ohos")]
    {
        *DATA_PATH.lock().unwrap() = Some("/data/storage/el2/base".to_owned());
        *CACHE_DIR.lock().unwrap() = Some("/data/storage/el2/base/cache".to_owned());
        prpr::core::DPI_VALUE.store(250, std::sync::atomic::Ordering::Relaxed);
    };

    init_assets();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    let _guard = rt.enter();

    #[cfg(target_os = "ios")]
    {
        use objc2_foundation::{NSSearchPathDirectory, NSSearchPathDomainMask, NSSearchPathForDirectoriesInDomains};

        let directories = NSSearchPathForDirectoriesInDomains(NSSearchPathDirectory::LibraryDirectory, NSSearchPathDomainMask::UserDomainMask, true);
        let path = directories.firstObject().unwrap().to_string();
        *DATA_PATH.lock().unwrap() = Some(path);
        *CACHE_DIR.lock().unwrap() = Some("Caches".to_owned());
    }

    #[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
    {
        let app_dir = prpr::embedded_assets::desktop_app_dir("client");
        *DATA_PATH.lock().unwrap() = Some(app_dir.to_string_lossy().into_owned());
    }

    let dir = dir::root()?;
    log::register_with_dir(std::path::Path::new(&dir).join("logs"));
    let mut data: Data = std::fs::read_to_string(format!("{dir}/data.json"))
        .map_err(anyhow::Error::new)
        .and_then(|s| Ok(serde_json::from_str(&s)?))
        .unwrap_or_default();
    data.init().await?;
    set_data(data);
    sync_data();
    save_data()?;

    let rx = {
        let (tx, rx) = mpsc::channel();
        *MESSAGES_TX.lock().unwrap() = Some(tx);
        rx
    };

    unsafe { get_internal_gl() }
        .quad_context
        .display_mut()
        .set_pause_resume_listener(on_pause_resume);
    once_cell::sync::Lazy::force(&prpr::ext::BLACK_TEXTURE);

    let cjk_reg = load_file("noto_sc_regular.ttf")
        .await
        .ok()
        .and_then(|b| FontArc::try_from_vec(b).ok());
    let cjk_bold = load_file("noto_sc_bold.ttf")
        .await
        .ok()
        .and_then(|b| FontArc::try_from_vec(b).ok())
        .or_else(|| cjk_reg.clone());

    let font = FontArc::try_from_vec(load_file("font.ttf").await?)?;
    let pgr_font = FontArc::try_from_vec(load_file("phigros.ttf").await?)?;
    let pgr_fallback = cjk_bold.clone().unwrap_or_else(|| font.clone());
    PGR_FONT.with(move |it| *it.borrow_mut() = Some(TextPainter::new(pgr_font, Some(pgr_fallback))));

    if let Ok(bold_bytes) = load_file("bold.ttf").await {
        if let Ok(bold_font) = FontArc::try_from_vec(bold_bytes) {
            let bold_fallback = cjk_bold.unwrap_or_else(|| font.clone());
            prpr::core::BOLD_FONT.with(|it| *it.borrow_mut() = Some(TextPainter::new(bold_font, Some(bold_fallback))));
        }
    }
    let mut painter = TextPainter::new(font.clone(), cjk_reg);

    prpr::mirror::ensure_started();
    let initial_scene: Box<dyn prpr::scene::Scene> = Box::new(MainScene::new(font).await?);

    #[cfg(not(any(target_os = "android", target_env = "ohos")))]
    let ssaa_rt: std::rc::Rc<std::cell::RefCell<Option<(u32, u32, RenderTarget)>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    #[cfg(not(any(target_os = "android", target_env = "ohos")))]
    let mut main = {
        let ssaa_clone = std::rc::Rc::clone(&ssaa_rt);
        Main::new(initial_scene, TimeManager::default(), move || {
            let (rw, rh) = (
                (screen_width().round().max(1.0) as u32).saturating_mul(2).min(7680),
                (screen_height().round().max(1.0) as u32).saturating_mul(2).min(4320),
            );
            let mut guard = ssaa_clone.borrow_mut();
            let need_new = guard.as_ref().map(|(w, h, _)| *w != rw || *h != rh).unwrap_or(true);
            if need_new {
                let rt = render_target(rw, rh);
                rt.texture.set_filter(FilterMode::Linear);
                *guard = Some((rw, rh, rt));
            }
            guard.as_ref().map(|(_, _, rt)| rt.clone())
        })
        .await?
    };
    #[cfg(any(target_os = "android", target_env = "ohos"))]
    let mut main = Main::new(initial_scene, TimeManager::default(), None).await?;

    let tm = TimeManager::default();
    let mut fps_time = -1;

    const FPS_BUF_SIZE: usize = 60;
    let mut fps_times = VecDeque::<f32>::with_capacity(FPS_BUF_SIZE);
    let mut last_frame_start = f32::NAN;
    let mut fps_time_sum = 0.;

    #[cfg(not(any(target_os = "android", target_env = "ohos")))]
    let mut is_fullscreen = false;
    let mut crash_scene = false;
    'app: loop {
        #[cfg(not(any(target_os = "android", target_env = "ohos")))]
        {
            if is_key_pressed(KeyCode::F11)
                || (is_key_pressed(KeyCode::Enter)
                    && (is_key_down(KeyCode::LeftAlt) || is_key_down(KeyCode::RightAlt)))
            {
                is_fullscreen = !is_fullscreen;
                set_fullscreen(is_fullscreen);
            }
        }
        if main.paused() {
            match rx.recv_timeout(std::time::Duration::from_millis(100)) {
                Ok(false) => {
                    main.resume()?;
                }
                Ok(true) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break 'app,
            }
        }
        // Poll for a crash record only once we are about to render: while
        // paused the rendering surface may already be gone (Android), so the
        // switch to the crash scene has to wait for the resume above.
        if !crash_scene {
            if let Some(record) = log::crash_record() {
                main.replace_scene(Box::new(crash::CrashScene::new(record)));
                crash_scene = true;
            }
        }

        let frame_start = tm.real_time();
        if !last_frame_start.is_nan() {
            if fps_times.len() == FPS_BUF_SIZE {
                fps_time_sum -= fps_times.pop_front().unwrap();
            }
            let frame_time = frame_start as f32 - last_frame_start;
            fps_times.push_back(frame_time);
            fps_time_sum += frame_time;
        }
        last_frame_start = frame_start as f32;
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<()> {
            main.update()?;
            #[cfg(not(any(target_os = "android", target_env = "ohos")))]
            {
                prpr::ui::set_global_ui_render_target(None);
                main.viewport = None;
                main.render(&mut painter)?;
            }
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            main.render(&mut painter)?;
            if let Ok(paused) = rx.try_recv() {
                if paused {
                    main.pause()?;
                } else if main.paused() {
                    main.resume()?;
                }
            }
            prpr::ext::flush_pending_texture_deletions();
            Ok(())
        }));
        match res {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                error!("uncaught error: {err:?}");
                // Transient update/render failures stay dismissible dialogs;
                // only panics escalate to the crash scene.
                show_error(err);
            }
            Err(_) => {
                let record = log::crash_record().unwrap_or_else(|| {
                    let record = log::CrashRecord {
                        summary: "unknown panic".to_owned(),
                        details: "The main loop panicked without a panic record.".to_owned(),
                    };
                    log::set_crash_record(record.clone());
                    record
                });
                if !crash_scene {
                    main.replace_scene(Box::new(crash::CrashScene::new(record)));
                    crash_scene = true;
                } else {
                    break 'app;
                }
            }
        }
        if main.should_exit() {
            break 'app;
        }

        let t = tm.real_time();

        let fps_now = t as i32;
        if fps_now != fps_time {
            fps_time = fps_now;
            if fps_times.len() == FPS_BUF_SIZE && !prpr::rephi::is_offline_rendering() {
                let actual_fps = 1. / (fps_time_sum / FPS_BUF_SIZE as f32);
                let current_fps = 1. / (t - frame_start);
                info!("FPS {} (capped at {})", current_fps as u32, actual_fps as u32);
            }
        }

        // While backgrounded the scene is paused; the timed receive above
        // keeps this thread responsive to background-thread crash records.
        next_frame().await;
    }
    Ok(())
}

fn build_global_window_conf() -> Conf {
    let mut conf = build_conf();
    conf.window_title = "Phira Live Client".to_owned();
    conf.window_width = 1280;
    conf.window_height = 720;
    conf.window_resizable = true;
    conf.icon = Some(miniquad::conf::Icon {
        small: *include_bytes!("../icon/small"),
        medium: *include_bytes!("../icon/medium"),
        big: *include_bytes!("../icon/big"),
    });

    #[cfg(target_os = "windows")]
    {
        let client_dir = prpr::embedded_assets::desktop_app_dir("client").join("data");
        conf.fullscreen = std::fs::read_to_string(client_dir.join("data.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Data>(&s).ok())
            .is_some_and(|d| d.config.fullscreen_mode);
    }

    conf
}

#[no_mangle]
pub extern "C" fn quad_main() {
    macroquad::Window::from_config(build_global_window_conf(), async {
        if let Err(err) = the_main().await {
            error!(?err, "global error");
            #[cfg(target_os = "android")]
            {
                let msg = format!("the_main error: {err:?}");
                if let Ok(cmsg) = std::ffi::CString::new(msg) {
                    unsafe {
                        let env = miniquad::native::attach_jni_env();
                        let ctx = ndk_context::android_context().context();
                        if !env.is_null() && !ctx.is_null() {
                            let class = (**env).GetObjectClass.unwrap()(env, ctx);
                            let mid = (**env).GetMethodID.unwrap()(
                                env,
                                class,
                                c"showFatalError".as_ptr() as _,
                                c"(Ljava/lang/String;)V".as_ptr() as _,
                            );
                            if !mid.is_null() {
                                let jmsg = (**env).NewStringUTF.unwrap()(env, cmsg.as_ptr());
                                (**env).CallVoidMethod.unwrap()(env, ctx, mid, jmsg);
                            }
                        }
                    }
                }
                loop {
                    macroquad::window::next_frame().await;
                }
            }
        }
    });
    cleanup_audio();
}

fn on_pause_resume(pause: bool) {
    if let Some(tx) = MESSAGES_TX.lock().unwrap().as_mut() {
        let _ = tx.send(pause);
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_initializeEnvironment(env: EnvUnowned, _class: JClass) {
    unsafe {
        inputbox::backend::Android::initialize_raw(env.as_raw()).unwrap();
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_prprActivityOnPause(_env: EnvUnowned, _class: JClass) {
    if let Some(tx) = MESSAGES_TX.lock().unwrap().as_mut() {
        let _ = tx.send(true);
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_prprActivityOnResume(_env: EnvUnowned, _class: JClass) {
    if let Some(tx) = MESSAGES_TX.lock().unwrap().as_mut() {
        let _ = tx.send(false);
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_prprActivityOnDestroy(_env: EnvUnowned, _class: JClass) {
    std::process::exit(0);
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_setDataPath(_env: EnvUnowned, _class: JClass, path: JString) {
    *DATA_PATH.lock().unwrap() = Some(path.to_string());
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_setTempDir(_env: EnvUnowned, _class: JClass, path: JString) {
    let path = path.to_string();
    std::env::set_var("TMPDIR", path.clone());
    *CACHE_DIR.lock().unwrap() = Some(path);
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_setDpi(_env: EnvUnowned, _class: JClass, dpi: jint) {
    prpr::core::DPI_VALUE.store(dpi as _, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_setChosenFile(_env: EnvUnowned, _class: JClass, file: JString) {
    use prpr::scene::CHOSEN_FILE;
    CHOSEN_FILE.lock().unwrap().1 = Some(file.to_string());
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_setDeepLink(_env: EnvUnowned, _class: JClass, url: JString) {
    deeplink::set_deeplink(url.to_string());
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_markImport(_env: EnvUnowned, _class: JClass) {
    use prpr::scene::CHOSEN_FILE;

    CHOSEN_FILE.lock().unwrap().0 = Some("_import".to_owned());
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_markImportRespack(_env: EnvUnowned, _class: JClass) {
    use prpr::scene::CHOSEN_FILE;

    CHOSEN_FILE.lock().unwrap().0 = Some("_import_respack".to_owned());
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_setInputText(_env: EnvUnowned, _class: JClass, text: JString) {
    use prpr::scene::INPUT_TEXT;
    INPUT_TEXT.lock().unwrap().1 = Some(text.to_string());
}

#[cfg(target_env = "ohos")]
#[napi]
pub fn set_input_text(text: String) {
    use prpr::scene::INPUT_TEXT;
    INPUT_TEXT.lock().unwrap().1 = Some(text);
}

#[cfg(target_env = "ohos")]
#[napi]
pub fn set_chosen_file(file: String) {
    use prpr::scene::CHOSEN_FILE;
    CHOSEN_FILE.lock().unwrap().1 = Some(file);
}

#[cfg(target_env = "ohos")]
#[napi]
pub fn mark_auto_import() {
    use prpr::scene::CHOSEN_FILE;
    CHOSEN_FILE.lock().unwrap().0 = Some("_import_auto".to_owned());
}

#[cfg(target_env = "ohos")]
#[napi]
pub fn on_foreground() {
    if let Some(tx) = MESSAGES_TX.lock().unwrap().as_mut() {
        let _ = tx.send(false);
    }
}

#[cfg(target_env = "ohos")]
#[napi]
pub fn on_background() {
    if let Some(tx) = MESSAGES_TX.lock().unwrap().as_mut() {
        let _ = tx.send(true);
    }
}
