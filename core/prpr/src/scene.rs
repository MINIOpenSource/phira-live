//! Scene management module.
#![allow(unused_macros)]

prpr_l10n::tl_file!("scene" ttl);

mod ending;
pub use ending::{EndingScene, RecordUpdateState};

mod game;
pub use game::{GameMode, GameScene, SimpleRecord};

mod loading;
pub use loading::{BasicPlayer, LoadingScene, SaveFn, UpdateFn, UploadFn};

use crate::{
    ext::{draw_image, screen_aspect, LocalTask, RectExt, SafeTexture, ScaleType},
    judge::Judge,
    time::TimeManager,
    ui::{BillBoard, Dialog, Message, MessageHandle, MessageKind, TextPainter, Ui},
};
use anyhow::{Error, Result};
use cfg_if::cfg_if;
#[cfg(not(target_arch = "wasm32"))]
use inputbox::{
    backend::{default_backend, Backend},
    InputBox,
};
#[cfg(target_arch = "wasm32")]
use crate::inputbox::{
    backend::{default_backend, Backend},
    InputBox,
};
use macroquad::prelude::*;
use std::{
    any::Any,
    borrow::Cow,
    cell::RefCell,
    sync::{Arc, Mutex},
};
use tracing::warn;

#[derive(Default)]
pub enum NextScene {
    #[default]
    None,
    Pop,
    PopN(usize),
    PopWithResult(Box<dyn Any>),
    PopNWithResult(usize, Box<dyn Any>),
    Exit,
    Overlay(Box<dyn Scene>),
    Replace(Box<dyn Scene>),
}

thread_local! {
    pub static BILLBOARD: RefCell<(BillBoard, TimeManager)> = RefCell::new((BillBoard::new(), TimeManager::default()));
    pub static DIALOG: RefCell<Option<Dialog>> = const { RefCell::new(None) };
    pub static FULL_LOADING: RefCell<Option<FullLoadingView>> = const { RefCell::new(None) };
}

pub struct FullLoadingView {
    keep_alive: Arc<()>,
    text: Option<Cow<'static, str>>,
}

impl FullLoadingView {
    pub fn begin() -> Arc<()> {
        Self::begin_inner(None)
    }
    pub fn begin_text(text: Cow<'static, str>) -> Arc<()> {
        Self::begin_inner(Some(text))
    }
    fn begin_inner(text: Option<Cow<'static, str>>) -> Arc<()> {
        let arc = Arc::new(());
        let ret = arc.clone();
        FULL_LOADING.replace(Some(Self { keep_alive: arc, text }));
        ret
    }
}

#[inline]
pub fn show_error(error: Error) {
    warn!("show error: {error:?}");
    Dialog::error(error).show();
}

pub struct MessageBuilder {
    content: String,
    kind: MessageKind,
    duration: f32,
}

impl MessageBuilder {
    pub fn new(content: String) -> Self {
        Self {
            content,
            kind: MessageKind::Info,
            duration: 2.,
        }
    }

    #[inline]
    pub fn kind(mut self, kind: MessageKind) -> Self {
        self.kind = kind;
        self
    }

    #[inline]
    pub fn duration(mut self, t: f32) -> Self {
        self.duration = t;
        self
    }

    #[inline]
    pub fn ok(self) -> Self {
        self.kind(MessageKind::Ok)
    }

    #[inline]
    pub fn warn(self) -> Self {
        self.kind(MessageKind::Warn)
    }

    #[inline]
    pub fn error(self) -> Self {
        self.kind(MessageKind::Error)
    }

    fn show(&mut self) -> MessageHandle {
        BILLBOARD.with(|it| {
            let mut guard = it.borrow_mut();
            let (msg, handle) = Message::new(std::mem::take(&mut self.content), guard.1.now() as _, self.duration, self.kind.clone());
            guard.0.add(msg);
            handle
        })
    }

    #[inline]
    pub fn handle(mut self) -> MessageHandle {
        let handle = self.show();
        std::mem::forget(self);
        handle
    }
}

impl Drop for MessageBuilder {
    fn drop(&mut self) {
        self.show();
    }
}

#[inline]
pub fn show_message(msg: impl Into<String>) -> MessageBuilder {
    MessageBuilder::new(msg.into())
}

pub static INPUT_TEXT: Mutex<(Option<String>, Option<String>)> = Mutex::new((None, None));
/// Holds the id of the last input request the user cancelled (clicked Cancel or
/// dismissed the dialog). Consumed via [`take_input_cancelled`]; distinct from
/// [`INPUT_TEXT`] so callers can distinguish "cancelled" from "no input yet".
pub static INPUT_CANCELLED: Mutex<Option<String>> = Mutex::new(None);
#[cfg(not(target_arch = "wasm32"))]
pub static CHOSEN_FILE: Mutex<(Option<String>, Option<String>)> = Mutex::new((None, None));

