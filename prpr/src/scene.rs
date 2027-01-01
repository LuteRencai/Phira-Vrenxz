//! Scene management module.
#![allow(unused_macros)]

prpr_l10n::tl_file!("scene" ttl);

mod ending;
pub use ending::{EndingScene, RecordUpdateState};

mod crash;
pub use crash::{CrashCode, CrashScene};

mod game;
pub use game::{GameMode, GameScene, SimpleRecord, LAUNCH_FLASH, PAUSE_NOTIFY};

mod challenge;
pub use challenge::{
    badge_num, ChallengeConfig, ChallengeEndData, ChallengeRoundRecord, ChallengeSession, HpConfig, HpLoseCondition,
};

mod loading;
pub use loading::{BasicPlayer, FinishedStats, LoadingScene, SaveFn, UpdateFn, UploadFn};

use crate::{
    core::BOLD_FONT,
    ext::{
        draw_image, draw_parallelogram, draw_parallelogram_ex, screen_aspect, semi_black,
        semi_white, RectExt, LocalTask, SafeTexture, ScaleType, PARALLELOGRAM_SLOPE,
    },
    judge::Judge,
    time::TimeManager,
    ui::{message_sound, BillBoard, Dialog, DRectButton, Message, MessageHandle, MessageKind, TextPainter, Ui},
};
use anyhow::{Error, Result};
use cfg_if::cfg_if;
use inputbox::{
    InputBox,
};
use macroquad::prelude::*;
use std::{
    any::Any,
    borrow::Cow,
    cell::RefCell,
    sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex},
};
use tracing::warn;

/// 「用户把窗口放走了」——拉下通知栏、切到别的应用、Alt+Tab 都会置位。
/// 由 `GameScene::update` 取走并自动暂停：只停时间轴和音频，帧循环照常跑，
/// 这样暂停菜单还能画出来；玩家点「继续」才会重新开始。
pub static AUTO_PAUSE_REQUEST: AtomicBool = AtomicBool::new(false);

pub fn request_auto_pause() {
    AUTO_PAUSE_REQUEST.store(true, Ordering::SeqCst);
}

/// 取走（并清空）自动暂停请求；只有真正在打的谱面会消费它。
pub(crate) fn take_auto_pause_request() -> bool {
    AUTO_PAUSE_REQUEST.swap(false, Ordering::SeqCst)
}

#[derive(Default)]
pub enum NextScene {
    #[default]
    None,
    Pop,
    /// 直接截断到最近的主界面场景（课题结算返回用）。
    BackToMain,
    PopN(usize),
    PopWithResult(Box<dyn Any>),
    PopNWithResult(usize, Box<dyn Any>),
    Exit,
    Overlay(Box<dyn Scene>),
    Replace(Box<dyn Scene>),
}

/// 通用输入对话框的一次同步结果（字符下标，非字节）
pub struct DialogInputResult {
    pub changed: bool,
    pub sel: Option<(usize, usize)>,
    /// 光标位置（字符下标）；有选区时等于选区末端
    pub caret: usize,
    pub enter: bool,
    /// Esc 边沿（系统框吃掉键盘时由宿主轮询给出）
    pub escape: bool,
    /// 宿主的原生输入点是否真的拿到了键盘焦点。
    /// false 时输入对话框要退回游戏内按键处理，不然两边都收不到键。
    pub focused: bool,
}

/// 宿主程序（Windows）挂上来的原生输入点；挂上后输入对话框不再自己处理键盘，
/// 而是把文本交给系统 EDIT，再把自己的选区和回车结果读回来。
#[derive(Clone, Copy)]
pub struct DialogInputHooks {
    pub input: fn(&mut String, bool, bool) -> DialogInputResult,
    pub select_all: fn(),
    pub release: fn(),
    /// 输入框在窗口客户区里的像素位置 (x, y, w, h)：宿主据此把系统输入点/输入法候选窗挪过去
    pub place: fn(f32, f32, f32, f32),
}

static DIALOG_INPUT_HOOKS: Mutex<Option<DialogInputHooks>> = Mutex::new(None);

pub fn set_dialog_input(hooks: Option<DialogInputHooks>) {
    *DIALOG_INPUT_HOOKS.lock().unwrap() = hooks;
}

fn dialog_input_hooks() -> Option<DialogInputHooks> {
    *DIALOG_INPUT_HOOKS.lock().unwrap()
}

/// 关闭输入对话框统一走这里（顺便让原生输入点退场）
fn close_input_dialog() {
    INPUT_DIALOG.with(|it| *it.borrow_mut() = None);
    if let Some(h) = dialog_input_hooks() {
        (h.release)();
    }
}

thread_local! {
    pub static GLOBAL_OVERLAY: RefCell<Option<fn(&mut crate::ui::Ui)>> = const { RefCell::new(None) };
    /// 游玩场景每帧回调（拿到当前 Judge，供外部实时面板取分数）。
    pub static GLOBAL_FRAME: RefCell<Option<fn(&crate::judge::Judge)>> = const { RefCell::new(None) };
    pub static BILLBOARD: RefCell<(BillBoard, TimeManager)> = RefCell::new((BillBoard::new(), TimeManager::default()));
    pub static DIALOG: RefCell<Option<Dialog>> = const { RefCell::new(None) };
    pub static FULL_LOADING: RefCell<Option<FullLoadingView>> = const { RefCell::new(None) };
    pub static INPUT_DIALOG: RefCell<Option<InputDialog>> = const { RefCell::new(None) };
    /// 成就解锁横幅（独立于 BillBoard 消息：带图标与主题色的横幅，几秒后淡出）
    pub static ACH_BANNERS: RefCell<Vec<AchievementBanner>> = const { RefCell::new(Vec::new()) };
}

/// 是否有模态弹窗正开着（普通弹窗或输入框弹窗）。
/// 弹窗是半透明的，下面的页面/背景若继续动，会透过弹窗看起来在闪，所以调用方据此冻结动画。
pub fn dialog_open() -> bool {
    DIALOG.with(|it| it.borrow().is_some()) || INPUT_DIALOG.with(|it| it.borrow().is_some())
}

/// 触发游玩场景每帧回调（当前 Judge）。没有注册回调时是空操作。
pub fn fire_global_frame(judge: &crate::judge::Judge) {
    let cb = GLOBAL_FRAME.with(|f| *f.borrow());
    if let Some(cb) = cb {
        cb(judge);
    }
}

/// 一条成就解锁横幅
pub struct AchievementBanner {
    emoji: String,
    icon: Option<SafeTexture>,
    title: String,
    desc: String,
    color: Color,
    born: std::time::Instant,
}

/// 弹出成就解锁横幅（图标可选，未加载图标时显示 emoji 占位；颜色为 RGB 元组）
pub fn show_achievement_popup(emoji: &str, icon: Option<SafeTexture>, title: String, desc: String, color: (f32, f32, f32)) {
    let color = Color::new(color.0, color.1, color.2, 1.);
    ACH_BANNERS.with(|it| {
        let mut guard = it.borrow_mut();
        guard.push(AchievementBanner {
            emoji: emoji.to_string(),
            icon,
            title,
            desc,
            color,
            born: std::time::Instant::now(),
        });
        if guard.len() > 3 {
            guard.remove(0);
        }
    });
}

/// 每帧绘制成就横幅（淡入 → 停留 → 淡出），由顶层渲染器调用
pub static FPS_OVERLAY_ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub static FPS_OVERLAY_POSITION: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
pub static FPS_OVERLAY_VALUE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub fn set_fps_overlay(enabled: bool, position: u8, fps: f32) {
    use std::sync::atomic::Ordering;
    FPS_OVERLAY_ENABLED.store(enabled, Ordering::Relaxed);
    FPS_OVERLAY_POSITION.store(position.min(3), Ordering::Relaxed);
    FPS_OVERLAY_VALUE.store(fps.to_bits(), Ordering::Relaxed);
}

fn draw_fps_overlay(ui: &mut Ui) {
    use std::sync::atomic::Ordering;
    if !FPS_OVERLAY_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let fps = f32::from_bits(FPS_OVERLAY_VALUE.load(Ordering::Relaxed));
    if !fps.is_finite() || fps <= 0. {
        return;
    }
    let pos = FPS_OVERLAY_POSITION.load(Ordering::Relaxed);
    let (x, y, ax, ay) = match pos {
        1 => (0.95, -ui.top + 0.035, 1., 0.),
        2 => (-0.95, ui.top - 0.035, 0., 1.),
        3 => (0.95, ui.top - 0.035, 1., 1.),
        _ => (-0.95, -ui.top + 0.035, 0., 0.),
    };
    ui.text(format!("FPS {fps:.0}  {:.1}ms", 1000. / fps))
        .pos(x, y)
        .anchor(ax, ay)
        .size(0.42)
        .color(Color::new(1., 1., 1., 0.72))
        .draw();
}