fn show_inputbox(config: InputBox, backend: &dyn Backend) {
    let result = config.show_with_async(backend, |result| match result {
        Ok(Some(text)) => {
            INPUT_TEXT.lock().unwrap().1 = Some(text);
        }
        Ok(None) => {
            // User cancelled; report it under the pending request's id so the
            // caller can react (e.g. return to the previous screen).
            let id = INPUT_TEXT.lock().unwrap().0.clone();
            *INPUT_CANCELLED.lock().unwrap() = id;
        }
        Err(err) => {
            warn!(?err, "failed to get input");
        }
    });
    if let Err(err) = result {
        warn!(?err, "failed to show input box");
    }
}

#[cfg(target_os = "windows")]
struct DesktopInputModal {
    id: String,
    title: String,
    prompt: String,
    ok_label: String,
    cancel_label: String,
    password: bool,
    text: String,
    cursor: usize,
    selected_all: bool,
    opened_at: std::time::Instant,
    last_edit_at: std::time::Instant,
    repeat_key: Option<(KeyCode, std::time::Instant, std::time::Instant)>,
    card_rect: Rect,
    input_rect: Rect,
    ok_btn: crate::ui::RectButton,
    cancel_btn: crate::ui::RectButton,
}

#[cfg(target_os = "windows")]
impl DesktopInputModal {
    fn new(id: String, config: InputBox<'_>) -> Self {
        let text = config.default.into_owned();
        let cursor = text.chars().count();
        let now = std::time::Instant::now();
        // Drain any stale buffered chars so opening click/key doesn't leak into the input.
        while get_char_pressed().is_some() {}
        Self {
            id,
            title: config.title.map(|c| c.into_owned()).unwrap_or_else(|| ttl!("input").into_owned()),
            prompt: config.prompt.map(|c| c.into_owned()).unwrap_or_default(),
            ok_label: config.ok_label.map(|c| c.into_owned()).unwrap_or_else(|| ttl!("confirm").into_owned()),
            cancel_label: config.cancel_label.map(|c| c.into_owned()).unwrap_or_else(|| ttl!("cancel").into_owned()),
            password: matches!(config.mode, inputbox::InputMode::Password),
            text,
            cursor,
            selected_all: false,
            opened_at: now,
            last_edit_at: now,
            repeat_key: None,
            card_rect: Rect::default(),
            input_rect: Rect::default(),
            ok_btn: crate::ui::RectButton::new(),
            cancel_btn: crate::ui::RectButton::new(),
        }
    }

    fn byte_index_at_char(&self, char_idx: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_idx)
            .map(|(b, _)| b)
            .unwrap_or(self.text.len())
    }

    fn insert_str(&mut self, s: &str) {
        if self.selected_all {
            self.text.clear();
            self.cursor = 0;
            self.selected_all = false;
        }
        let filtered: String = s.chars().filter(|&c| c >= ' ' && c != '\u{7f}').collect();
        if filtered.is_empty() {
            return;
        }
        let byte_idx = self.byte_index_at_char(self.cursor);
        self.text.insert_str(byte_idx, &filtered);
        self.cursor += filtered.chars().count();
        self.last_edit_at = std::time::Instant::now();
    }

    fn backspace(&mut self) {
        if self.selected_all {
            self.text.clear();
            self.cursor = 0;
            self.selected_all = false;
            self.last_edit_at = std::time::Instant::now();
            return;
        }
        if self.cursor > 0 {
            let start = self.byte_index_at_char(self.cursor - 1);
            let end = self.byte_index_at_char(self.cursor);
            self.text.replace_range(start..end, "");
            self.cursor -= 1;
            self.last_edit_at = std::time::Instant::now();
        }
    }

    fn delete_forward(&mut self) {
        if self.selected_all {
            self.text.clear();
            self.cursor = 0;
            self.selected_all = false;
            self.last_edit_at = std::time::Instant::now();
            return;
        }
        let total = self.text.chars().count();
        if self.cursor < total {
            let start = self.byte_index_at_char(self.cursor);
            let end = self.byte_index_at_char(self.cursor + 1);
            self.text.replace_range(start..end, "");
            self.last_edit_at = std::time::Instant::now();
        }
    }

    fn move_left(&mut self) {
        if self.selected_all {
            self.cursor = 0;
            self.selected_all = false;
        } else if self.cursor > 0 {
            self.cursor -= 1;
        }
        self.last_edit_at = std::time::Instant::now();
    }

    fn move_right(&mut self) {
        let total = self.text.chars().count();
        if self.selected_all {
            self.cursor = total;
            self.selected_all = false;
        } else if self.cursor < total {
            self.cursor += 1;
        }
        self.last_edit_at = std::time::Instant::now();
    }

    /// Returns `Some(true)` on confirm, `Some(false)` on cancel, `None` while still open.
    fn update_keys(&mut self) -> Option<bool> {
        let ctrl = is_key_down(KeyCode::LeftControl) || is_key_down(KeyCode::RightControl);
        if is_key_pressed(KeyCode::Escape) {
            return Some(false);
        }
        if is_key_pressed(KeyCode::Enter) || is_key_pressed(KeyCode::KpEnter) {
            return Some(true);
        }
        if ctrl && is_key_pressed(KeyCode::A) {
            self.selected_all = !self.text.is_empty();
            self.cursor = self.text.chars().count();
            self.last_edit_at = std::time::Instant::now();
        }
        if ctrl && is_key_pressed(KeyCode::C) && !self.password {
            crate::mirror::copy_text_to_clipboard(&self.text);
        }
        if ctrl && is_key_pressed(KeyCode::X) {
            if !self.password {
                crate::mirror::copy_text_to_clipboard(&self.text);
            }
            self.text.clear();
            self.cursor = 0;
            self.selected_all = false;
            self.last_edit_at = std::time::Instant::now();
        }
        if ctrl && is_key_pressed(KeyCode::V) {
            if let Some(clip) = crate::mirror::read_text_from_clipboard() {
                self.insert_str(&clip);
            }
        }
        if is_key_pressed(KeyCode::Home) {
            self.cursor = 0;
            self.selected_all = false;
            self.last_edit_at = std::time::Instant::now();
        }
        if is_key_pressed(KeyCode::End) {
            self.cursor = self.text.chars().count();
            self.selected_all = false;
            self.last_edit_at = std::time::Instant::now();
        }

        // Repeatable editing/navigation keys
        let repeat_candidates = [KeyCode::Backspace, KeyCode::Delete, KeyCode::Left, KeyCode::Right];
        let now = std::time::Instant::now();
        let mut fired_key: Option<KeyCode> = None;
        for key in repeat_candidates {
            if is_key_pressed(key) {
                self.repeat_key = Some((key, now, now));
                fired_key = Some(key);
                break;
            }
        }
        if fired_key.is_none() {
            if let Some((key, first_at, last_at)) = self.repeat_key {
                if is_key_down(key) {
                    if now.duration_since(first_at) >= std::time::Duration::from_millis(360)
                        && now.duration_since(last_at) >= std::time::Duration::from_millis(35)
                    {
                        self.repeat_key = Some((key, first_at, now));
                        fired_key = Some(key);
                    }
                } else {
                    self.repeat_key = None;
                }
            }
        }
        match fired_key {
            Some(KeyCode::Backspace) => self.backspace(),
            Some(KeyCode::Delete) => self.delete_forward(),
            Some(KeyCode::Left) => self.move_left(),
            Some(KeyCode::Right) => self.move_right(),
            _ => {}
        }

        // Consume typed Unicode / IME characters (skip when Ctrl shortcut is held)
        while let Some(ch) = get_char_pressed() {
            if ctrl {
                continue;
            }
            if ch >= ' ' && ch != '\u{7f}' {
                let mut buf = [0u8; 4];
                self.insert_str(ch.encode_utf8(&mut buf));
            }
        }
        None
    }

    fn touch(&mut self, touch: &Touch) -> Option<bool> {
        if self.ok_btn.touch(touch) {
            return Some(true);
        }
        if self.cancel_btn.touch(touch) {
            return Some(false);
        }
        if touch.phase == TouchPhase::Started {
            if self.input_rect.contains(touch.position) {
                self.selected_all = false;
                self.cursor = self.text.chars().count();
                self.last_edit_at = std::time::Instant::now();
            } else if self.card_rect.w > 0.0 && !self.card_rect.contains(touch.position) {
                return Some(false);
            }
        }
        None
    }

    fn render(&mut self, ui: &mut Ui) {
        let top = ui.top;
        draw_rectangle(-1.0, -top, 2.0, top * 2.0, Color::new(0.0, 0.0, 0.0, 0.58));

        let card_w = 1.18_f32.min(1.88);
        let has_prompt = !self.prompt.is_empty() && self.prompt != self.title;
        let card_h = if has_prompt { 0.62 } else { 0.54 };
        let card = Rect::new(-card_w * 0.5, -card_h * 0.5, card_w, card_h);
        self.card_rect = card;

        ui.fill_path(&card.rounded(0.025), Color::new(0.08, 0.10, 0.14, 0.97));
        ui.stroke_path(&card.rounded(0.025), 0.004, Color::new(0.28, 0.62, 0.92, 0.45));

        let pad_x = 0.065;
        let mut y = card.y + 0.055;
        ui.text(&self.title)
            .pos(card.x + pad_x, y)
            .size(0.62)
            .color(WHITE)
            .draw();
        y += 0.085;

        if has_prompt {
            ui.text(&self.prompt)
                .pos(card.x + pad_x, y)
                .size(0.42)
                .max_width(card.w - pad_x * 2.0)
                .color(Color::new(0.72, 0.78, 0.86, 0.92))
                .draw();
            y += 0.075;
        }

        let input_r = Rect::new(card.x + pad_x, y, card.w - pad_x * 2.0, 0.125);
        self.input_rect = input_r;
        ui.fill_path(&input_r.rounded(0.018), Color::new(0.045, 0.06, 0.09, 1.0));
        ui.stroke_path(&input_r.rounded(0.018), 0.004, Color::new(0.25, 0.76, 1.0, 0.92));

        let display_text: String = if self.password {
            "•".repeat(self.text.chars().count())
        } else {
            self.text.clone()
        };
        let text_pad = 0.028;
        let inner_w = (input_r.w - text_pad * 2.0).max(0.1);
        let font_sz = 0.54;

        let prefix_display: String = display_text.chars().take(self.cursor).collect();
        let full_w = ui.text(&display_text).size(font_sz).measure().w;
        let cursor_w = ui.text(&prefix_display).size(font_sz).measure().w;
        let scroll_x = if cursor_w > inner_w {
            cursor_w - inner_w
        } else if full_w > inner_w && cursor_w < full_w - inner_w {
            0.0
        } else {
            (full_w - inner_w).max(0.0).min((cursor_w - inner_w * 0.5).max(0.0))
        };

        let clip_r = Rect::new(input_r.x + text_pad * 0.5, input_r.y + 0.008, input_r.w - text_pad, input_r.h - 0.016);
        ui.scissor(clip_r, |ui| {
            let text_x = input_r.x + text_pad - scroll_x;
            let text_cy = input_r.center().y;
            if self.selected_all && !display_text.is_empty() {
                let sel_w = full_w.min(inner_w + scroll_x);
                draw_rectangle(
                    text_x,
                    input_r.y + 0.022,
                    sel_w,
                    input_r.h - 0.044,
                    Color::new(0.20, 0.52, 0.88, 0.55),
                );
            }
            ui.text(&display_text)
                .pos(text_x, text_cy)
                .anchor(0.0, 0.5)
                .size(font_sz)
                .color(WHITE)
                .draw();

            let blink_ms = self.last_edit_at.elapsed().as_millis();
            if blink_ms < 500 || ((blink_ms / 500) % 2 == 0) {
                let caret_x = text_x + cursor_w;
                draw_rectangle(
                    caret_x,
                    input_r.y + 0.024,
                    0.005,
                    input_r.h - 0.048,
                    Color::new(0.45, 0.88, 1.0, 1.0),
                );
            }
        });

        let hint_y = input_r.bottom() + 0.032;
        ui.text("Enter 确认  ·  Esc 取消  ·  Ctrl+V 粘贴")
            .pos(card.x + pad_x, hint_y)
            .size(0.32)
            .color(Color::new(0.55, 0.62, 0.72, 0.82))
            .draw();

        let btn_h = 0.095;
        let btn_w = 0.24;
        let btn_y = card.bottom() - btn_h - 0.045;
        let ok_r = Rect::new(card.right() - pad_x - btn_w, btn_y, btn_w, btn_h);
        let cancel_r = Rect::new(ok_r.x - 0.035 - btn_w, btn_y, btn_w, btn_h);

        self.ok_btn.set(ui, ok_r);
        let ok_col = if self.ok_btn.touching() {
            Color::new(0.22, 0.62, 0.96, 1.0)
        } else {
            Color::new(0.16, 0.52, 0.88, 1.0)
        };
        ui.fill_path(&ok_r.rounded(0.016), ok_col);
        ui.text(&self.ok_label)
            .pos(ok_r.center().x, ok_r.center().y)
            .anchor(0.5, 0.5)
            .size(0.46)
            .color(WHITE)
            .draw();

        self.cancel_btn.set(ui, cancel_r);
        let cancel_col = if self.cancel_btn.touching() {
            Color::new(0.24, 0.28, 0.36, 1.0)
        } else {
            Color::new(0.18, 0.21, 0.27, 1.0)
        };
        ui.fill_path(&cancel_r.rounded(0.016), cancel_col);
        ui.text(&self.cancel_label)
            .pos(cancel_r.center().x, cancel_r.center().y)
            .anchor(0.5, 0.5)
            .size(0.46)
            .color(Color::new(0.84, 0.88, 0.94, 1.0))
            .draw();
        let _ = self.opened_at;
    }
}