pub fn render_achievement_banners(ui: &mut Ui) {
    const LIFETIME: f32 = 3.4;
    const IN: f32 = 0.22;
    const OUT: f32 = 0.38;
    let now = std::time::Instant::now();
    ACH_BANNERS.with(|it| {
        let mut guard = it.borrow_mut();
        guard.retain(|b| now.duration_since(b.born).as_secs_f32() < LIFETIME);
        let n = guard.len() as f32;
        let top = ui.top.max(0.05);
        for (k, b) in guard.iter().enumerate() {
            let age = now.duration_since(b.born).as_secs_f32();
            // alpha：短促淡入 + 末尾淡出
            let alpha = ((age / IN).min(1.) * ((LIFETIME - age) / OUT).clamp(0., 1.)).max(0.);
            if alpha <= 0. {
                continue;
            }
            // 入场：从上方 0.02 处滑落并轻微放大，营造"弹出"感
            let t_in = (age / IN).min(1.);
            let ease = 1. - (1. - t_in).powi(3);
            let slide = (1. - ease) * 0.022;
            let w = 0.60f32;
            let h = 0.16f32;
            let y_center = -top + 0.17 + 0.205 * (n - 1. - k as f32) - slide;
            let r = Rect::new(-w / 2., y_center - h / 2., w, h);
            let a = alpha;
            let accent = Color::new(b.color.r, b.color.g, b.color.b, a);

            // 阴影：一层下偏移的暗圆角，让卡片"浮"起来
            let shadow = Rect::new(r.x, r.y + 0.009, r.w, r.h).rounded(0.024);
            ui.fill_path(&shadow, Color::new(0., 0., 0., 0.34 * a));

            // 卡片：实心冷灰渐变（上略亮下更暗），避免背景透出来把文字糊掉
            let card = r.rounded(0.024);
            ui.fill_path(
                &card,
                (
                    Color::new(0.082, 0.094, 0.125, a),
                    (0., 0.),
                    Color::new(0.022, 0.026, 0.038, a),
                    (0., r.h),
                ),
            );
            // 极细描边
            ui.stroke_path(&card, 0.0011, semi_white(0.14 * a));

            // 左侧稀有度竖条（圆角，贴内边距）
            let bar = Rect::new(r.x + 0.012, r.y + 0.016, 0.005, r.h - 0.032).rounded(0.0025);
            ui.fill_path(&bar, accent);

            // 图标：圆角方块底 + 图标本体（未加载图标时用 emoji 占位）
            let chip = 0.105f32;
            let chip_r = Rect::new(r.x + 0.026, r.y + (h - chip) / 2., chip, chip);
            ui.fill_path(
                &chip_r.rounded(0.02),
                Color::new(b.color.r * 0.55, b.color.g * 0.55, b.color.b * 0.55, 0.36 * a),
            );
            ui.stroke_path(&chip_r.rounded(0.02), 0.0012, Color::new(b.color.r, b.color.g, b.color.b, 0.5 * a));
            if let Some(tex) = &b.icon {
                // ScaleType::Fit 在引擎里是拉伸填满矩形，必须自己按贴图宽高比缩放，
                // 否则非正方形图标（如带 "/50" 数字的长条图）会被压扁
                let pad = 0.014;
                let box_r = chip_r.feather(-pad);
                let ar = tex.width() / tex.height();
                let (iw, ih) = if ar >= 1. {
                    (box_r.w, box_r.w / ar)
                } else {
                    (box_r.h * ar, box_r.h)
                };
                let ir = Rect::new(box_r.center().x - iw * 0.5, box_r.center().y - ih * 0.5, iw, ih);
                draw_image(**tex, ir, ScaleType::Fit);
            } else {
                ui.text(&b.emoji)
                    .pos(chip_r.center().x, chip_r.center().y)
                    .anchor(0.5, 0.5)
                    .size(0.34)
                    .color(Color::new(1., 1., 1., a))
                    .draw();
            }

            // 文本块：成就名 + 描述（两行，纵向居中）
            let tx = chip_r.right() + 0.026;
            let text_w = r.right() - tx - 0.028;
            ui.text(&b.title)
                .pos(tx, r.y + h * 0.38)
                .anchor(0., 0.5)
                .size(0.36)
                .max_width(text_w)
                .color(Color::new(1., 1., 1., a))
                .draw();
            ui.text(&b.desc)
                .pos(tx, r.y + h * 0.74)
                .anchor(0., 0.5)
                .size(0.20)
                .max_width(text_w)
                .color(Color::new(0.74, 0.78, 0.86, 0.88 * a))
                .draw();

            // 底部剩余时间进度线（稀有度色，随停留缩短）
            let remain = ((LIFETIME - age) / LIFETIME).clamp(0., 1.);
            let line_w = (r.w - 0.05) * remain;
            if line_w > 0.002 {
                draw_rectangle(r.x + 0.025, r.bottom() - 0.010, line_w, 0.0028, Color::new(b.color.r, b.color.g, b.color.b, 0.75 * a));
            }
        }
    });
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
        message_sound();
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

pub struct InputDialog {
    id: String,
    title: String,
    prompt: String,
    text: String,
    password: bool,
    multiline: bool,
    ok_label: String,
    cancel_label: String,
    ok_btn: DRectButton,
    cancel_btn: DRectButton,
    select_all_btn: DRectButton,
    copy_btn: DRectButton,
    paste_btn: DRectButton,
    enter_time: f32,
    cursor: usize,
    cursor_timer: f32,
    delete_hold: f32,
    selection: Option<(usize, usize)>,
    opened_at: f64,
}

/// 一段文本在指定字号下的像素宽度（多行折行排版、光标定位用）
fn str_w(ui: &mut Ui, s: &str, size: f32) -> f32 {
    if s.is_empty() {
        return 0.;
    }
    ui.text(s).size(size).no_baseline().measure().w
}

impl InputDialog {
    fn new(id: String, config: InputBox) -> Self {
        let password = matches!(config.mode, inputbox::InputMode::Password);
        let multiline = matches!(config.mode, inputbox::InputMode::Multiline);
        let text = config.default.to_string();
        // 清空打开前累积的字符事件，避免自动输入一长串字符
        while get_char_pressed().is_some() {}
        Self {
            id,
            title: config.title.map(|s| s.to_string()).unwrap_or_default(),
            prompt: config.prompt.map(|s| s.to_string()).unwrap_or_default(),
            cursor: text.len(),
            text,
            password,
            multiline,
            ok_label: config.ok_label.map(|s| s.to_string()).unwrap_or_else(|| "OK".to_string()),
            cancel_label: config.cancel_label.map(|s| s.to_string()).unwrap_or_else(|| "Cancel".to_string()),
            ok_btn: DRectButton::new(),
            cancel_btn: DRectButton::new(),
            select_all_btn: DRectButton::new(),
            copy_btn: DRectButton::new(),
            paste_btn: DRectButton::new(),
            enter_time: f32::NAN,
            cursor_timer: 0.,
            delete_hold: 0.,
            selection: None,
            opened_at: macroquad::time::get_time(),
        }
    }

    fn confirm(&self) {
        INPUT_TEXT.lock().unwrap().1 = Some(self.text.clone());
        set_ime_enabled(false);
        android_show_keyboard(false);
        if let Some(h) = dialog_input_hooks() {
            (h.release)();
        }
    }

    fn cancel(&self) {
        *INPUT_CANCELLED.lock().unwrap() = Some(self.id.clone());
        set_ime_enabled(false);
        android_show_keyboard(false);
        if let Some(h) = dialog_input_hooks() {
            (h.release)();
        }
    }

    fn select_all(&mut self) {
        self.selection = Some((0, self.text.len()));
        self.cursor = self.text.len();
        if let Some(h) = dialog_input_hooks() {
            (h.select_all)();
        }
    }

    fn copy_selection(&mut self) {
        let text = match self.selection {
            Some((s, e)) if s < e => self.text[s..e].to_string(),
            // 没有选中时点「复制」也复制整段，避免按钮看起来没反应
            _ => self.text.clone(),
        };
        if !text.is_empty() {
            unsafe { get_internal_gl() }.quad_context.clipboard_set(&text);
        }
    }

    fn cut_selection(&mut self) {
        if let Some((s, e)) = self.selection.take() {
            if s < e {
                let text = self.text[s..e].to_string();
                unsafe { get_internal_gl() }.quad_context.clipboard_set(&text);
                self.text.replace_range(s..e, "");
                self.cursor = s;
            }
        }
    }

    fn paste_clipboard(&mut self) {
        if let Some(clip) = unsafe { get_internal_gl() }.quad_context.clipboard_get() {
            if let Some((s, e)) = self.selection.take() {
                if s < e {
                    self.text.replace_range(s..e, "");
                    self.cursor = s;
                }
            }
            self.text.insert_str(self.cursor, &clip);
            self.cursor += clip.len();
        }
    }

    fn backspace(&mut self) {
        if let Some((s, e)) = self.selection.take() {
            self.text.replace_range(s..e, "");
            self.cursor = s;
        } else if self.cursor > 0 {
            let mut idx = self.cursor - 1;
            while idx > 0 && !self.text.is_char_boundary(idx) {
                idx -= 1;
            }
            self.text.replace_range(idx..self.cursor, "");
            self.cursor = idx;
        }
    }

    fn delete_forward(&mut self) {
        if let Some((s, e)) = self.selection.take() {
            self.text.replace_range(s..e, "");
            self.cursor = s;
        } else if self.cursor < self.text.len() {
            let mut idx = self.cursor + 1;
            while idx < self.text.len() && !self.text.is_char_boundary(idx) {
                idx += 1;
            }
            self.text.replace_range(self.cursor..idx, "");
        }
    }

    fn update_keyboard(&mut self) -> bool {
        // 打开后的短暂预热期丢弃字符事件，避免菜单按键/输入法初始化把整串字符灌进来。
        if macroquad::time::get_time() < self.opened_at + 0.25 {
            while get_char_pressed().is_some() {}
            // Keep the dialog alive during the warm-up frame.  Returning false
            // here used to make the caller drop the just-opened input box.
            return true;
        }
        // While the IME is composing (pinyin, candidates...), Backspace belongs
        // to the IME, not to the text box.  Swallow this frame so deleting an
        // IME candidate does not also delete committed text or reach the scene.
        if ime_composing() {
            while get_char_pressed().is_some() {}
            return true;
        }
        // Windows（宿主挂了原生输入点）：把键盘整个交给系统 EDIT，文本/光标/选区
        // 都从它同步回来；多行对话框的回车由 EDIT 自己换成换行符。
        if let Some(h) = dialog_input_hooks() {
            let res = (h.input)(&mut self.text, self.password, self.multiline);
            let sel = res.sel;
            let to_byte = |text: &str, idx: usize| -> usize {
                text.char_indices().nth(idx).map(|(i, _)| i).unwrap_or(text.len())
            };
            // 只有系统框真的拿到焦点（或它改了文本）时，才用它的光标/选区覆盖自己的：
            // 没焦点时用它的位置会把游戏内输入的光标顶回开头。
            if res.focused || res.changed {
                self.cursor = to_byte(&self.text, res.caret);
                if res.changed {
                    self.selection = None;
                }
                if let Some((s, e)) = sel {
                    let bs = to_byte(&self.text, s);
                    let be = to_byte(&self.text, e);
                    if bs < be {
                        self.selection = Some((bs, be));
                    } else {
                        self.selection = None;
                    }
                }
            }
            if res.escape || is_key_pressed(KeyCode::Escape) {
                self.cancel();
                return false;
            }
            if res.enter && !self.multiline {
                self.confirm();
                return false;
            }
            if res.focused {
                // 键盘在系统框里：本帧的字符队列归它，游戏内别再重复插一遍
                while get_char_pressed().is_some() {}
                return true;
            }
            // 系统框没拿到键盘（比如刚点过窗口）：落到下面的游戏内按键路径，
            // 保证"输入不了"不会发生；文本下一帧会自动推回系统框。
        }
        // Windows 上 IME 有时会吃掉 Ctrl 组合键；用物理键状态兜底。
        if let Some(shortcut) = crate::shortcut::poll() {
            match shortcut {
                crate::shortcut::Shortcut::SelectAll => self.select_all(),
                crate::shortcut::Shortcut::Copy => self.copy_selection(),
                crate::shortcut::Shortcut::Cut => self.cut_selection(),
                crate::shortcut::Shortcut::Paste => self.paste_clipboard(),
            }
            while get_char_pressed().is_some() {}
            return true;
        }
        let ctrl = is_key_down(KeyCode::LeftControl) || is_key_down(KeyCode::RightControl);
        // 键盘路径：按键能识别时直接用；处理完把本帧字符队列清掉，
        // 避免 Ctrl+A / Ctrl+V 同时产生 'a' / 'v' 字符被插进文本框。
        if ctrl {
            let mut handled = true;
            if is_key_pressed(KeyCode::A) {
                self.select_all();
            } else if is_key_pressed(KeyCode::C) {
                self.copy_selection();
            } else if is_key_pressed(KeyCode::X) {
                self.cut_selection();
            } else if is_key_pressed(KeyCode::V) {
                self.paste_clipboard();
            } else {
                handled = false;
            }
            if handled {
                while get_char_pressed().is_some() {}
                return true;
            }
        }
        let mut input = String::new();
        let mut backspace_char = false;
        let mut accepted = 0usize;
        while let Some(c) = get_char_pressed() {
            if accepted >= 64 { break; }
            accepted += 1;
            // Windows/IME 把 Ctrl 组合键作为控制字符送进来时也能生效。
            match c {
                '\u{1}' => {
                    self.select_all();
                    continue;
                }
                '\u{3}' => {
                    self.copy_selection();
                    continue;
                }
                '\u{18}' => {
                    self.cut_selection();
                    continue;
                }
                '\u{16}' => {
                    self.paste_clipboard();
                    continue;
                }
                _ => {}
            }
            if c == '\r' || c == '\n' {
                if self.multiline {
                    input.push('\n');
                } else {
                    self.confirm();
                    return false;
                }
                continue;
            }
            if c == '\u{8}' {
                // 键盘连发时 Backspace 以字符 8 重复到达；首帧交给下面的按键逻辑。
                if !is_key_pressed(KeyCode::Backspace) {
                    self.backspace();
                    backspace_char = true;
                }
                continue;
            }
            if c == '\u{7f}' {
                if !is_key_pressed(KeyCode::Delete) {
                    self.delete_forward();
                    backspace_char = true;
                }
                continue;
            }
            if c.is_control() && c != '\t' {
                continue;
            }
            input.push(c);
        }
        if !input.is_empty() {
            if let Some((s, e)) = self.selection.take() {
                self.text.replace_range(s..e, "");
                self.cursor = s;
            }
            // macroquad on Windows delivers this frame's char queue in reverse
            // order, so reverse it back before inserting.
            let reversed: String = input.chars().rev().collect();
            self.text.insert_str(self.cursor, &reversed);
            self.cursor += input.len();
        }
        // 按住 Backspace / Delete 连续删除（首次立即删，之后约 0.33s 后开始连发）
        if is_key_pressed(KeyCode::Backspace) {
            self.backspace();
            self.delete_hold = 0.;
        } else if is_key_pressed(KeyCode::Delete) {
            self.delete_forward();
            self.delete_hold = 0.;
        } else if !backspace_char && (is_key_down(KeyCode::Backspace) || is_key_down(KeyCode::Delete)) {
            self.delete_hold += get_frame_time().min(0.1);
            if self.delete_hold >= 0.33 {
                if is_key_down(KeyCode::Backspace) {
                    self.backspace();
                } else {
                    self.delete_forward();
                }
                self.delete_hold = 0.30;
            }
        } else {
            self.delete_hold = 0.;
        }
        if is_key_pressed(KeyCode::Left) {
            let shift = is_key_down(KeyCode::LeftShift) || is_key_down(KeyCode::RightShift);
            let anchor = self.cursor;
            let mut idx = if self.cursor > 0 { self.cursor - 1 } else { 0 };
            while idx > 0 && !self.text.is_char_boundary(idx) {
                idx -= 1;
            }
            if shift {
                // Shift+← 扩展选区：选中从选区另一端起的高亮
                let end = self.selection.and_then(|(s, _)| if s == self.cursor { None } else { Some(self.cursor) }).unwrap_or(anchor);
                self.cursor = idx;
                let (s, e) = (end.min(self.cursor), end.max(self.cursor));
                if s != e {
                    self.selection = Some((s, e));
                } else {
                    self.selection = None;
                }
            } else {
                self.selection = None;
                self.cursor = idx;
            }
        }
        if is_key_pressed(KeyCode::Right) {
            let shift = is_key_down(KeyCode::LeftShift) || is_key_down(KeyCode::RightShift);
            let anchor = self.cursor;
            let mut idx = self.cursor + 1;
            while idx < self.text.len() && !self.text.is_char_boundary(idx) {
                idx += 1;
            }
            if shift {
                let end = self.selection.and_then(|(_, e)| if e == self.cursor { None } else { Some(self.cursor) }).unwrap_or(anchor);
                self.cursor = idx.min(self.text.len());
                let (s, e) = (end.min(self.cursor), end.max(self.cursor));
                if s != e {
                    self.selection = Some((s, e));
                } else {
                    self.selection = None;
                }
            } else {
                self.selection = None;
                self.cursor = idx.min(self.text.len());
            }
        }
        let shift_down = is_key_down(KeyCode::LeftShift) || is_key_down(KeyCode::RightShift);
        if is_key_pressed(KeyCode::Home) {
            let end = if shift_down { self.cursor } else { 0 };
            self.cursor = 0;
            if shift_down && end != 0 {
                self.selection = Some((0, end));
            } else if !shift_down {
                self.selection = None;
            }
        }
        if is_key_pressed(KeyCode::End) {
            let end = if shift_down { self.cursor } else { self.text.len() };
            self.cursor = self.text.len();
            if shift_down && end != self.text.len() {
                self.selection = Some((end, self.text.len()));
            } else if !shift_down {
                self.selection = None;
            }
        }
        if is_key_pressed(KeyCode::Enter) && !self.multiline {
            self.confirm();
            return false;
        }
        if is_key_pressed(KeyCode::Escape) {
            self.cancel();
            return false;
        }
        true
    }

    fn touch(&mut self, touch: &Touch, t: f32) -> bool {
        if self.select_all_btn.touch(touch, t) {
            self.select_all();
            return true;
        }
        if self.copy_btn.touch(touch, t) {
            self.copy_selection();
            return true;
        }
        if self.paste_btn.touch(touch, t) {
            self.paste_clipboard();
            return true;
        }
        if self.ok_btn.touch(touch, t) {
            self.confirm();
            return false;
        }
        if self.cancel_btn.touch(touch, t) {
            self.cancel();
            return false;
        }
        true
    }

    fn render(&mut self, ui: &mut Ui, t: f32) {
        if self.enter_time.is_nan() {
            self.enter_time = t;
        }
        self.cursor_timer += get_frame_time();

        let p = ((t - self.enter_time) / 0.2).clamp(0., 1.);
        let ease = 1. - (1. - p).powi(3);
        ui.fill_rect(ui.screen_rect(), semi_black(0.55 * ease));

        let w = 0.9;
        let h = if self.multiline { 0.80 } else { 0.42 };
        let scale = 0.92 + 0.08 * ease;
        let wr = Rect::new(-w * scale / 2., -h * scale / 2., w * scale, h * scale);
        let l = wr.h * PARALLELOGRAM_SLOPE;

        // 平行四边形底板（与“提示弹窗”一致的样式）
        draw_parallelogram_ex(
            wr,
            None,
            Color::new(0., 0., 0., 0.62 * ease),
            Color::new(0., 0., 0., 0.62 * ease),
            true,
        );
        draw_parallelogram(wr, None, Color::new(1., 1., 1., 0.09 * ease), false);

        let pad = 0.05;
        let cx = wr.x + l + pad;
        let cw = wr.w - l - pad * 2.;

        // 顶边高光（平行四边形上边缘）
        ui.fill_rect(Rect::new(wr.x + l, wr.y, wr.w - l, 0.004), Color::new(1., 1., 1., 0.12 * ease));

        ui.text(&self.title)
            .pos(cx, wr.y + pad)
            .size(0.48)
            .color(Color::new(1., 1., 1., ease))
            .draw_using(&BOLD_FONT);

        let mut y = wr.y + pad + 0.075;
        if !self.prompt.is_empty() {
            let r = ui
                .text(&self.prompt)
                .pos(cx, y)
                .size(0.32)
                .color(semi_white(0.65 * ease))
                .max_width(cw)
                .multiline()
                .draw();
            y = r.bottom() + 0.03;
        }

        // 底部按钮先算：多行输入框要把中间的空档吃满，顶到快捷键那一行上面
        let bh = 0.065;
        let bw = 0.16;
        let gap = 0.025;
        let by = wr.bottom() - bh - pad;
        let right_edge = wr.right() - l - pad;
        let ok_r = Rect::new(right_edge - bw, by, bw, bh);
        let cancel_r = Rect::new(ok_r.x - gap - bw, by, bw, bh);
        let sb_h = 0.055;
        let sb_y = by - sb_h - 0.006;

        let input_h = if self.multiline {
            (sb_y - y - 0.012).max(0.15)
        } else {
            0.075
        };
        let input_r = Rect::new(cx, y, cw, input_h);
        let il = input_r.h * PARALLELOGRAM_SLOPE;
        // 输入框：平行四边形暗底 + 蓝色细描边
        draw_parallelogram(
            input_r.feather(0.0025),
            None,
            Color::new(0.4, 0.6, 1., 0.35 * ease),
            false,
        );
        draw_parallelogram(input_r, None, Color::new(0.08, 0.09, 0.13, 0.98 * ease), false);

        // 告诉宿主输入框在哪（像素）：它把隐形系统输入点挪到这儿，
        // 输入法候选窗才不会钉在窗口左上角
        if let Some(h) = dialog_input_hooks() {
            let vp = crate::ext::get_viewport();
            let gr = ui.rect_to_global(input_r);
            let sx = vp.2 as f32 / 2.;
            let sy = vp.3 as f32 / (2. * ui.top).max(1e-3);
            (h.place)(vp.0 as f32 + (gr.x + 1.) * sx, vp.1 as f32 + (gr.y + ui.top) * sy, gr.w * sx, gr.h * sy);
        }

        let display: String = if self.password {
            self.text.chars().map(|_| '*').collect()
        } else {
            self.text.clone()
        };
        let before_cursor: String = if self.password {
            self.text[..self.cursor].chars().map(|_| '*').collect()
        } else {
            self.text[..self.cursor].to_string()
        };

        let text_size = 0.38;
        let text_x0 = input_r.x + il + 0.015;
        let text_y = input_r.center().y;
        let text_max_w = (input_r.w - il - 0.06).max(0.02);
        let placeholder = !self.prompt.is_empty() && self.text.is_empty();

        if self.multiline {
            // ---- 多行：自己按宽度折行，一行一行画；行数放不下时跟着光标纵向滚动 ----
            // 输入框是平行四边形，右边线越往下越往左收，折行宽度按最窄处（底部）算，免得文字戳出框外
            let wrap_w = (cw - il - 0.045).max(0.06);
            let chars: Vec<char> = display.chars().collect();
            let widths: Vec<f32> = chars
                .iter()
                .map(|c| str_w(ui, &c.to_string(), text_size))
                .collect();
            let line_h = ui
                .text("国Ag")
                .size(text_size)
                .no_baseline()
                .measure()
                .h
                .max(0.001)
                * 1.5;
            let mut lines: Vec<(usize, usize)> = Vec::new();
            let mut start = 0usize;
            let mut w = 0f32;
            for (i, c) in chars.iter().enumerate() {
                if *c == '\n' {
                    lines.push((start, i));
                    start = i + 1;
                    w = 0.;
                    continue;
                }
                if i > start && w + widths[i] > wrap_w {
                    lines.push((start, i));
                    start = i;
                    w = 0.;
                }
                w += widths[i];
            }
            lines.push((start, chars.len()));
            if lines.is_empty() {
                lines.push((0, 0));
            }

            let caret_chars = self.text[..self.cursor.min(self.text.len())].chars().count();
            let mut caret_line = 0usize;
            for (li, (_, e)) in lines.iter().enumerate() {
                caret_line = li;
                if caret_chars <= *e {
                    break;
                }
            }
            let rows = ((input_r.h - 0.02) / line_h).floor().max(1.) as usize;
            let scroll_lines = if caret_line + 1 > rows { caret_line + 1 - rows } else { 0 };
            let line_top = input_r.y + 0.01;
            let center_of = |li: usize| line_top + (li - scroll_lines) as f32 * line_h + line_h * 0.5;

            ui.scissor(input_r, |ui| {
                if placeholder {
                    ui.text(&self.prompt)
                        .pos(text_x0, center_of(0))
                        .anchor(0., 0.5)
                        .max_width(wrap_w)
                        .size(text_size)
                        .color(semi_white(0.35 * ease))
                        .draw();
                }
                // 选区：跨行的话每行各画一段
                if let Some((s, e)) = self.selection {
                    if s < e {
                        let sc = self.text[..s].chars().count();
                        let ec = self.text[..e].chars().count();
                        for (li, (ls, le)) in lines.iter().enumerate() {
                            if li < scroll_lines || li >= scroll_lines + rows {
                                continue;
                            }
                            let a = sc.max(*ls);
                            let b = ec.min(*le);
                            if a >= b {
                                continue;
                            }
                            let pre: String = chars[*ls..a].iter().collect();
                            let full: String = chars[*ls..b].iter().collect();
                            let x0 = text_x0 + str_w(ui, &pre, text_size);
                            let x1 = text_x0 + str_w(ui, &full, text_size);
                            let cy = center_of(li);
                            ui.fill_rect(
                                Rect::new(x0, cy - line_h * 0.44, (x1 - x0).max(0.002), line_h * 0.86),
                                Color::new(0.2, 0.4, 0.8, 0.5 * ease),
                            );
                        }
                    }
                }
                for (li, (ls, le)) in lines.iter().enumerate().skip(scroll_lines).take(rows) {
                    if ls == le {
                        continue;
                    }
                    let s: String = chars[*ls..*le].iter().collect();
                    ui.text(&s)
                        .pos(text_x0, center_of(li))
                        .anchor(0., 0.5)
                        .size(text_size)
                        .color(Color::new(1., 1., 1., ease))
                        .draw();
                }
                if !placeholder && (self.cursor_timer % 1.0) < 0.5 {
                    let cl = caret_line.min(lines.len() - 1);
                    let (ls, le) = lines[cl];
                    let col = caret_chars.saturating_sub(ls).min(le - ls);
                    let pre: String = chars[ls..ls + col].iter().collect();
                    let cx = text_x0 + str_w(ui, &pre, text_size);
                    let cy = center_of(cl);
                    ui.fill_rect(
                        Rect::new(cx, cy - line_h * 0.42, 0.0025, line_h * 0.84),
                        Color::new(0.4, 0.6, 1., ease),
                    );
                }
            });
        } else {
            let before_w = ui.text(&before_cursor).size(text_size).measure().w;
            // 单行输入横向滚动：光标跑到框外时让文本跟着左移，光标始终留在框内。
            let scroll = (before_w - text_max_w + text_size * 0.6).max(0.);
            let text_x = text_x0 - scroll;

            ui.scissor(input_r, |ui| {
                if let Some((s, e)) = self.selection {
                    if s < e {
                        let before_sel: String = if self.password {
                            self.text[..s].chars().map(|_| '*').collect()
                        } else {
                            self.text[..s].to_string()
                        };
                        let sel_text: String = if self.password {
                            self.text[s..e].chars().map(|_| '*').collect()
                        } else {
                            self.text[s..e].to_string()
                        };
                        let off_x = ui.text(&before_sel).size(text_size).measure().w;
                        let sel_w = ui.text(&sel_text).size(text_size).measure().w;
                        ui.fill_rect(
                            Rect::new(text_x + off_x, input_r.y + 0.01, sel_w, input_r.h - 0.02),
                            Color::new(0.2, 0.4, 0.8, 0.5 * ease),
                        );
                    }
                }

                if placeholder {
                    ui.text(&self.prompt)
                        .pos(text_x, text_y)
                        .anchor(0., 0.5)
                        .max_width(text_max_w)
                        .size(text_size)
                        .color(semi_white(0.35 * ease))
                        .draw();
                } else {
                    // 不设 max_width：超长文本由 scissor 裁掉，配合上面的横向滚动。
                    ui.text(&display)
                        .pos(text_x, text_y)
                        .anchor(0., 0.5)
                        .size(text_size)
                        .color(Color::new(1., 1., 1., ease))
                        .draw();
                }

                if !placeholder && (self.cursor_timer % 1.0) < 0.5 {
                    let cursor_x = text_x + before_w;
                    ui.fill_rect(
                        Rect::new(cursor_x, input_r.y + 0.012, 0.0025, input_r.h - 0.024),
                        Color::new(0.4, 0.6, 1., ease),
                    );
                }
            });
        }

        // 文本快捷键按钮（键盘/IME 拦截 Ctrl 时也能用鼠标完成复制粘贴）
        let sb_h = 0.055;
        let sb_w = 0.16;
        let sb_gap = 0.02;
        let mut draw_small = |ui: &mut Ui, btn: &mut DRectButton, r: Rect, label: &str| {
            btn.inner.set(ui, r);
            let v = if btn.inner.touching() { 0.30 } else { 0.16 };
            draw_parallelogram(r, None, Color::new(v, v, v + 0.05, 0.92 * ease), true);
            let ss = 0.05;
            draw_parallelogram(
                Rect::new(r.x + r.w * (1. - ss), r.y, r.w * ss, r.h),
                None,
                Color::new(1., 1., 1., 0.75 * ease),
                false,
            );
            let ct = r.center();
            ui.text(label)
                .pos(ct.x, ct.y)
                .anchor(0.5, 0.5)
                .no_baseline()
                .size(0.24)
                .color(semi_white(0.9 * ease))
                .max_width(r.w)
                .draw();
        };
        draw_small(
            ui,
            &mut self.select_all_btn,
            Rect::new(cx, sb_y, sb_w, sb_h),
            ttl!("select-all").as_ref(),
        );
        draw_small(
            ui,
            &mut self.copy_btn,
            Rect::new(cx + (sb_w + sb_gap), sb_y, sb_w, sb_h),
            ttl!("copy").as_ref(),
        );
        draw_small(
            ui,
            &mut self.paste_btn,
            Rect::new(cx + (sb_w + sb_gap) * 2., sb_y, sb_w, sb_h),
            ttl!("paste").as_ref(),
        );

        self.cancel_btn.inner.set(ui, cancel_r);
        let cv = if self.cancel_btn.inner.touching() { 0.3 } else { 0.16 };
        draw_parallelogram(cancel_r, None, Color::new(cv, cv, cv + 0.05, 0.92 * ease), true);
        let ss = 0.05;
        draw_parallelogram(
            Rect::new(cancel_r.x + cancel_r.w * (1. - ss), cancel_r.y, cancel_r.w * ss, cancel_r.h),
            None,
            Color::new(1., 1., 1., 0.9 * ease),
            false,
        );
        let ct = cancel_r.center();
        ui.text(&self.cancel_label)
            .pos(ct.x, ct.y)
            .anchor(0.5, 0.5)
            .no_baseline()
            .size(0.34)
            .color(semi_white(0.85 * ease))
            .max_width(cancel_r.w)
            .draw();

        self.ok_btn.inner.set(ui, ok_r);
        let ob = if self.ok_btn.inner.touching() {
            Color::new(0.45, 0.65, 1., 0.95 * ease)
        } else {
            Color::new(0.3, 0.5, 0.95, 0.95 * ease)
        };
        draw_parallelogram(ok_r, None, ob, true);
        draw_parallelogram(
            Rect::new(ok_r.x + ok_r.w * (1. - ss), ok_r.y, ok_r.w * ss, ok_r.h),
            None,
            Color::new(1., 1., 1., 0.9 * ease),
            false,
        );
        let ct = ok_r.center();
        ui.text(&self.ok_label)
            .pos(ct.x, ct.y)
            .anchor(0.5, 0.5)
            .no_baseline()
            .size(0.34)
            .color(Color::new(1., 1., 1., ease))
            .max_width(ok_r.w)
            .draw_using(&BOLD_FONT);
    }
}

#[cfg(windows)]
#[link(name = "imm32")]
extern "system" {
    fn GetActiveWindow() -> *mut std::ffi::c_void;
    fn ImmGetContext(hwnd: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    fn ImmSetOpenStatus(himc: *mut std::ffi::c_void, fopen: i32);
    fn ImmGetCompositionStringW(
        himc: *mut std::ffi::c_void,
        index: u32,
        buf: *mut std::ffi::c_void,
        len: u32,
    ) -> i32;
    fn ImmReleaseContext(hwnd: *mut std::ffi::c_void, himc: *mut std::ffi::c_void) -> i32;
}

#[cfg(windows)]
fn ime_composing() -> bool {
    const GCS_COMPSTR: u32 = 0x0008;
    unsafe {
        let hwnd = GetActiveWindow();
        if hwnd.is_null() {
            return false;
        }
        let himc = ImmGetContext(hwnd);
        if himc.is_null() {
            return false;
        }
        let len = ImmGetCompositionStringW(himc, GCS_COMPSTR, std::ptr::null_mut(), 0);
        ImmReleaseContext(hwnd, himc);
        len > 0
    }
}

#[cfg(not(windows))]
fn ime_composing() -> bool {
    false
}

#[cfg(windows)]
fn set_ime_enabled(enabled: bool) {
    unsafe {
        let hwnd = GetActiveWindow();
        if hwnd.is_null() {
            return;
        }
        let himc = ImmGetContext(hwnd);
        if himc.is_null() {
            return;
        }
        ImmSetOpenStatus(himc, if enabled { 1 } else { 0 });
        ImmReleaseContext(hwnd, himc);
    }
}

// 注意：set_ime_enabled 只在 Windows 上操作系统 IME 状态；
// Android 的软键盘只能在“确实打开/关闭输入框”时弹出/收起，
// 不能在这里统一挂钩（否则退出谱面等恢复 IME 的调用也会误弹键盘）。
#[cfg(not(windows))]
fn set_ime_enabled(_enabled: bool) {}

/// Android：打开/关闭软键盘（真正弹输入框时才调用）。
#[cfg(target_os = "android")]
pub fn android_show_keyboard(show: bool) {
    unsafe { get_internal_gl() }.quad_context.show_keyboard(show);
}
#[cfg(not(target_os = "android"))]
pub fn android_show_keyboard(_show: bool) {}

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
    #[cfg(target_os = "ios")]
    {
        // 不再用 inputbox 的 IOS 后端：它按 connectedScenes→keyWindow 找控制器，
        // miniquad 自建的 window 常常不挂在 scene 上 → 找不到 / 弹在不可见 window 里，
        // 表现就是「点了没弹窗」。这里用自己的实现，找不到就直接退回游戏内输入框。
        let req = crate::ios_input::Request {
            title: config.title.as_deref().unwrap_or_default().to_string(),
            prompt: config.prompt.as_deref().map(|it| it.to_string()),
            text: config.default.to_string(),
            secure: matches!(config.mode, inputbox::InputMode::Password),
            ok: config.ok_label.as_deref().unwrap_or_default().to_string(),
            cancel: config.cancel_label.as_deref().unwrap_or_default().to_string(),
        };
        let id2 = id.clone();
        let res = crate::ios_input::show(req, move |text| match text {
            Some(text) => return_input(id2, text),
            None => {
                *INPUT_CANCELLED.lock().unwrap() = Some(id2);
            }
        });
        if res.is_ok() {
            return;
        }
        warn!("ios native input unavailable: {:?}, falling back to in-game dialog", res.err());
        INPUT_DIALOG.with(|it| *it.borrow_mut() = Some(InputDialog::new(id, config)));
        if dialog_input_hooks().is_none() {
            set_ime_enabled(true);
        }
        return;
    }
    INPUT_DIALOG.with(|it| *it.borrow_mut() = Some(InputDialog::new(id, config)));
    // 有原生输入点时不要再开游戏自己的 IME，否则两边同时合成
    if dialog_input_hooks().is_none() {
        set_ime_enabled(true);
    }
    android_show_keyboard(true);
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



                #[unsafe(super = NSObject)]
                #[thread_kind = MainThreadOnly]
                struct PickerDelegate;


                unsafe impl NSObjectProtocol for PickerDelegate {}


                unsafe impl UIDocumentPickerDelegate for PickerDelegate {

                    #[unsafe(method(documentPicker:didPickDocumentsAtURLs:))]
                    fn did_pick_documents_at_urls(&self, controller: &UIDocumentPickerViewController, urls: &NSArray<NSURL>) {
                        use objc2_foundation::{NSData, NSDataReadingOptions, NSFileManager, NSTemporaryDirectory};

                        let Some(url) = urls.firstObject() else { return };
                        let need_close = unsafe { url.startAccessingSecurityScopedResource() };

                        // 保留原始文件名信息：字体 / 音频 / 视频等导入逻辑会按后缀判断类型、
                        // 用文件名生成显示名，之前一律用无后缀的 uuid，iOS 上会识别不出来。
                        let name = url
                            .lastPathComponent()
                            .map(|it| it.to_string())
                            .unwrap_or_else(|| "file".to_owned());
                        let ext = url.pathExtension().map(|it| it.to_string()).unwrap_or_default();
                        let path = if ext.is_empty() {
                            format!("{}{}", NSTemporaryDirectory(), uuid::Uuid::new_v4())
                        } else {
                            format!("{}{}.{}", NSTemporaryDirectory(), uuid::Uuid::new_v4(), ext)
                        };

                        // 1) 直接读，本地文件最快；
                        // 2) 读到 0 字节或报错时改用 NSFileManager 拷贝一次 —— iCloud、
                        //    腾讯微云 / 百度网盘这类文件提供商不响应普通读取，但拷贝能成功。
                        let mut reason: Option<String> = None;
                        let mut ok = false;
                        match NSData::dataWithContentsOfURL_options_error(&url, NSDataReadingOptions::Uncached) {
                            Ok(data) if data.length() > 0 => {
                                ok = data.writeToFile_atomically(&NSString::from_str(&path), true);
                                if !ok {
                                    reason = Some("write temp file failed".to_owned());
                                }
                            }
                            Ok(_) => reason = Some("empty file (0 bytes)".to_owned()),
                            Err(err) => reason = Some(err.localizedDescription().to_string()),
                        }
                        if !ok {
                            let _ = std::fs::remove_file(&path);
                            let dst = NSURL::fileURLWithPath(&NSString::from_str(&path));
                            match NSFileManager::defaultManager().copyItemAtURL_toURL_error(&url, &dst) {
                                Ok(()) => {
                                    ok = std::fs::metadata(&path).map(|it| it.len() > 0).unwrap_or(false);
                                    if !ok {
                                        reason = Some("copied file is empty".to_owned());
                                    }
                                }
                                Err(err) => reason = Some(err.localizedDescription().to_string()),
                            }
                        }
                        if need_close {
                            unsafe { url.stopAccessingSecurityScopedResource() };
                        }
                        if !ok {
                            let message = format!("{name}: {}", reason.unwrap_or_else(|| "unknown".to_owned()));
                            show_error(Error::msg(message).context(ttl!("read-file-failed")));
                            return;
                        }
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

                // 白名单原来只有 zip/pez/图片/json/字体/mp3/ogg，其它后缀（.pvn 插件、
                // .flac/.wav 音乐、.mp4/.webm 背景视频、.webp 图……）在 iOS 文件选择器里
                // 会直接变灰选不了，玩家就「导入不了东西」。这里补齐常用后缀，
                // 最后再补一个 public.data 兜底，任何文件都能选。
                let exts = [
                    "zip", "zips", "pvn", "pez", "7z", "json", "txt", "yml", "yaml", "bin", "pgr",
                    "rpe", "jpg", "jpeg", "png", "webp", "bmp", "gif", "svg", "ttf", "otf", "ttc",
                    "mp3", "ogg", "wav", "flac", "m4a", "aac", "mp4", "webm", "mov", "m4v",
                ];
                let mut types: Vec<Retained<UTType>> = exts
                    .iter()
                    .filter_map(|e| UTType::typeWithFilenameExtension(&NSString::from_str(e)))
                    .collect();
                if let Some(all) = UTType::typeWithIdentifier(&NSString::from_str("public.data")) {
                    types.push(all);
                }
                let types = NSArray::from_retained_slice(&types);
                UIDocumentPickerViewController::initForOpeningContentTypes(picker, &types)
            } else {
                #[allow(deprecated)]
                {
                    use objc2_ui_kit::UIDocumentPickerMode;

                    let ext = NSString::from_str;
                    let types = NSArray::from_retained_slice(&[ext("public.data"), ext("public.item")]);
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
        } else {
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

    /// 是否为主界面场景：主界面永远不能被 Replace 掉。
    fn is_main(&self) -> bool {
        false
    }
    fn touch(&mut self, _tm: &mut TimeManager, _touch: &Touch) -> Result<bool> {
        Ok(false)
    }
    fn update(&mut self, tm: &mut TimeManager) -> Result<()>;
    fn render(&mut self, tm: &mut TimeManager, ui: &mut Ui) -> Result<()>;
    /// 作为 Overlay 压在上一场景上时的「斜切擦除」入场：
    /// 返回 `Some((进度 0..1, 斜边斜率 dx/dy, 整屏贴图))`，Main 会先画下面那个场景，
    /// 再把这张贴图按斜切擦除的范围盖上去（自己画进离屏 RenderTarget 时用）。
    fn wipe_overlay(&self) -> Option<(f32, f32, Texture2D)> {
        None
    }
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
    fade_start: Option<f64>,
    fade_art: Option<SafeTexture>,
}

impl Main {
    pub async fn new(mut scene: Box<dyn Scene>, mut tm: TimeManager, mut target_chooser: impl RenderTargetChooser + 'static) -> Result<Self> {
        simulate_mouse_with_touch(false);
        scene.enter(&mut tm, target_chooser.choose())?;
        let last_update_time = tm.now();
        macro_rules! load_tex_or_fallback {
            ($flat:literal, $org:literal) => {
                match load_image($org).await {
                    Ok(img) => SafeTexture::from(Texture2D::from_image(&img)),
                    Err(_) => SafeTexture::from(Texture2D::from_image(&load_image($flat).await?)),
                }
            };
        }
        // 整理后的布局把图标放在 assets/icons/ 下（兼容旧的 assets/ 平铺）
        let icons = [
            load_tex_or_fallback!("info.png", "icons/info.png"),
            load_tex_or_fallback!("warn.png", "icons/warn.png"),
            load_tex_or_fallback!("ok.png", "icons/ok.png"),
            load_tex_or_fallback!("error.png", "icons/error.png"),
        ];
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
            fade_start: None,
            fade_art: None,
        })
    }

    pub fn update(&mut self) -> Result<()> {
        self.update_with_mutate(|_| {})
    }

    pub fn update_with_mutate(&mut self, f: impl Fn(&mut Touch)) -> Result<()> {
        if self.scenes.is_empty() {
            self.should_exit = true;
            return Ok(());
        }
        if self.paused {
            return Ok(());
        }
        let next = self.scenes.last_mut().unwrap().next_scene(&mut self.tm);
        let transiting = !matches!(next, NextScene::None | NextScene::Replace(_));
        match next {
            NextScene::None => {}
            NextScene::Pop => {
                self.scenes.pop();
                if let Some(t) = self.times.pop() { self.tm.seek_to(t); }
                if let Some(scene) = self.scenes.last_mut() {
                    scene.enter(&mut self.tm, self.target_chooser.choose())?;
                } else {
                    self.should_exit = true;
                }
            }
            NextScene::BackToMain => {
                if let Some(idx) = self.scenes.iter().rposition(|it| it.is_main()) {
                    self.scenes.truncate(idx + 1);
                    self.times.truncate(idx);
                    if let Some(scene) = self.scenes.last_mut() {
                        scene.enter(&mut self.tm, self.target_chooser.choose())?;
                    }
                } else {
                    self.should_exit = true;
                }
            }
            NextScene::PopN(num) => {
                // 结算页「重试」用的是 PopN(2)：弹掉结算页和游玩场景，再让下面的谱面场景
                // 重新 enter。以前这里弹完直接 last_mut().unwrap()，只要场景栈不够深
                // （例如栈里只剩结算页、或游玩场景本身就是 Replace 上来的）就会
                // panic: called `Option::unwrap()` on a `None` value —— 也就是玩家看到的
                // 「错误代码 6010」。现在弹到至少留一层，实在弹空了就退回最近的 main 场景。
                if self.scenes.len() > num {
                    for _ in 0..num {
                        self.scenes.pop();
                        if let Some(t) = self.times.pop() { self.tm.seek_to(t); }
                    }
                    if let Some(scene) = self.scenes.last_mut() {
                        scene.enter(&mut self.tm, self.target_chooser.choose())?;
                    } else {
                        self.should_exit = true;
                    }
                } else {
                    let main_idx = self.scenes.iter().rposition(|it| it.is_main());
                    match main_idx {
                        Some(idx) => {
                            self.scenes.truncate(idx + 1);
                            self.times.truncate(idx);
                            if let Some(scene) = self.scenes.last_mut() {
                                scene.enter(&mut self.tm, self.target_chooser.choose())?;
                            }
                        }
                        None => {
                            warn!("PopN({num}) 时场景栈只剩 {} 层且没有 main 场景，直接退出", self.scenes.len());
                            self.should_exit = true;
                        }
                    }
                }
            }
            NextScene::PopWithResult(result) => {
                self.scenes.pop();
                if let Some(t) = self.times.pop() { self.tm.seek_to(t); }
                if let Some(scene) = self.scenes.last_mut() {
                    scene.on_result(&mut self.tm, result)?;
                    scene.enter(&mut self.tm, self.target_chooser.choose())?;
                } else {
                    self.should_exit = true;
                }
            }
            NextScene::PopNWithResult(num, result) => {
                for _ in 0..num {
                    self.scenes.pop();
                    if let Some(t) = self.times.pop() { self.tm.seek_to(t); }
                }
                if let Some(scene) = self.scenes.last_mut() {
                    scene.on_result(&mut self.tm, result)?;
                    scene.enter(&mut self.tm, self.target_chooser.choose())?;
                } else {
                    self.should_exit = true;
                }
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
                // 栈被前面某种流程清空时，Replace 不能直接 unwrap（会和 PopN 一样 6010），
                // 退化成 push，保证游戏还能继续。
                match self.scenes.last_mut() {
                    Some(slot) => *slot = scene,
                    None => self.scenes.push(scene),
                }
            }
        }
        if transiting {
            self.fade_start = Some(self.tm.now());
            self.fade_art = loading::fixed_chart_art();
        }
        crate::gamepad::poll_global();
        crate::gamepad::update_virtual_cursor(get_frame_time());
        Judge::on_new_frame();
        let mut touches = Judge::get_touches();
        touches.iter_mut().for_each(f);
        if !(touches.is_empty() || FULL_LOADING.with(|it| it.borrow().is_some())) {
            let now = self.tm.now();
            let delta = (now - self.last_update_time) / touches.len() as f64;
            let start_time = self.tm.start_time;
            let mut last_err = None;
            DIALOG.with(|it| -> Result<()> {
                let mut index = 1;
                touches.retain_mut(|touch| {
                    // 触点时间必须落在上一帧到当前帧之间；以前用 (index + 1) 会算出
                    // 比 now 还大的未来时间，按钮/回放条按时间判断时容易错位或延迟。
                    let t = self.last_update_time + index as f64 * delta;
                    index += 1;
                    let mut guard = it.borrow_mut();
                    if let Some(dialog) = guard.as_mut() {
                        if !dialog.touch(touch, t as _) {
                            drop(guard);
                            it.borrow_mut().take();
                            if let Some(h) = dialog_input_hooks() {
                                (h.release)();
                            }
                        }
                        false
                    } else {
                        drop(guard);
                        let input_consumed = INPUT_DIALOG.with(|it| {
                            let mut guard = it.borrow_mut();
                            if let Some(dlg) = guard.as_mut() {
                                if !dlg.touch(touch, t as _) {
                                    drop(guard);
                                    it.borrow_mut().take();
                                    if let Some(h) = dialog_input_hooks() {
                                        (h.release)();
                                    }
                                }
                                true
                            } else {
                                false
                            }
                        });
                        if input_consumed {
                            false
                        } else {
                            self.tm.seek_to(t);
                            let Some(scene) = self.scenes.last_mut() else { return false };
                            match scene.touch(&mut self.tm, touch) {
                                Ok(val) => !val,
                                Err(err) => {
                                    warn!(?err, "failed to handle touch");
                                    last_err = Some(err);
                                    false
                                }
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
        // The input dialog must consume the keyboard *before* the scene sees it.
        // Updating it in render() meant Backspace/Delete first reached the game,
        // so IME deletion also fired the scene's own shortcut.
        let had_input_dialog = INPUT_DIALOG.with(|it| it.borrow().is_some());
        let _input_open = INPUT_DIALOG.with(|it| {
            let mut guard = it.borrow_mut();
            if let Some(dlg) = guard.as_mut() {
                if !dlg.update_keyboard() {
                    drop(guard);
                    it.borrow_mut().take();
                    if let Some(h) = dialog_input_hooks() {
                        (h.release)();
                    }
                    false
                } else {
                    true
                }
            } else {
                false
            }
        });
        if !had_input_dialog {
            if let Some(scene) = self.scenes.last_mut() {
                scene.update(&mut self.tm)?;
            } else {
                self.should_exit = true;
            }
        }
        Ok(())
    }

    pub fn render(&mut self, painter: &mut TextPainter) -> Result<()> {
        if self.scenes.is_empty() {
            self.should_exit = true;
            return Ok(());
        }
        if self.paused {
            return Ok(());
        }
        let mut ui = Ui::new(painter, self.viewport);
        ui.set_touches(self.touches.take().unwrap_or_default());
        // 新场景以「斜切擦除」压在上一场景上：先画下面那层，再把新场景合成上去。
        let n = self.scenes.len();
        let pre_wipe = if n >= 2 { self.scenes[n - 1].wipe_overlay() } else { None };
        if pre_wipe.is_some() {
            let (below, top) = self.scenes.split_at_mut(n - 1);
            ui.scope(|ui| below[n - 2].render(&mut self.tm, ui))?;
            ui.scope(|ui| top[0].render(&mut self.tm, ui))?;
            // 只看渲染后的最新进度（本帧可能刚好走到 1，已直接画到屏幕）
            if let Some((p, slant, tex)) = self.scenes.last().map(|it| it.wipe_overlay()).unwrap_or(None) {
                // set_default_camera 会把上面排队的离屏绘制冲进 RenderTarget
                set_default_camera();
                draw_wipe_overlay(tex, p, slant);
                // set_camera 会在切相机前把合成网格刷到屏幕，同时把相机恢复成 ui.camera()
                set_camera(&ui.camera());
            }
        } else {
            ui.scope(|ui| self.scenes.last_mut().unwrap().render(&mut self.tm, ui))?;
        }
        draw_fps_overlay(&mut ui);
        GLOBAL_OVERLAY.with(|f| { if let Some(f) = *f.borrow() { f(&mut ui); } });
        if let Some(pos) = crate::gamepad::cursor_pos() {
            ui.fill_circle(pos.x, pos.y, 0.018, Color::new(1., 1., 1., 0.85));
            ui.fill_circle(pos.x, pos.y, 0.010, Color::new(0.2, 0.5, 1., 0.95));
        }
        if self.top_level {
            push_camera_state();
            set_camera(&ui.camera());
            let mut gl = unsafe { get_internal_gl() };
            gl.flush();


            BILLBOARD.with(|it| {
                let mut guard = it.borrow_mut();
                let t = guard.1.now() as f32;
                guard.0.render(&mut ui, t);
            });
            render_achievement_banners(&mut ui);
            DIALOG.with(|it| {
                if let Some(dialog) = it.borrow_mut().as_mut() {
                    dialog.render(&mut ui, self.tm.now() as _);
                }
            });
            INPUT_DIALOG.with(|it| {
                let mut guard = it.borrow_mut();
                if let Some(dlg) = guard.as_mut() {
                    dlg.render(&mut ui, self.tm.now() as _);
                }
            });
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
        // 切后台/失焦时可能正好赶上场景栈被弹空（结算「重试」的过渡帧），
        // 这里以前直接 unwrap 会 panic，改成没有场景就当没事发生。
        match self.scenes.last_mut() {
            Some(scene) => scene.pause(&mut self.tm),
            None => Ok(()),
        }
    }

    pub fn resume(&mut self) -> Result<()> {
        self.paused = false;
        match self.scenes.last_mut() {
            Some(scene) => scene.resume(&mut self.tm),
            None => Ok(()),
        }
    }

    pub fn should_exit(&self) -> bool {
        self.should_exit
    }

    /// Push the crash screen on top of the current scene after a panic was
    /// caught on the main thread, so the app shows a proper crash UI instead of
    /// aborting. Any dialog that was open when the panic happened is dismissed
    /// so it cannot keep rendering over the crash screen.
    pub fn enter_crash_scene(&mut self, code: CrashCode, title: String) -> Result<()> {
        DIALOG.with(|it| *it.borrow_mut() = None);
        let mut scene = CrashScene::new(code, title);
        scene.enter(&mut self.tm, self.target_chooser.choose())?;
        self.scenes.push(Box::new(scene));
        Ok(())
    }

    /// 清空整个场景栈，替换成给定场景（设备被封禁时强制退回开屏页用）。
    pub fn reset_to_scene(&mut self, mut scene: Box<dyn Scene>) -> Result<()> {
        DIALOG.with(|it| *it.borrow_mut() = None);
        scene.enter(&mut self.tm, self.target_chooser.choose())?;
        self.scenes.clear();
        self.times.clear();
        self.scenes.push(scene);
        Ok(())
    }
}

pub fn set_loading_art_root(path: std::path::PathBuf) {
    loading::set_loading_art_root(path);
}

pub fn random_loading_art() -> Option<SafeTexture> {
    loading::random_local_chart_art()
}

pub fn draw_loading_art(tex: SafeTexture) {
    draw_background(tex.clone().into_inner());
}

/// 与谱面加载页一致的 Loading 文案 + 进度条（不含封面/谱面信息）。
pub fn draw_transition_loading(ui: &mut Ui, art: Option<&SafeTexture>, time: f32, elapsed: f32) {
    let black_a = if elapsed < 0.40 {
        1.
    } else if elapsed < 0.80 {
        (1. - (elapsed - 0.40) / 0.40).clamp(0., 1.)
    } else if elapsed < 2.00 {
        0.
    } else if elapsed < 2.35 {
        ((elapsed - 2.00) / 0.35).clamp(0., 1.)
    } else {
        (1. - (elapsed - 2.35) / 0.35).clamp(0., 1.)
    };
    // 2.35s 后只保留最终的黑->目标画面淡出，不再画加载封面
    if elapsed < 2.35 {
        if let Some(tex) = art {
            draw_background(tex.clone().into_inner());
        } else {
            ui.fill_rect(ui.screen_rect(), Color::new(0.02, 0.025, 0.035, 1.));
        }
    }
    ui.fill_rect(ui.screen_rect(), Color::new(0., 0., 0., black_a));
    let text_a = if elapsed < 0.40 {
        0.
    } else if elapsed < 0.80 {
        ((elapsed - 0.40) / 0.40).clamp(0., 1.)
    } else if elapsed < 2.00 {
        1.
    } else {
        (1. - (elapsed - 2.00) / 0.25).clamp(0., 1.)
    };
    let load_text = "Loading...";
    let m = ui.text(load_text).size(0.44).measure();
    let top = 1. / screen_aspect();
    let slot = Rect::new(0.87 - m.w, top * 0.92 - 0.2, m.w, 0.2);
    let t = ui
        .text(load_text)
        .pos(slot.right(), slot.bottom())
        .anchor(1., 1.)
        .size(0.44)
        .color(Color::new(1., 1., 1., text_a))
        .draw();
    let we = 0.2;
    let he = 0.5;
    let r = Rect::new(t.x - t.w * we, t.y - t.h * he, t.w * (1. + we * 2.), t.h * (1. + he * 2.));
    let p = 0.6;
    let s = 0.2;
    let t_val = ((time - 0.3).max(0.) % (p * 2. + s)) / p;
    let st = (t_val - 1.).clamp(0., 1.).powi(3);
    let en = 1. - (1. - t_val.min(1.)).powi(3);
    let progress_r = Rect::new(r.x + r.w * st, r.y, r.w * (en - st), r.h);
    ui.fill_rect(progress_r, Color::new(1., 1., 1., text_a));
    ui.scissor(progress_r, |ui| {
        ui.text(load_text)
            .pos(slot.right(), slot.bottom())
            .anchor(1., 1.)
            .size(0.44)
            .color(Color::new(0., 0., 0., text_a))
            .draw();
    });
}

/// 把离屏渲染好的新场景贴图，按官方那种「左→右斜切擦除」的形状盖到屏幕上。
/// `p` 是 0..1 的进度；`slant` 是斜边的 dx/dy（斜边 "/"，上端比下端更靠右，单位屏幕像素）。
/// 调用前必须用默认相机（屏幕像素坐标，y 向下），调用后贴图仍在 quad_gl 队列里等下一次切相机再刷。
fn draw_wipe_overlay(tex: Texture2D, p: f32, slant: f32) {
    let w = screen_width();
    let h = screen_height();
    if w <= 0. || h <= 0. || slant <= 0. {
        return;
    }
    // 斜边在屏幕底部的 x：p=0 时整条边都在屏幕左边，p=1 时整条边都在屏幕右边
    let xb = -slant * h + p.clamp(0., 1.) * (w + slant * h);
    let xt = xb + slant * h;
    if xt <= 0. {
        return;
    }
    let mut verts: Vec<macroquad::models::Vertex> = Vec::with_capacity(4);
    let mut idx: Vec<u16> = Vec::with_capacity(6);
    let mut add = |x: f32, y: f32| -> u16 {
        let x = x.clamp(0., w);
        let y = y.clamp(0., h);
        // RenderTarget 纹理在 GL 里是上下颠倒的，屏幕顶（y=0）对应 v=1
        verts.push(macroquad::models::Vertex {
            position: vec3(x, y, 0.),
            uv: vec2(x / w, 1. - y / h),
            color: WHITE,
        });
        (verts.len() - 1) as u16
    };
    if xb >= w {
        // 已经铺满整屏
        let a = add(0., 0.);
        let b = add(w, 0.);
        let c = add(w, h);
        let d = add(0., h);
        idx.extend_from_slice(&[a, b, c, a, c, d]);
    } else if xb <= 0. {
        // 斜边只在上半部分入屏：可见区域是个三角形
        let x_top = xt.min(w);
        let y_cross = (h + xb / slant).clamp(0., h);
        if x_top <= 0. || y_cross <= 0. {
            return;
        }
        let a = add(0., 0.);
        let b = add(x_top, 0.);
        let c = add(0., y_cross);
        idx.extend_from_slice(&[a, b, c]);
    } else {
        // 常规：左边一整条 + 右上被斜边切掉一块的四边形
        let x_top = xt.min(w);
        let a = add(0., 0.);
        let b = add(x_top, 0.);
        let c = add(xb, h);
        let d = add(0., h);
        idx.extend_from_slice(&[a, b, c, a, c, d]);
    }
    let gl = unsafe { get_internal_gl() }.quad_gl;
    gl.texture(Some(tex));
    gl.draw_mode(DrawMode::Triangles);
    gl.geometry(&verts, &idx);
}

pub(crate) fn draw_background(tex: Texture2D) {
    let asp = screen_aspect();
    let top = 1. / asp;
    draw_image(tex, Rect::new(-1., -top, 2., top * 2.), ScaleType::CropCenter);
    draw_rectangle(-1., -top, 2., top * 2., Color::new(0., 0., 0., 0.3));
}

pub type LocalSceneTask = LocalTask<Result<NextScene>>;