#[cfg(target_os = "windows")]
static DESKTOP_INPUT: Mutex<Option<DesktopInputModal>> = Mutex::new(None);

#[cfg(target_os = "windows")]
fn finish_desktop_input(modal: DesktopInputModal, confirmed: bool) {
    if confirmed {
        INPUT_TEXT.lock().unwrap().1 = Some(modal.text);
    } else {
        *INPUT_CANCELLED.lock().unwrap() = Some(modal.id);
    }
}

#[inline]
pub fn request_input(id: impl Into<String>, mut config: InputBox) {
    let id = id.into();
    *INPUT_TEXT.lock().unwrap() = (Some(id.clone()), None);
    *INPUT_CANCELLED.lock().unwrap() = None;
    if config.title.is_none() {
        config = config.title(ttl!("input"));
    }
    if config.prompt.is_none() {
        config = config.prompt(ttl!("input-msg"));
    }
    if config.cancel_label.is_none() {
        config = config.cancel_label(ttl!("cancel"));
    }
    if config.ok_label.is_none() {
        config = config.ok_label(ttl!("confirm"));
    }
    #[cfg(target_os = "windows")]
    {
        *DESKTOP_INPUT.lock().unwrap() = Some(DesktopInputModal::new(id, config));
    }
    #[cfg(not(target_os = "windows"))]
    show_inputbox(config, &*default_backend());
}

pub fn take_input() -> Option<(String, String)> {
    let mut w = INPUT_TEXT.lock().unwrap();
    w.0.clone().zip(std::mem::take(&mut w.1))
}

/// Returns the id of a cancelled input request once, clearing it.
pub fn take_input_cancelled() -> Option<String> {
    INPUT_CANCELLED.lock().unwrap().take()
}

pub fn return_input(id: String, text: String) {
    *INPUT_TEXT.lock().unwrap() = (Some(id), Some(text));
}

#[cfg(not(target_arch = "wasm32"))]
pub fn request_file(id: impl Into<String>) {
    let id: String = id.into();
    #[cfg(target_env = "ohos")]
    let is_photo = id == "avatar";
    *CHOSEN_FILE.lock().unwrap() = (Some(id), None);
    cfg_if! {
        if #[cfg(target_os = "android")] {
            unsafe {
                let env = miniquad::native::attach_jni_env();
                let ctx = ndk_context::android_context().context();
                let class = (**env).GetObjectClass.unwrap()(env, ctx);
                let method = (**env).GetMethodID.unwrap()(env, class, c"chooseFile".as_ptr() as _, c"()V".as_ptr() as _);
                (**env).CallVoidMethod.unwrap()(env, ctx, method);
            }
        } else if #[cfg(target_os = "ios")] {
            use objc2::{available, define_class, rc::Retained, runtime::ProtocolObject, MainThreadMarker, MainThreadOnly};
            use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSString, NSURL};
            use objc2_ui_kit::{UIDocumentPickerDelegate, UIDocumentPickerViewController};

            thread_local! {
                static DELEGATE: RefCell<Option<Retained<PickerDelegate>>> = const { RefCell::new(None) };
            }

            define_class! {
                // SAFETY:
                // - The superclass NSObject does not have any subclassing requirements.
                // - `Delegate` does not implement `Drop`.
                #[unsafe(super = NSObject)]
                #[thread_kind = MainThreadOnly]
                struct PickerDelegate;

                // SAFETY: `NSObjectProtocol` has no safety requirements.
                unsafe impl NSObjectProtocol for PickerDelegate {}

                // SAFETY: `UIDocumentPickerDelegate` has no safety requirements.
                unsafe impl UIDocumentPickerDelegate for PickerDelegate {
                    // SAFETY: The signature is correct.
                    #[unsafe(method(documentPicker:didPickDocumentsAtURLs:))]
                    fn did_pick_documents_at_urls(&self, controller: &UIDocumentPickerViewController, urls: &NSArray<NSURL>) {
                        use objc2_foundation::{NSData, NSDataReadingOptions, NSTemporaryDirectory};

                        let url = urls.firstObject().unwrap();
                        let need_close = unsafe { url.startAccessingSecurityScopedResource() };

                        let data = match NSData::dataWithContentsOfURL_options_error(&url, NSDataReadingOptions::Uncached) {
                            Ok(data) => data,
                            Err(err) => {
                                let message = err.localizedDescription().to_string();
                                show_error(Error::msg(message).context(ttl!("read-file-failed")));
                                return;
                            }
                        };
                        if need_close {
                            unsafe { url.stopAccessingSecurityScopedResource() };
                        }

                        let dir = NSTemporaryDirectory();
                        let path = format!("{}{}", dir, uuid::Uuid::new_v4());
                        data.writeToFile_atomically(&NSString::from_str(&path), true);
                        CHOSEN_FILE.lock().unwrap().1 = Some(path);
                    }
                }
            }

            impl PickerDelegate {
                fn new(mtm: MainThreadMarker) -> Retained<Self> {
                    let this = Self::alloc(mtm).set_ivars(());
                    unsafe { objc2::msg_send![super(this), init] }
                }
            }

            let mtm = MainThreadMarker::new().unwrap();

            let picker = UIDocumentPickerViewController::alloc(mtm);
            let picker = if available!(ios = 14.0.0) {
                use objc2_uniform_type_identifiers::UTType;

                let ext = |e: &str| UTType::typeWithFilenameExtension(&NSString::from_str(e)).unwrap();
                let types = NSArray::from_retained_slice(&[
                    ext("zip"),
                    ext("pez"),
                    ext("jpg"),
                    ext("png"),
                    ext("jpeg"),
                    ext("json"),
                    ext("mp3"),
                    ext("ogg"),
                ]);
                UIDocumentPickerViewController::initForOpeningContentTypes(picker, &types)
            } else {
                #[allow(deprecated)]
                {
                    use objc2_ui_kit::UIDocumentPickerMode;

                    let ext = NSString::from_str;
                    let types = NSArray::from_retained_slice(&[ext("public.image"), ext("public.archive")]);
                    UIDocumentPickerViewController::initWithDocumentTypes_inMode(picker, &types, UIDocumentPickerMode::Import)
                }
            };
            let dlg_obj = PickerDelegate::new(mtm);
            picker.setDelegate(Some(ProtocolObject::from_ref(&*dlg_obj)));
            DELEGATE.with(|it| *it.borrow_mut() = Some(dlg_obj));

            inputbox::backend::IOS::get_top_view_controller(mtm)
                .unwrap()
                .presentViewController_animated_completion(&picker, true, None);
        } else if #[cfg(target_env = "ohos")] {
            miniquad::native::call_request_callback(format!(r#"{{"action": "chooseFile", "isPhoto": {}}}"#, is_photo));
        } else { // desktop
            CHOSEN_FILE.lock().unwrap().1 = rfd::FileDialog::new().pick_file().map(|it| it.display().to_string());
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn take_file() -> Option<(String, String)> {
    let mut w = CHOSEN_FILE.lock().unwrap();
    w.0.clone().zip(std::mem::take(&mut w.1))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn return_file(id: String, file: String) {
    *CHOSEN_FILE.lock().unwrap() = (Some(id), Some(file));
}

pub trait Scene {
    fn enter(&mut self, _tm: &mut TimeManager, _target: Option<RenderTarget>) -> Result<()> {
        Ok(())
    }
    fn pause(&mut self, _tm: &mut TimeManager) -> Result<()> {
        Ok(())
    }
    fn resume(&mut self, _tm: &mut TimeManager) -> Result<()> {
        Ok(())
    }
    fn on_result(&mut self, _tm: &mut TimeManager, _result: Box<dyn Any>) -> Result<()> {
        Ok(())
    }
    fn touch(&mut self, _tm: &mut TimeManager, _touch: &Touch) -> Result<bool> {
        Ok(false)
    }
    fn update(&mut self, tm: &mut TimeManager) -> Result<()>;
    fn render(&mut self, tm: &mut TimeManager, ui: &mut Ui) -> Result<()>;
    fn next_scene(&mut self, _tm: &mut TimeManager) -> NextScene {
        NextScene::None
    }
}

pub trait RenderTargetChooser {
    fn choose(&mut self) -> Option<RenderTarget>;
}
impl RenderTargetChooser for Option<RenderTarget> {
    fn choose(&mut self) -> Option<RenderTarget> {
        *self
    }
}
impl<F: FnMut() -> Option<RenderTarget>> RenderTargetChooser for F {
    fn choose(&mut self) -> Option<RenderTarget> {
        self()
    }
}

pub struct Main {
    pub scenes: Vec<Box<dyn Scene>>,
    times: Vec<f64>,
    target_chooser: Box<dyn RenderTargetChooser>,
    tm: TimeManager,
    paused: bool,
    last_update_time: f64,
    should_exit: bool,
    pub top_level: bool,
    touches: Option<Vec<Touch>>,
    pub viewport: Option<(i32, i32, i32, i32)>,
}

impl Main {
    pub async fn new(mut scene: Box<dyn Scene>, mut tm: TimeManager, mut target_chooser: impl RenderTargetChooser + 'static) -> Result<Self> {
        simulate_mouse_with_touch(false);
        scene.enter(&mut tm, target_chooser.choose())?;
        let last_update_time = tm.now();
        macro_rules! load_tex {
            ($path:literal) => {
                SafeTexture::from(Texture2D::from_image(&load_image($path).await?))
            };
        }
        let icons = [load_tex!("info.png"), load_tex!("warn.png"), load_tex!("ok.png"), load_tex!("error.png")];
        BILLBOARD.with(|it| it.borrow_mut().0.set_icons(icons));
        Ok(Self {
            scenes: vec![scene],
            times: Vec::new(),
            target_chooser: Box::new(target_chooser),
            tm,
            paused: false,
            last_update_time,
            should_exit: false,
            top_level: true,
            touches: None,
            viewport: None,
        })
    }

    pub fn update(&mut self) -> Result<()> {
        self.update_with_mutate(|_| {})
    }

    pub fn update_with_mutate(&mut self, f: impl Fn(&mut Touch)) -> Result<()> {
        if self.paused {
            return Ok(());
        }
        crate::mirror::poll_global_toasts();
        if crate::mirror::receiver_enabled() && self.scenes.len() > 1 && !crate::mirror::is_in_game_scene() {
            // If sitting on LoadingScene or EndingScene and a new chart arrives (or ChartEnd), pop back to MirrorHostScene
            let should_return =
                crate::mirror::has_pending_launch() || crate::mirror::take_chart_end_signal();
            if should_return {
                while self.scenes.len() > 1 {
                    self.scenes.pop();
                    if let Some(t) = self.times.pop() {
                        self.tm.seek_to(t);
                    }
                }
                self.scenes.last_mut().unwrap().enter(&mut self.tm, self.target_chooser.choose())?;
            }
        }
        match self.scenes.last_mut().unwrap().next_scene(&mut self.tm) {
            NextScene::None => {}
            NextScene::Pop => {
                self.scenes.pop();
                self.tm.seek_to(self.times.pop().unwrap());
                self.scenes.last_mut().unwrap().enter(&mut self.tm, self.target_chooser.choose())?;
            }
            NextScene::PopN(num) => {
                for _ in 0..num {
                    self.scenes.pop();
                    self.tm.seek_to(self.times.pop().unwrap());
                }
                self.scenes.last_mut().unwrap().enter(&mut self.tm, self.target_chooser.choose())?;
            }
            NextScene::PopWithResult(result) => {
                self.scenes.pop();
                self.tm.seek_to(self.times.pop().unwrap());
                self.scenes.last_mut().unwrap().on_result(&mut self.tm, result)?;
                self.scenes.last_mut().unwrap().enter(&mut self.tm, self.target_chooser.choose())?;
            }
            NextScene::PopNWithResult(num, result) => {
                for _ in 0..num {
                    self.scenes.pop();
                    self.tm.seek_to(self.times.pop().unwrap());
                }
                self.scenes.last_mut().unwrap().on_result(&mut self.tm, result)?;
                self.scenes.last_mut().unwrap().enter(&mut self.tm, self.target_chooser.choose())?;
            }
            NextScene::Exit => {
                self.should_exit = true;
            }
            NextScene::Overlay(mut scene) => {
                self.times.push(self.tm.now());
                scene.enter(&mut self.tm, self.target_chooser.choose())?;
                self.scenes.push(scene);
            }
            NextScene::Replace(mut scene) => {
                scene.enter(&mut self.tm, self.target_chooser.choose())?;
                *self.scenes.last_mut().unwrap() = scene;
            }
        }
        Judge::on_new_frame();
        // In PC broadcast receiver mode, mouse clicks belong to PLD (Phira Live Dashboard)
        // unless an offline-render setup UI or modal error dialog is active.
        let suppress_offscreen_touches = crate::mirror::receiver_enabled()
            && !crate::rephi::is_offline_ui_active()
            && !DIALOG.with(|d| d.borrow().is_some());
        let mut touches = if suppress_offscreen_touches {
            Vec::new()
        } else {
            Judge::get_touches()
        };
        touches.iter_mut().for_each(f);
        #[cfg(target_os = "windows")]
        {
            let mut finished: Option<(DesktopInputModal, bool)> = None;
            let mut active = false;
            if let Ok(mut guard) = DESKTOP_INPUT.lock() {
                if let Some(modal) = guard.as_mut() {
                    active = true;
                    for touch in &touches {
                        if let Some(ok) = modal.touch(touch) {
                            finished = guard.take().map(|m| (m, ok));
                            break;
                        }
                    }
                    if finished.is_none() {
                        if let Some(modal) = guard.as_mut() {
                            if let Some(ok) = modal.update_keys() {
                                finished = guard.take().map(|m| (m, ok));
                            }
                        }
                    }
                }
            }
            if active {
                touches.clear();
            }
            if let Some((modal, ok)) = finished {
                finish_desktop_input(modal, ok);
            }
        }
        if !(touches.is_empty() || FULL_LOADING.with(|it| it.borrow().is_some())) {
            let now = self.tm.now();
            let delta = (now - self.last_update_time) / touches.len() as f64;
            let start_time = self.tm.start_time;
            let mut last_err = None;
            DIALOG.with(|it| -> Result<()> {
                let mut index = 1;
                touches.retain_mut(|touch| {
                    let t = self.last_update_time + (index + 1) as f64 * delta;
                    index += 1;
                    let mut guard = it.borrow_mut();
                    if let Some(dialog) = guard.as_mut() {
                        if !dialog.touch(touch, t as _) {
                            drop(guard);
                            *it.borrow_mut() = None;
                        }
                        false
                    } else {
                        drop(guard);
                        self.tm.seek_to(t);
                        match self.scenes.last_mut().unwrap().touch(&mut self.tm, touch) {
                            Ok(val) => !val,
                            Err(err) => {
                                warn!(?err, "failed to handle touch");
                                last_err = Some(err);
                                false
                            }
                        }
                    }
                });
                Ok(())
            })?;
            if let Some(err) = last_err {
                return Err(err);
            }
            self.tm.start_time = start_time;
        }
        self.touches = Some(touches);
        self.last_update_time = self.tm.now();
        DIALOG.with(|it| {
            if let Some(dialog) = it.borrow_mut().as_mut() {
                dialog.update(self.last_update_time as _);
            }
        });
        self.scenes.last_mut().unwrap().update(&mut self.tm)?;
        Ok(())
    }

    pub fn render(&mut self, painter: &mut TextPainter) -> Result<()> {
        if self.paused {
            return Ok(());
        }
        let mut ui = Ui::new(painter, self.viewport);
        #[cfg(target_env = "ohos")]
        crate::mirror::set_local_screen_size(ui.viewport.2.max(1) as u32, ui.viewport.3.max(1) as u32);
        ui.set_touches(self.touches.take());
        ui.scope(|ui| self.scenes.last_mut().unwrap().render(&mut self.tm, ui))?;
        if self.top_level {
            push_camera_state();
            set_camera(&ui.camera());
            let mut gl = unsafe { get_internal_gl() };
            gl.flush();
            // gl.quad_gl.render_pass(None);
            // gl.quad_gl.viewport(None);
            if !(crate::mirror::receiver_enabled() && !crate::rephi::is_offline_ui_active()) {
                BILLBOARD.with(|it| {
                    let mut guard = it.borrow_mut();
                    let t = guard.1.now() as f32;
                    guard.0.render(&mut ui, t);
                });
            }
            crate::mirror::render_sender_hud(&mut ui);
            DIALOG.with(|it| {
                if let Some(dialog) = it.borrow_mut().as_mut() {
                    dialog.render(&mut ui, self.tm.now() as _);
                }
            });
            #[cfg(target_os = "windows")]
            if let Ok(mut guard) = DESKTOP_INPUT.lock() {
                if let Some(modal) = guard.as_mut() {
                    modal.render(&mut ui);
                }
            }
            let remove = FULL_LOADING.with(|it| {
                if let Some(loading) = it.borrow_mut().as_mut() {
                    if Arc::strong_count(&loading.keep_alive) > 1 {
                        if let Some(text) = loading.text.as_ref() {
                            ui.full_loading(text.clone(), self.tm.now() as _);
                        } else {
                            ui.full_loading_simple(self.tm.now() as _);
                        }
                        return false;
                    } else {
                        return true;
                    }
                }
                false
            });
            if remove {
                FULL_LOADING.take();
            }
            pop_camera_state();
        }
        Ok(())
    }

    pub fn pause(&mut self) -> Result<()> {
        self.paused = true;
        self.scenes.last_mut().unwrap().pause(&mut self.tm)
    }

    pub fn resume(&mut self) -> Result<()> {
        self.paused = false;
        self.scenes.last_mut().unwrap().resume(&mut self.tm)
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn should_exit(&self) -> bool {
        self.should_exit
    }

    /// Replace all active scenes after an unrecoverable failure.
    ///
    /// Scene destructors are isolated from the caller because a partially
    /// failed scene may itself contain a value whose destructor panics.
    pub fn replace_scene(&mut self, mut scene: Box<dyn Scene>) {
        let old = std::mem::take(&mut self.scenes);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(old)));
        self.times.clear();
        self.touches = None;
        self.paused = false;
        self.should_exit = false;
        // Any open dialog belongs to the destroyed scenes; its listener
        // closures captured their state, so drop it instead of letting it
        // overlay the crash scene and swallow its touches.
        DIALOG.with(|it| *it.borrow_mut() = None);
        #[cfg(target_os = "windows")]
        if let Ok(mut guard) = DESKTOP_INPUT.lock() {
            *guard = None;
        }
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = scene.enter(&mut self.tm, None);
        }));
        self.scenes.push(scene);
        self.last_update_time = self.tm.now();
    }
}

fn draw_background(tex: Texture2D) {
    let asp = screen_aspect();
    let top = 1. / asp;
    draw_image(tex, Rect::new(-1., -top, 2., top * 2.), ScaleType::CropCenter);
    draw_rectangle(-1., -top, 2., top * 2., Color::new(0., 0., 0., 0.3));
}

pub type LocalSceneTask = LocalTask<Result<NextScene>>;
