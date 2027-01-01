prpr_l10n::tl_file!("charts_view");

use crate::{
    client::{Chart, ChartRef, Ptr},
    dir, get_data, get_data_mut,
    icons::Icons,
    images::Images,
    page::{ChartItem, ChartType, Fader, CHOOSE_COVER, CHOSEN_COVER},
    popup::Popup,
    save_data,
    scene::{create_music, fs_from_path, with_effects, SongScene},
};
use anyhow::{bail, Result};
use core::f32;
use image::DynamicImage;
use lyon::math::point;
use macroquad::prelude::*;
use prpr::{
    core::Tweenable,
    ext::{poll_future, semi_black, semi_white, LocalTask, RectExt, SafeTexture, ScaleType},
    fs,
    scene::{show_error, show_message, NextScene},
    task::Task,
    ui::{button_hit, button_hit_large, DRectButton, LongTouchState, Scroll, Ui},
};
use sasa::{AudioClip, Music};
use std::{
    cell::RefCell,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use tracing::warn;

pub static NEED_UPDATE: AtomicBool = AtomicBool::new(false);

/// 选中谱面全分辨率曲绘（带 mipmap 原图 + 高斯模糊背景）的跨页面缓存（最多留最近 3 首）：
/// 重新进谱面库或切回同一首时直接复用贴图，避免重复解码原图、生成 mipmap、上传大贴图造成卡顿
const HD_CACHE_MAX: usize = 3;
thread_local! {
    static HD_CACHE: RefCell<Vec<(String, SafeTexture, SafeTexture)>> = const { RefCell::new(Vec::new()) };
}

const BACK_FADE_IN_TIME: f32 = 0.2;

// ===== 选谱界面布局（以 2560x1440 的新版设计稿「G:\Phigros 谱面库」为基准，1:1 映射） =====
const MOCK_W: f32 = 2560.;
const MOCK_H: f32 = 1440.;

/// 列表底板（panel.png 1149×1440）：竖长斜切黑板
const PANEL_BOX: (f32, f32, f32, f32) = (125., 0., 1149., 1440.);

// 斜向列表的几何（按设计稿实测拟合）：
// 选中行中心 y=599；普通行距 114.4；选中行两侧所有行各向外额外偏移 23；
// 行文本左端在选中行处为 403.5，每抬一行（序号 -1）右移 31.2（贴着底板斜边）
const LIST_CENTER_Y: f32 = 599.;
const LIST_PITCH: f32 = 114.4;
const LIST_BONUS: f32 = 23.;
const LIST_X0: f32 = 403.5;
const LIST_DX: f32 = -31.2;
const ROW_HALF_H: f32 = 57.2;
/// 普通行内：评级图标中心相对行文本左端的偏移、等级数字中心的偏移
const ROW_ICON_DX: f32 = 505.;
const ROW_LEVEL_DX: f32 = 611.;

/// 选中行信息板（sel_board.png 849×170 @ (309,515)）
const SEL_BOARD: (f32, f32, f32, f32) = (309., 515., 849., 170.);
/// 选中行白色难度块（sel_diff.png 220×182 @ (916,508)）
const SEL_DIFF: (f32, f32, f32, f32) = (916., 508., 220., 182.);
/// 选中行文字位置（实测）
const SEL_TITLE_POS: (f32, f32) = (379., 581.);
const SEL_COMPOSER_POS: (f32, f32) = (379., 642.);
const SEL_NUM_CENTER: (f32, f32) = (1030., 585.5);
const SEL_LABEL_CENTER: (f32, f32) = (1034.5, 635.);

/// 曲绘斜切平行四边形（封面底图 87 的斜块实测四角）
const COVER_POLY: [(f32, f32); 4] = [(1298., 330.), (2304., 330.), (2141., 955.), (1131., 955.)];
const COVER_BOX: (f32, f32, f32, f32) = (1131., 330., 2304., 955.);

/// 右下角播放键（play.png 317×200 @ (2243,1156)）
const PLAY_BOX: (f32, f32, f32, f32) = (2243., 1156., 317., 200.);

fn transit_time() -> Option<f32> {
    if get_data().prefer_reduced_motion {
        None
    } else {
        Some(0.4)
    }
}

// ===== 选谱界面代码绘制图形 =====
// 设计稿里的斜切黑板 / 白条 / 斜线 / 返回块 / 搜索框都是纯几何图形，改为代码绘制
// （顶点是相对各自绘制框的归一化坐标，直接对设计稿 样图.png 的 alpha/颜色边界逐行逐列
// 做直线拟合实测得到：顶/底边按实际是否水平保留微小倾角，左右斜边各自独立拟合），
// 不再在 assets/songselect_ui 里存放 PNG；图标则直接复用工程原版 assets/icons、ui_icons、rank。

fn quad_pts(r: Rect, quad: &[(f32, f32); 4]) -> [(f32, f32); 4] {
    quad.map(|(x, y)| (r.x + x * r.w, r.y + y * r.h))
}

fn draw_quad_n(ui: &mut Ui, r: Rect, quad: &[(f32, f32); 4], color: Color) {
    let pts = quad_pts(r, quad);
    ui.fill_path(&poly_path_screen(&pts), color);
}

/// 画一条带方头的粗线段（返回块箭头 / 搜索框放大镜手柄）
fn draw_seg(ui: &mut Ui, a: (f32, f32), b: (f32, f32), half_w: f32, color: Color) {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let len = (dx * dx + dy * dy).sqrt().max(1e-6);
    let (nx, ny) = (-dy / len * half_w, dx / len * half_w);
    let quad = [(a.0 + nx, a.1 + ny), (b.0 + nx, b.1 + ny), (b.0 - nx, b.1 - ny), (a.0 - nx, a.1 - ny)];
    ui.fill_path(&poly_path_screen(&quad), color);
}

const QUAD_PANEL: [(f32, f32); 4] = [(0.3389, 0.0), (0.9993, 0.0), (0.6636, 1.0), (0.0005, 1.0)];

/// 列表大黑板（设计稿 panel.png：不透明黑 80%，竖长斜切；tint 为额外透明度系数）
pub(crate) fn draw_select_panel(ui: &mut Ui, r: Rect, tint: f32) {
    draw_quad_n(ui, r, &QUAD_PANEL, Color::new(0., 0., 0., 0.8 * tint));
}

const QUAD_BACK_PLATE: [(f32, f32); 4] = [(0.0, 0.0581), (0.9267, 0.0581), (0.7575, 0.9355), (0.0, 0.9355)];
const QUAD_BACK_SLASH: [(f32, f32); 4] = [(0.9319, 0.0581), (0.9930, 0.0581), (0.8236, 0.9355), (0.7623, 0.9355)];

/// 左上返回块：黑斜板 + 右侧白色斜杠 + 左侧白色箭头（原 back.png 215×155）
pub(crate) fn draw_songselect_back(ui: &mut Ui, r: Rect) {
    draw_quad_n(ui, r, &QUAD_BACK_PLATE, Color::new(0., 0., 0., 1.));
    draw_quad_n(ui, r, &QUAD_BACK_SLASH, WHITE);
    let sx = r.w / 215.;
    let sy = r.h / 155.;
    let p = |x: f32, y: f32| (r.x + x * sx, r.y + y * sy);
    let hw = 3.4 * 0.5 * (sx + sy) * 0.5;
    let tip = p(62.5, 76.);
    draw_seg(ui, tip, p(113., 76.), hw, WHITE);
    draw_seg(ui, tip, p(86.5, 52.5), hw, WHITE);
    draw_seg(ui, tip, p(86.5, 101.5), hw, WHITE);
}

const QUAD_TOOLBAR_BG: [(f32, f32); 4] = [(0.0440, 0.0066), (0.9987, -0.0017), (0.9561, 0.9748), (0.0008, 0.9981)];

/// 顶部工具栏黑板（原 toolbar_bg.png）
pub(crate) fn draw_toolbar_bg(ui: &mut Ui, r: Rect) {
    draw_quad_n(ui, r, &QUAD_TOOLBAR_BG, Color::new(0., 0., 0., 230. / 255.));
}

const QUAD_SLASH_A: [(f32, f32); 4] = [(0.0925, 0.0159), (0.104, 0.0159), (0.0116, 0.9841), (0.0, 0.9841)];
const QUAD_SLASH_B: [(f32, f32); 4] = [(0.9884, 0.0159), (1.0, 0.0159), (0.9075, 0.9841), (0.896, 0.9841)];

/// 工具栏里的两条白色斜线（原 slashes.png）
pub(crate) fn draw_songselect_slashes(ui: &mut Ui, r: Rect) {
    let c = Color::new(1., 1., 1., 231. / 255.);
    draw_quad_n(ui, r, &QUAD_SLASH_A, c);
    draw_quad_n(ui, r, &QUAD_SLASH_B, c);
}

const QUAD_LOCAL_BG: [(f32, f32); 4] = [(0.0439, 0.0155), (0.9970, 0.0055), (0.9551, 0.9584), (0.0015, 0.9821)];

/// 「本地 / 分类」黑板条（原 local_bg.png）
pub(crate) fn draw_local_bg(ui: &mut Ui, r: Rect) {
    draw_quad_n(ui, r, &QUAD_LOCAL_BG, Color::new(0., 0., 0., 1.));
}

const QUAD_SEARCHBOX: [(f32, f32); 4] = [(0.0315, 0.0081), (0.9915, 0.0074), (0.9671, 0.9875), (0.0005, 0.9882)];

/// 搜索框：半透明黑斜条 + 左侧白色放大镜（原 searchbox.png 556×68）
pub(crate) fn draw_searchbox(ui: &mut Ui, r: Rect) {
    draw_quad_n(ui, r, &QUAD_SEARCHBOX, Color::new(0., 0., 0., 153. / 255.));
    let sx = r.w / 556.;
    let sy = r.h / 68.;
    let s = (sx + sy) * 0.5;
    ui.stroke_circle(r.x + 44.2 * sx, r.y + 29.5 * sy, 7.9 * s, 3.2 * s, WHITE);
    draw_seg(
        ui,
        (r.x + 50.2 * sx, r.y + 35.5 * sy),
        (r.x + 59.0 * sx, r.y + 44.5 * sy),
        1.6 * s,
        WHITE,
    );
}

const QUAD_USER_PLATE: [(f32, f32); 4] = [(0.0567, 0.0085), (1.0, 0.0085), (1.0, 0.9915), (0.0006, 0.9915)];

/// 右上用户信息黑板（原 user_plate.png）
pub(crate) fn draw_user_plate(ui: &mut Ui, r: Rect) {
    draw_quad_n(ui, r, &QUAD_USER_PLATE, Color::new(0., 0., 0., 1.));
}

const QUAD_RKS_TAG: [(f32, f32); 4] = [(0.0821, 0.0244), (0.9925, 0.0244), (0.9254, 0.9512), (0.0, 0.9512)];

/// RKS 白色斜标（原 rks_tag.png）
pub(crate) fn draw_rks_tag(ui: &mut Ui, r: Rect) {
    draw_quad_n(ui, r, &QUAD_RKS_TAG, WHITE);
}

const QUAD_MODBAR_BG: [(f32, f32); 4] = [(0.0270, 0.0117), (1.0, 0.0324), (1.0, 0.9750), (0.0003, 0.9900)];

/// 右侧修改栏黑板（原 modbar_bg.png）
pub(crate) fn draw_modbar_bg(ui: &mut Ui, r: Rect) {
    draw_quad_n(ui, r, &QUAD_MODBAR_BG, Color::new(0., 0., 0., 1.));
}

const QUAD_SEL_BOARD: [(f32, f32); 4] = [(0.0518, 0.0), (0.9988, 0.0), (0.9435, 0.9941), (0.0024, 1.0)];

/// 选中行信息板（原 sel_board.png：黑 70% 透明）
pub(crate) fn draw_sel_board(ui: &mut Ui, r: Rect) {
    draw_quad_n(ui, r, &QUAD_SEL_BOARD, Color::new(0., 0., 0., 179. / 255.));
}

const QUAD_SEL_DIFF: [(f32, f32); 4] = [(0.2243, 0.0079), (0.9970, 0.0044), (0.7827, 0.9945), (0.0028, 0.9945)];

/// 选中行白色难度块（原 sel_diff.png）
pub(crate) fn draw_sel_diff(ui: &mut Ui, r: Rect) {
    draw_quad_n(ui, r, &QUAD_SEL_DIFF, WHITE);
}

const QUAD_STRIP_BG: [(f32, f32); 4] = [(0.4841, 0.0198), (0.9998, 0.0202), (0.9741, 0.9900), (0.4580, 0.9900)];
const QUAD_STRIP_WHITE: [(f32, f32); 4] = [(0.0525, 0.0045), (0.9966, 0.0122), (0.9425, 0.9887), (0.0, 1.0028)];
const QUAD_STRIP_BLOCK: [(f32, f32); 4] = [(0.2336, 0.0090), (0.9909, 0.0090), (0.7658, 0.9910), (0.0057, 0.9910)];

/// 底部成绩条底槽（原 strip_bg.png：黑 35% 透明）
pub(crate) fn draw_strip_bg(ui: &mut Ui, r: Rect) {
    draw_quad_n(ui, r, &QUAD_STRIP_BG, Color::new(0., 0., 0., 89. / 255.));
}

/// 底部成绩条白色底条（原 strip_white.png）
pub(crate) fn draw_strip_white(ui: &mut Ui, r: Rect) {
    draw_quad_n(ui, r, &QUAD_STRIP_WHITE, WHITE);
}

/// 难度色块（原 strip_red.png 的斜块轮廓，按 EZ/HD/IN/AT 难度色染色）
pub(crate) fn draw_strip_block(ui: &mut Ui, r: Rect, color: Color) {
    draw_quad_n(ui, r, &QUAD_STRIP_BLOCK, color);
}

/// 难度条下方「异象」开关药丸（按 `无标题59-恢复的.psd` 图层 11 实测：斜切四边形
/// 上沿 1084..1238，下沿 1067..1221，y 1134..1197；黑色 40% 透明叠底）
const ANOMALY_PILL: [(f32, f32); 4] = [(1084., 1134.), (1238., 1134.), (1221., 1197.), (1067., 1197.)];

pub(crate) fn draw_anomaly_pill(ui: &mut Ui, lay: &SelLayout, enabled: bool) {
    // 关闭：样图/PSD 原样的半透明黑（RGB 纯黑，alpha 40%，叠白底为 #999，配白字）；开启：纯白底板（配黑字）
    let color = if enabled {
        WHITE
    } else {
        Color::new(0., 0., 0., 102. / 255.)
    };
    fill_course_quad(ui, &course_pts(lay, &ANOMALY_PILL), color);
}

// ===== 选谱界面复用的工程原版图标（assets/icons、assets/ui_icons、assets/rank） =====
pub(crate) struct SongSelectUi {
    pub icon_sort: SafeTexture,
    pub icon_import: SafeTexture,
    pub icon_random: SafeTexture,
    pub icon_settings: SafeTexture,
    pub icon_filter: SafeTexture,
    pub row_phi: SafeTexture,
    pub icon_stats: SafeTexture,
    pub icon_bars: SafeTexture,
    pub icon_info: SafeTexture,
    pub icon_edit: SafeTexture,
    pub icon_star: SafeTexture,
    pub icon_wrench: SafeTexture,
    pub icon_phi_big: SafeTexture,
    pub play: SafeTexture,
}

thread_local! {
    static SELECT_UI_TEXTURES: RefCell<Option<SongSelectUi>> = const { RefCell::new(None) };
}

pub(crate) fn with_songselect_ui<R>(f: impl FnOnce(&SongSelectUi) -> R) -> R {
    SELECT_UI_TEXTURES.with(|cell| {
        let mut b = cell.borrow_mut();
        if b.is_none() {
            // 工程原版已有的图标直接复用原文件，不再复制第二份；载入时按 alpha 裁掉原版图标的
            // 透明留白，让它们按设计稿的紧凑图标框绘制时尺寸和位置仍与设计稿一致。
            let load_orig = |bytes: &[u8], name: &str| -> SafeTexture {
                let img = image::load_from_memory(bytes).unwrap_or_else(|err| {
                    warn!(?err, "failed to decode original icon {name}");
                    image::DynamicImage::new_rgba8(1, 1)
                });
                let rgba = img.to_rgba8();
                let (w, h) = rgba.dimensions();
                let (mut min_x, mut min_y, mut max_x, mut max_y) = (w, h, 0u32, 0u32);
                let mut found = false;
                for (x, y, px) in rgba.enumerate_pixels() {
                    if px[3] > 8 {
                        found = true;
                        if x < min_x {
                            min_x = x;
                        }
                        if y < min_y {
                            min_y = y;
                        }
                        if x > max_x {
                            max_x = x;
                        }
                        if y > max_y {
                            max_y = y;
                        }
                    }
                }
                if !found {
                    return SafeTexture::from(image::DynamicImage::ImageRgba8(rgba));
                }
                let cropped = image::imageops::crop_imm(&rgba, min_x, min_y, max_x - min_x + 1, max_y - min_y + 1).to_image();
                SafeTexture::from(image::DynamicImage::ImageRgba8(cropped))
            };
            *b = Some(SongSelectUi {
                // 原版 ui_icons/sort.png（加密资源包内嵌）
                icon_sort: load_orig(prpr::pack::resource("ui_icons/sort.png").unwrap_or(&[]), "ui_icons/sort.png"),
                // 原版 assets/icons/respack.png
                icon_import: load_orig(include_bytes!("../../assets/icons/respack.png"), "icons/respack.png"),
                // 原版 ui_icons/Random.png（加密资源包内嵌）
                icon_random: load_orig(prpr::pack::resource("ui_icons/Random.png").unwrap_or(&[]), "ui_icons/Random.png"),
                // 原版 assets/icons/settings.png
                icon_settings: load_orig(include_bytes!("../../assets/icons/settings.png"), "icons/settings.png"),
                // 原版 assets/icons/order.png（三条横杠）
                icon_filter: load_orig(include_bytes!("../../assets/icons/order.png"), "icons/order.png"),
                // 原版 assets/rank/phi.png
                row_phi: load_orig(include_bytes!("../../assets/rank/phi.png"), "rank/phi.png"),
                // 原版 assets/icons/leaderboard.png
                icon_stats: load_orig(include_bytes!("../../assets/icons/leaderboard.png"), "icons/leaderboard.png"),
                // 原版 assets/icons/order.png（三条横杠）
                icon_bars: load_orig(include_bytes!("../../assets/icons/order.png"), "icons/order.png"),
                // 原版 assets/icons/info.png
                icon_info: load_orig(include_bytes!("../../assets/icons/info.png"), "icons/info.png"),
                // 原版 assets/icons/edit.png
                icon_edit: load_orig(include_bytes!("../../assets/icons/edit.png"), "icons/edit.png"),
                // 原版 assets/icons/star.png
                icon_star: load_orig(include_bytes!("../../assets/icons/star.png"), "icons/star.png"),
                // 原版 assets/icons/mod.png（扳手）
                icon_wrench: load_orig(include_bytes!("../../assets/icons/mod.png"), "icons/mod.png"),
                // 原版 assets/rank/phi.png
                icon_phi_big: load_orig(include_bytes!("../../assets/rank/phi.png"), "rank/phi.png"),
                // 原版 ui_icons/play.png（加密资源包内嵌）
                play: load_orig(prpr::pack::resource("ui_icons/play.png").unwrap_or(&[]), "ui_icons/play.png"),
            });
        }
        f(b.as_ref().unwrap())
    })
}

/// 整页内容（列表前景 + 各条/面板）相对 2560×1440 参考图的缩放；1.0 = 参考图原尺寸（新版设计稿整屏 1:1）。
pub(crate) const UI_SCALE: f32 = 1.0;

/// 选谱页坐标映射（参考图 2560×1440 → 当前视图 rect）。
/// 缩放为 1.0 时 `lx/ty/cx/cy` 都是同一套满屏映射；保留这些方法以便贴边锚定 / 兼容旧调用方。
#[derive(Clone, Copy)]
pub(crate) struct SelLayout {
    pub(crate) r: Rect,
    /// 背景层：满屏比例
    pub(crate) sx: f32,
    pub(crate) sy: f32,
    /// 内容层：缩到 UI_SCALE 后的比例
    pub(crate) csx: f32,
    pub(crate) csy: f32,
}

impl SelLayout {
    pub(crate) fn new(r: Rect) -> Self {
        let sx = r.w / MOCK_W;
        let sy = r.h / MOCK_H;
        Self {
            r,
            sx,
            sy,
            csx: sx * UI_SCALE,
            csy: sy * UI_SCALE,
        }
    }

    // ===== 背景层（满屏，不缩）=====
    pub(crate) fn mx(&self, x: f32) -> f32 {
        self.r.x + self.r.w * 0.5 + (x - MOCK_W * 0.5) * self.sx
    }

    pub(crate) fn my(&self, y: f32) -> f32 {
        self.r.y + self.r.h * 0.5 + (y - MOCK_H * 0.5) * self.sy
    }

    /// 屏幕坐标 → 参考图坐标（mx/my 的逆运算；圆环 / 拖动角度用）
    pub(crate) fn inv_x(&self, x: f32) -> f32 {
        MOCK_W * 0.5 + (x - (self.r.x + self.r.w * 0.5)) / self.sx
    }

    pub(crate) fn inv_y(&self, y: f32) -> f32 {
        MOCK_H * 0.5 + (y - (self.r.y + self.r.h * 0.5)) / self.sy
    }

    #[allow(dead_code)]
    pub(crate) fn rect(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::new(self.mx(x0), self.my(y0), (x1 - x0) * self.sx, (y1 - y0) * self.sy)
    }

    // ===== 内容层（0.9 缩放 + 按边锚定）=====
    /// 贴左：x=0 贴屏幕左边
    pub(crate) fn lx(&self, x: f32) -> f32 {
        self.r.x + x * self.csx
    }

    /// 贴右：x=MOCK_W 贴屏幕右边
    pub(crate) fn rx(&self, x: f32) -> f32 {
        self.r.right() - (MOCK_W - x) * self.csx
    }

    /// 水平居中：x=MOCK_W/2 对屏幕中线
    pub(crate) fn cx(&self, x: f32) -> f32 {
        self.r.x + self.r.w * 0.5 + (x - MOCK_W * 0.5) * self.csx
    }

    /// 贴上：y=0 贴屏幕顶边
    pub(crate) fn ty(&self, y: f32) -> f32 {
        self.r.y + y * self.csy
    }

    /// 贴下：y=MOCK_H 贴屏幕底边
    pub(crate) fn by(&self, y: f32) -> f32 {
        self.r.bottom() - (MOCK_H - y) * self.csy
    }

    /// 垂直居中：y=MOCK_H/2 对屏幕中线
    pub(crate) fn cy(&self, y: f32) -> f32 {
        self.r.y + self.r.h * 0.5 + (y - MOCK_H * 0.5) * self.csy
    }

    /// 左 + 上锚定的矩形
    pub(crate) fn rect_lt(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::new(self.lx(x0), self.ty(y0), (x1 - x0) * self.csx, (y1 - y0) * self.csy)
    }

    /// 右 + 上锚定的矩形
    pub(crate) fn rect_rt(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::new(self.rx(x1) - (x1 - x0) * self.csx, self.ty(y0), (x1 - x0) * self.csx, (y1 - y0) * self.csy)
    }

    /// 右 + 下锚定的矩形
    pub(crate) fn rect_rb(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::new(self.rx(x1) - (x1 - x0) * self.csx, self.by(y1) - (y1 - y0) * self.csy, (x1 - x0) * self.csx, (y1 - y0) * self.csy)
    }

    /// 水平居中 + 下锚定的矩形
    pub(crate) fn rect_bc(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::new(self.cx(x0), self.by(y1) - (y1 - y0) * self.csy, (x1 - x0) * self.csx, (y1 - y0) * self.csy)
    }

    /// 由「参考图里的字号（px）」换算出 Ui 文本 size；0.04*(size-0.04)*屏宽 = em
    pub(crate) fn em(&self, em_mock: f32) -> f32 {
        0.04 + em_mock * self.csx * 12.5
    }
}

#[allow(dead_code)]
pub(crate) fn poly_path(lay: &SelLayout, pts: &[(f32, f32)]) -> lyon::path::Path {
    let mut b = lyon::path::Path::builder();
    b.begin(point(lay.mx(pts[0].0), lay.my(pts[0].1)));
    for &(x, y) in &pts[1..] {
        b.line_to(point(lay.mx(x), lay.my(y)));
    }
    b.close();
    b.build()
}

/// 直接用屏幕坐标点集构建多边形路径
pub(crate) fn poly_path_screen(pts: &[(f32, f32)]) -> lyon::path::Path {
    let mut b = lyon::path::Path::builder();
    b.begin(point(pts[0].0, pts[0].1));
    for &(x, y) in &pts[1..] {
        b.line_to(point(x, y));
    }
    b.close();
    b.build()
}

fn point_in_poly(x: f32, y: f32, pts: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let mut j = pts.len() - 1;
    for i in 0..pts.len() {
        let (xi, yi) = pts[i];
        let (xj, yj) = pts[j];
        if ((yi > y) != (yj > y)) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// 斜向列表里第 i 行在参考图坐标下的位置：(行文本左端 x, 行中心 y)
fn row_pos(i: usize, pos: f32) -> (f32, f32) {
    let sel = pos.round();
    let frac = pos - sel;
    let t = i as f32 - pos;
    let mut y = LIST_CENTER_Y + t * LIST_PITCH;
    if (i as f32 - sel).abs() > 0.5 {
        let s = if (i as f32) > sel { 1. } else { -1. };
        // 选中行比普通行高一截：两侧所有行各向外挪一点；拖动跨过中线时线性收回，避免跳变
        y += s * LIST_BONUS * (1. - 2. * frac.abs()).max(0.);
    }
    let x = LIST_X0 + t * LIST_DX;
    (x, y)
}

/// 某谱面的本地最好成绩：(分数, 准确率, 是否 FC)
pub(crate) fn chart_record(chart: &ChartItem) -> Option<(i32, f32, bool)> {
    let data = get_data();
    if let Some(path) = &chart.local_path {
        if let Some(local) = data.charts.iter().find(|c| &c.local_path == path) {
            if let Some(rec) = &local.record {
                return Some((rec.score, rec.accuracy, rec.full_combo));
            }
        }
        if let Some(rec) = data.local_records.get(path.as_str()).and_then(|it| it.as_ref()) {
            return Some((rec.score, rec.accuracy, rec.full_combo));
        }
    }
    if let Some(id) = chart.info.id {
        if let Some(local) = data.charts.iter().find(|c| c.info.id == Some(id)) {
            if let Some(rec) = &local.record {
                return Some((rec.score, rec.accuracy, rec.full_combo));
            }
        }
        // 已下载但不在 data.charts 里按 id 能查到的谱面（Phigros 官谱落在 charts/download/pgr_{id}）：
        // 先按本地路径找 LocalChart 条目，再兜底 local_records
        if let Some(path) = chart.remote_local_path() {
            if let Some(local) = data.charts.iter().find(|c| c.local_path == path) {
                if let Some(rec) = &local.record {
                    return Some((rec.score, rec.accuracy, rec.full_combo));
                }
            }
            if let Some(rec) = data.local_records.get(path.as_str()).and_then(|it| it.as_ref()) {
                return Some((rec.score, rec.accuracy, rec.full_combo));
            }
        }
    }
    None
}

/// 从 "IN Lv.16" 之类的等级串里拆出难度名（IN / HD / AT ...）；"Lv." 不区分大小写
pub(crate) fn difficulty_label(level: &str) -> &str {
    let s = level.trim();
    match s.to_ascii_lowercase().find("lv.") {
        Some(i) => s[..i].trim(),
        None => s,
    }
}

/// 等级数字显示：保留整数部分，与原版 Phira 的 `difficulty as i32` 一致（14.5 → 14、13.5 → 13）
pub(crate) fn format_level_int(d: f32) -> String {
    if d.is_finite() {
        format!("{}", d as i64)
    } else {
        "0".to_string()
    }
}

/// 从等级串里提取数字（"IN Lv.14.5" → 14.5、"IN lv.15" → 15）；没有数字（如 "EX Lv.?"）返回 None
pub(crate) fn parse_level_number(level: &str) -> Option<f32> {
    let s = level.trim();
    let i = s.to_ascii_lowercase().find("lv.")?;
    let rest = s[i + 3..].trim_start();
    let num: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let num = num.trim_end_matches('.');
    if num.is_empty() {
        return None;
    }
    num.parse::<f32>().ok().filter(|v| v.is_finite())
}

/// 谱面列表/成绩条上显示的等级数字：优先用谱面自己 level 串里的等级（如 "IN Lv.14.5" → 14），
/// 等级串里没有数字（如旧版 txt 转换 / "EX Lv.?"）时才退回数值难度 info.difficulty。
/// 内置谱面里存在 info.yml 的 difficulty 字段写错、但 level 串正确的情况（如 求＆影）。
pub(crate) fn format_chart_level(level: &str, difficulty: f32) -> String {
    if let Some(v) = parse_level_number(level) {
        return format_level_int(v);
    }
    // 官方隐藏难度（如 Message 的 SP Lv.?）等级串本身写明未知，直接显示 ?
    let lower = level.to_ascii_lowercase();
    if let Some(i) = lower.find("lv.") {
        if level[i + 3..].trim_start().starts_with('?') {
            return "?".to_string();
        }
    }
    format_level_int(difficulty)
}

/// 是不是标准四档难度名（EZ / HD / IN / AT，忽略大小写和首尾空白）
pub(crate) fn is_standard_level_label(label: &str) -> bool {
    matches!(label.trim().to_ascii_uppercase().as_str(), "EZ" | "HD" | "IN" | "AT")
}

/// 标准四档难度名的固定配色：EZ 绿 / HD 蓝 / IN 红 / AT 深灰；非标准等级名返回 None（走彩虹色）
pub(crate) fn standard_level_color(label: &str) -> Option<Color> {
    let rgb = |r: u8, g: u8, b: u8| Some(Color::new(r as f32 / 255., g as f32 / 255., b as f32 / 255., 1.));
    match label.trim().to_ascii_uppercase().as_str() {
        "EZ" => rgb(0x11, 0xb2, 0x30),
        "HD" => rgb(0x00, 0x75, 0xb8),
        "IN" => rgb(0xcf, 0x13, 0x10),
        "AT" => rgb(0x38, 0x38, 0x38),
        _ => None,
    }
}

fn hsv_color(h: f32, s: f32, v: f32) -> Color {
    let h = (h.rem_euclid(1.)) * 6.;
    let i = h.floor() as i32;
    let f = h - h.floor();
    let (p, q, t) = (v * (1. - s), v * (1. - s * f), v * (1. - s * (1. - f)));
    let (r, g, b) = match i.rem_euclid(6) {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    Color::new(r, g, b, 1.)
}

/// 彩虹色（按字符序号循环取色，跳过正红，红底上也看得清）。
/// 非 EZ/HD/IN/AT 的自定义难度名用。
pub(crate) fn rainbow_color(i: usize) -> Color {
    const HUES: [f32; 6] = [0.11, 0.32, 0.52, 0.70, 0.86, 0.17];
    hsv_color(HUES[i % HUES.len()], 0.86, 1.)
}

/// 白底上的彩虹色（比上面那套压暗一点，黄色/青色在白底上也看得清）
pub(crate) fn rainbow_color_on_white(i: usize) -> Color {
    hsv_color(0.04 + (i as f32) * 0.17, 0.86, 0.80)
}

/// 让文字自动缩小字号塞进 `max_w`：先按给定字号量宽，超宽就按比例缩字号（不截断、不加省略号）。
/// 说明：DrawText 的 `max_width` 是截断加 "…"，等级数字/自定义难度名要的是缩小而不是截断。
pub(crate) fn fit_text_size(ui: &mut Ui, text: &str, size: f32, max_w: f32) -> f32 {
    if text.is_empty() || max_w <= 0. || size <= 0.041 {
        return size;
    }
    let w = ui.text(text).size(size).measure().w;
    if w <= max_w || w <= 1e-6 {
        size
    } else {
        // 字形缩放与 (size - 0.04) 成正比（见 DrawText::get_scale）
        0.04 + (size - 0.04) * (max_w / w)
    }
}

/// 逐字符彩虹色绘制文字（支持 anchor 居中/左对齐），字号先按 `max_w` 自动缩小。
pub(crate) fn draw_rainbow_text(
    ui: &mut Ui,
    text: &str,
    x: f32,
    y: f32,
    anchor: (f32, f32),
    size: f32,
    max_w: f32,
    on_white: bool,
) {
    if text.is_empty() {
        return;
    }
    let size = fit_text_size(ui, text, size, max_w);
    let total = ui.text(text).size(size).measure().w;
    let mut cx = x - total * anchor.0;
    for (i, ch) in text.chars().enumerate() {
        let mut buf = [0u8; 4];
        let s: &str = ch.encode_utf8(&mut buf);
        let w = ui.text(s).size(size).measure().w;
        let color = if on_white { rainbow_color_on_white(i) } else { rainbow_color(i) };
        ui.text(s)
            .pos(cx, y)
            .anchor(0., anchor.1)
            .no_baseline()
            .size(size)
            .color(color)
            .draw();
        cx += w;
    }
}

pub struct ChartDisplayItem {
    pub chart: Option<ChartItem>,
    symbol: Option<char>,
    #[allow(dead_code)]
    btn: DRectButton,
    #[allow(dead_code)]
    long_touch: LongTouchState,
}

impl ChartDisplayItem {
    pub fn new(chart: Option<ChartItem>, symbol: Option<char>) -> Self {
        Self {
            chart,
            symbol,
            btn: DRectButton::new(),
            long_touch: LongTouchState::default(),
        }
    }

    pub fn from_remote(chart: &Chart) -> Self {
        Self::new(
            Some(ChartItem::from_remote(chart)),
            if chart.stable_request {
                Some('+')
            } else if !chart.reviewed {
                Some('*')
            } else {
                None
            },
        )
    }
}

struct TransitState {
    id: u32,
    rect: Option<Rect>,
    chart: ChartItem,
    start_time: f32,
    next_scene: Option<NextScene>,
    back: bool,
    done: bool,
    delete: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PressTarget {
    None,
    Enter,
    Item(usize),
    /// 选中谱面的白色难度块（谱面信息处）：长按 1 秒进入 Message 的隐藏 SP 难度
    Difficulty,
}

struct DragState {
    touch_id: u64,
    last_pos: Vec2,
    moved: f32,
    dragging: bool,
    press: PressTarget,
    /// 按下点是否落在右下角「开始（播放键）」区域（信息板 / 曲绘上的点击不算直接开打）
    press_on_play: bool,
    press_time: f32,
    long_fired: bool,
}

pub struct ChartsView {
    scroll: Scroll,
    fader: Fader,
    icons: Arc<Icons>,
    rank_icons: [SafeTexture; 8],

    back_fade_in: Option<(u32, f32)>,

    transit: Option<TransitState>,
    pub charts: Option<Vec<ChartDisplayItem>>,

    pub row_num: u32,
    pub row_height: f32,

    pub can_refresh: bool,

    pub clicked_special: bool,

    pub allow_edit: bool,
    editing_chart: Option<usize>,
    chart_menu: Popup,
    need_show_chart_menu: bool,
    edit_move_state: Option<bool>,
    movement: Option<(usize, usize)>,

    pub multi_select: Option<Vec<ChartRef>>,
    /// 多选上限（课题模式为 3）；`None` 表示不限制（普通多选导出等）。
    pub selection_limit: Option<usize>,

    /// [躲避噪域] 点谱面直接以噪域模式开打，不进选歌页
    pub noise_zone_mode: bool,
    /// 课题模式（与谱面库一体）：隐藏曲绘大图与播放键（改由 library.rs 画课题面板），点曲绘/信息板不开打
    pub course_mode: bool,
    launch_task: LocalTask<Result<NextScene>>,
    /// 噪域模式载入完成、等着交给场景栈的场景
    pending_scene: Option<NextScene>,
    /// 融合页里点了「开始」：由页面在 update 里直接开打（不再跳到单独的 SongScene）
    pub play_requested: bool,
    /// 长按谱面信息难度块 1 秒：请求进入 Message 的隐藏 SP 难度（由 LibraryPage 消费）
    sp_request: Option<String>,

    // ===== 环形列表状态 =====
    /// 上一次渲染时的视图区域（touch 时用）
    view_rect: Rect,
    /// 连续选中位置（序号；整数 = 正好停在某一项上）
    ring_pos: f32,
    /// 点击/松手后要吸附到的序号
    ring_target: Option<f32>,
    /// 松手惯性（序号/秒）
    ring_speed: f32,
    drag: Option<DragState>,
    /// 长按已弹菜单：这次抬手不算点击
    suppress_click: bool,
    /// 松手时越过首尾 → 请求刷新
    need_refresh: bool,
    /// 播放键按下反馈
    play_flash: f32,
    /// update 里记录的上一帧时间（算拖动速度）
    last_t: f32,

    // ===== 选中项预览试听（复用 song.rs 的试听加载 / create_music）=====
    preview: Option<Music>,
    preview_task: Option<Task<Result<AudioClip>>>,
    /// 当前正在播放 / 加载的谱面标识
    preview_key: Option<String>,
    /// 正在等待稳定后再开始加载的谱面标识（防止快速滑动时疯狂重载）
    preview_pending_key: Option<String>,
    preview_pending_since: f32,
    /// 上一帧选中的谱面标识：变了就播一遍 Choosechart.ogg（原版 Phigros 的列表切歌音效）
    last_select_key: Option<String>,

    // ===== 选中项「无压缩原图」+ 由原图算的高斯模糊背景（只给当前选中项加载）=====
    /// 当前已请求/已加载原图的谱面 local_path
    hd_key: Option<String>,
    hd_task: Option<Task<Result<(DynamicImage, DynamicImage)>>>,
    /// 选中谱面的原图（全分辨率，不缩放不重编码）
    hd_tex: Option<SafeTexture>,
    /// 由原图算出的高斯模糊背景
    hd_blur: Option<SafeTexture>,
}

impl ChartsView {
    pub fn new(icons: Arc<Icons>, rank_icons: [SafeTexture; 8]) -> Self {
        Self {
            scroll: Scroll::new(),
            fader: Fader::new().with_distance(0.06),

            icons,
            rank_icons,

            back_fade_in: None,

            transit: None,
            charts: None,

            row_num: 4,
            row_height: 0.3,

            can_refresh: true,

            clicked_special: false,

            allow_edit: false,
            editing_chart: None,
            chart_menu: Popup::new(),
            need_show_chart_menu: false,
            edit_move_state: None,
            movement: None,

            multi_select: None,
            selection_limit: None,
            noise_zone_mode: false,
            course_mode: false,
            launch_task: None,
            pending_scene: None,
            play_requested: false,
            sp_request: None,

            view_rect: Rect::new(0., 0., 0., 0.),
            ring_pos: 0.,
            ring_target: None,
            ring_speed: 0.,
            drag: None,
            suppress_click: false,
            need_refresh: false,
            play_flash: 0.,
            last_t: f32::NAN,

            preview: None,
            preview_task: None,
            preview_key: None,
            preview_pending_key: None,
            preview_pending_since: 0.,
            last_select_key: None,

            hd_key: None,
            hd_task: None,
            hd_tex: None,
            hd_blur: None,
        }
    }

    fn preview_key(chart: &ChartItem) -> String {
        if let Some(path) = &chart.local_path {
            format!("L:{path}")
        } else if let Some(id) = chart.info.id {
            // Phigros 官谱：试听按曲目走（同曲切难度不重播试听）
            if chart.chart_type == ChartType::Phigros {
                if let Some(key) = crate::phigros::lookup(id) {
                    return format!("P:{}", key.id);
                }
            }
            format!("I:{id}")
        } else {
            format!("N:{}", chart.info.name)
        }
    }

    /// Phigros 栏：把当前选中曲目 + 前后各两首丢给后台预取（曲绘 + 音乐 + 谱面 JSON）
    fn prefetch_phigros_neighbors(&self) {
        let Some(charts) = self.charts.as_ref() else { return };
        if charts.is_empty() {
            return;
        }
        let sel = self.current_index(charts.len());
        let mut items = Vec::new();
        for off in [0isize, 1, -1, 2, -2] {
            let Some(idx) = sel.checked_add_signed(off) else { continue };
            if let Some(chart) = charts.get(idx).and_then(|it| it.chart.as_ref()) {
                if chart.chart_type == ChartType::Phigros {
                    if let Some(key) = chart.info.id.and_then(crate::phigros::lookup) {
                        items.push((key.id, key.diff));
                    }
                }
            }
        }
        if !items.is_empty() {
            crate::phigros::prefetch(&items);
        }
    }

    /// 长按谱面信息难度块满 1 秒后产生的 SP 请求（取走即清空）。
    pub fn take_sp_request(&mut self) -> Option<String> {
        self.sp_request.take()
    }

    /// 停掉试听（切歌 / 离开列表 / 进入详情或游戏时调用）
    /// 主页 BGM 的静音由 LibraryPage 的生命周期统一管理（enter 静音 / Drop 恢复），这里不碰。
    pub fn stop_preview(&mut self) {        self.preview_task = None;
        // 丢掉 Music 即停止并从混音器摘除（MusicRenderer::alive 依赖强引用计数）
        self.preview = None;
        self.preview_key = None;
        self.preview_pending_key = None;
    }

    fn begin_preview(&mut self, key: String, chart: ChartItem) {
        self.preview = None;
        self.preview_key = Some(key);
        let is_xcsim = chart.chart_type == ChartType::XCSim;
        let is_locsrv = chart.chart_type == ChartType::LocalServer;
        let is_pgr = chart.chart_type == ChartType::Phigros;
        self.preview_task = Some(Task::new(async move {
            let local_path = if let Some(path) = &chart.local_path {
                Some(path.clone())
            } else {
                chart
                    .remote_local_path()
                    .filter(|path| dir::charts().ok().is_some_and(|d| Path::new(&format!("{d}/{path}")).exists()))
            };
            if let Some(path) = local_path {
                let mut fs = fs_from_path(&path)?;
                let info = fs::load_info(fs.as_mut()).await?;
                with_effects(
                    AudioClip::decode(fs.load_file(&info.music).await?)?,
                    Some((info.preview_start, info.preview_end.unwrap_or(info.preview_start + 15.))),
                )
            } else if is_xcsim {
                if let Some(url) = chart.xcsim_preview_url.clone() {
                    let url = crate::xcsim::rehost_url(&url);
                    let bytes = reqwest::get(&url).await?.bytes().await?;
                    with_effects(AudioClip::decode(bytes.to_vec())?, None)
                } else {
                    bail!("xcsim-no-preview");
                }
            } else if is_locsrv {
                bail!("locsrv-no-preview");
            } else if is_pgr {
                // Phigros 官谱：直接取仓库 music 分支的 ogg（带磁盘缓存）
                let song_id = chart.info.id.and_then(crate::phigros::lookup).map(|it| it.id).ok_or_else(|| anyhow::anyhow!("pgr-no-song"))?;
                let bytes = crate::phigros::fetch_music(&song_id).await?;
                with_effects(AudioClip::decode(bytes)?, None)
            } else if let Some(id) = chart.info.id {
                let chart = Ptr::<Chart>::new(id).fetch().await?;
                with_effects(AudioClip::decode(chart.preview.fetch().await?.to_vec())?, None)
            } else {
                bail!("no-preview");
            }
        }));
    }

    pub fn allow_edit(&mut self, allow: bool) {
        self.allow_edit = allow;
        if !allow {
            self.edit_move_state = None;
            self.movement = None;
        }
    }

    pub fn take_movement(&mut self) -> Option<(usize, usize)> {
        self.movement.take()
    }

    pub fn clear(&mut self) {
        self.charts = None;
    }

    fn reset_ring(&mut self) {
        self.ring_pos = 0.;
        self.ring_target = None;
        self.ring_speed = 0.;
        self.drag = None;
        self.suppress_click = false;
        self.play_flash = 0.;
    }

    pub fn set(&mut self, t: f32, charts: Vec<ChartDisplayItem>) {
        let was_none = self.charts.is_none();
        self.charts = Some(charts);
        // 列表内容被替换（刷新 / 搜索过滤）：重新记录的选中项不当作「切歌」，不播切换音效
        self.last_select_key = None;
        if was_none {
            self.reset_ring();
        } else {
            let n = self.charts.as_ref().map_or(0, |c| c.len());
            self.ring_pos = self.ring_pos.clamp(0., n.saturating_sub(1) as f32);
            self.ring_target = None;
            self.ring_speed = 0.;
            self.drag = None;
        }
        self.fader.sub(t);
    }

    pub fn reset_scroll(&mut self) {
        self.scroll.y_scroller.reset();
        self.reset_ring();
    }

    pub fn transiting(&self) -> bool {
        self.transit.is_some()
    }

    pub fn on_result(&mut self, t: f32, delete: bool) {
        if let Some(transit) = &mut self.transit {
            transit.start_time = t;
            transit.back = true;
            transit.done = false;
            transit.delete = delete;
        }
    }

    pub fn need_update(&self) -> bool {
        NEED_UPDATE.fetch_and(false, Ordering::Relaxed)
    }

    /// 删除当前选中谱面（融合页里通过 ⋯ 菜单的「删除」调用）：删磁盘目录 + 数据记录
    pub fn delete_current(&mut self) -> Result<()> {
        let n = self.charts.as_ref().map_or(0, |c| c.len());
        let sel = self.current_index(n);
        let Some(chart) = self.charts.as_ref().and_then(|c| c.get(sel)).and_then(|it| it.chart.as_ref()) else {
            return Ok(());
        };
        let path = if let Some(path) = &chart.local_path {
            path.clone()
        } else if let Some(path) = chart.remote_local_path() {
            path
        } else {
            String::new()
        };
        // 内置谱面没有磁盘目录（`builtin:` 拼进路径在 Windows 会 os error 123），只丢记录、不碰文件系统
        if !path.is_empty() && !path.starts_with("builtin:") {
            std::fs::remove_dir_all(format!("{}/{path}", dir::charts()?))?;
        }
        {
            let data = get_data_mut();
            if let Some(chart) = data.find_chart_by_path(path.as_str()) {
                data.charts.remove(chart);
            }
        }
        save_data()?;
        NEED_UPDATE.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn current_index(&self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        let r = self.ring_target.unwrap_or(self.ring_pos);
        (r.round() as i32).clamp(0, n as i32 - 1) as usize
    }

    /// 外部按钮（随机）：把列表滚到指定项
    pub fn select_index(&mut self, idx: usize) {
        let n = self.charts.as_ref().map_or(0, |c| c.len());
        if n == 0 {
            return;
        }
        self.ring_target = Some(idx.min(n - 1) as f32);
        self.ring_speed = 0.;
    }

    /// 顶部工具栏「随机」：随机抽一首（尽量不要抽到当前这首）
    pub fn select_random(&mut self) {
        let n = self.charts.as_ref().map_or(0, |c| c.len());
        if n == 0 {
            return;
        }
        let cur = self.current_index(n);
        let idx = if n == 1 {
            0
        } else {
            use ::rand::{thread_rng, Rng};
            let mut r = thread_rng().gen_range(0..n - 1);
            if r >= cur {
                r += 1;
            }
            r
        };
        self.select_index(idx);
    }

    fn in_play_box(lay: &SelLayout, pos: Vec2) -> bool {
        let mx = lay.inv_x(pos.x);
        let my = lay.inv_y(pos.y);
        let (x0, y0, w, h) = PLAY_BOX;
        mx >= x0 && mx <= x0 + w && my >= y0 && my <= y0 + h
    }

    fn hit_test(&self, lay: &SelLayout, pos: Vec2, n: usize) -> PressTarget {
        let mx = lay.inv_x(pos.x);
        let my = lay.inv_y(pos.y);
        // 谱面信息的白色难度块（SEL_DIFF）：长按 1 秒进隐藏 SP；必须放在信息板前面判，
        // 否则难度块落在 SEL_BOARD 范围内会被当成普通信息板长按。
        let (dx, dy, dw, dh) = SEL_DIFF;
        if mx >= dx && mx <= dx + dw && my >= dy && my <= dy + dh {
            return PressTarget::Difficulty;
        }
        // 播放键（右下角斜切白块）
        let (px0, py0, pw, ph) = PLAY_BOX;
        if mx >= px0 && mx <= px0 + pw && my >= py0 && my <= py0 + ph {
            return PressTarget::Enter;
        }
        // 曲绘斜切平行四边形
        if point_in_poly(mx, my, &COVER_POLY) {
            return PressTarget::Enter;
        }
        // 选中行的大信息板
        let (bx, by, bw, bh) = SEL_BOARD;
        if mx >= bx && mx <= bx + bw && my >= by && my <= by + bh {
            return PressTarget::Enter;
        }
        // 斜向列表的普通行（点别的行 = 选中它）
        let sel = self.current_index(n);
        let p = self.ring_pos;
        for i in 0..n {
            if i == sel {
                continue;
            }
            let (x, y) = row_pos(i, p);
            if (my - y).abs() <= ROW_HALF_H && mx >= x - 26. && mx <= x + 680. {
                return PressTarget::Item(i);
            }
        }
        PressTarget::None
    }

    pub fn touch(&mut self, touch: &Touch, t: f32, _rt: f32) -> Result<bool> {
        if self.chart_menu.showing() {
            self.chart_menu.touch(touch, t);
            return Ok(true);
        }
        let r = self.view_rect;
        let n = self.charts.as_ref().map_or(0, |c| c.len());
        if n == 0 || r.w <= 0. || r.h <= 0. {
            return Ok(false);
        }
        let lay = SelLayout::new(r);
        match touch.phase {
            TouchPhase::Started => {
                if !r.contains(touch.position) {
                    return Ok(false);
                }
                let press = self.hit_test(&lay, touch.position, n);
                let press_on_play = matches!(press, PressTarget::Enter) && Self::in_play_box(&lay, touch.position);
                self.drag = Some(DragState {
                    touch_id: touch.id,
                    last_pos: touch.position,
                    moved: 0.,
                    dragging: false,
                    press,
                    press_on_play,
                    press_time: t,
                    long_fired: false,
                });
                self.ring_target = None;
                self.ring_speed = 0.;
                Ok(true)
            }
            TouchPhase::Moved => {
                let last_t = self.last_t;
                let Some(drag) = &mut self.drag else { return Ok(false) };
                if drag.touch_id != touch.id {
                    return Ok(false);
                }
                let delta = touch.position - drag.last_pos;
                drag.last_pos = touch.position;
                drag.moved += delta.length();
                if !drag.dragging && drag.moved > 0.016 {
                    drag.dragging = true;
                }
                if drag.dragging {
                    // 竖向拖动：手指上滑 = 列表往下翻（选中项序号 +1）
                    let dy = delta.y / lay.sy;
                    let d_idx = -dy / LIST_PITCH;
                    // 越过首尾时加阻尼
                    let lo = 0.0f32;
                    let hi = (n - 1) as f32;
                    let damped = if (self.ring_pos <= lo && d_idx < 0.) || (self.ring_pos >= hi && d_idx > 0.) {
                        d_idx * 0.25
                    } else {
                        d_idx
                    };
                    self.ring_pos = (self.ring_pos + damped).clamp(lo - 1.2, hi + 1.2);
                    let dt = if last_t.is_finite() { (t - last_t).max(1. / 240.) } else { 1. / 60. };
                    let inst = (damped / dt).clamp(-40., 40.);
                    self.ring_speed = self.ring_speed * 0.5 + inst * 0.5;
                }
                Ok(true)
            }
            TouchPhase::Ended => {
                let Some(drag) = self.drag.take() else { return Ok(false) };
                if drag.touch_id != touch.id {
                    self.drag = Some(drag);
                    return Ok(false);
                }
                let mut refresh = false;
                if drag.dragging {
                    // 惯性滑行后吸附到最近一项
                    let proj = self.ring_pos + (self.ring_speed * 0.16).clamp(-3., 3.);
                    self.ring_target = Some(proj.round().clamp(0., (n - 1) as f32));
                    if self.can_refresh && (self.ring_pos < -0.45 || self.ring_pos > (n - 1) as f32 + 0.45) {
                        refresh = true;
                    }
                    self.ring_speed = 0.;
                } else if !drag.long_fired && !self.suppress_click {
                    match drag.press {
                        PressTarget::Enter => {
                            let sel = self.current_index(n);
                            self.ring_target = Some(sel as f32);
                            // 融合详情页里：「开始（播放键）」直接开打；曲绘 / 信息板平常只是展示，
                            // 只有多选、选曲绘、噪域模式、多人选谱、特殊卡片这些语义下才算「激活」
                            let special = self.charts.as_ref().and_then(|c| c.get(sel)).map_or(true, |it| it.chart.is_none());
                            let in_mp_room = crate::mp::MP_SESSION.with(|it| it.borrow().as_ref().is_some_and(|s| s.in_room()));
                            let force = drag.press_on_play
                                || special
                                || self.multi_select.is_some()
                                || CHOOSE_COVER.load(Ordering::Relaxed)
                                || self.noise_zone_mode
                                || in_mp_room;
                            if force {
                                self.activate(sel, t)?;
                            } else {
                                // 曲绘 / 信息板平常只是展示：点一下给个按键音反馈，不跳任何界面
                                button_hit();
                            }
                        }
                        PressTarget::Item(idx) => {
                            button_hit();
                            if self.edit_move_state.is_some() {
                                self.apply_move(idx);
                            } else {
                                self.ring_target = Some(idx as f32);
                            }
                        }
                        PressTarget::None | PressTarget::Difficulty => {}
                    }
                }
                self.suppress_click = false;
                if refresh {
                    self.need_refresh = true;
                }
                Ok(true)
            }
            TouchPhase::Cancelled => {
                self.drag = None;
                Ok(false)
            }
            _ => Ok(false),
        }
    }

    fn has_header(&self) -> bool {
        self.charts.as_ref().is_some_and(|it| it.first().is_some_and(|item| item.chart.is_none()))
    }

    fn open_chart_menu(&mut self, id: usize) {
        if self.multi_select.is_some() {
            return;
        }
        let Some(item) = self.charts.as_ref().and_then(|c| c.get(id)) else { return };
        if item.chart.is_none() {
            return;
        }
        self.editing_chart = Some(id);
        let mut options = vec![tl!("select").into_owned()];
        if self.allow_edit {
            options.extend([
                tl!("move-to-first").into_owned(),
                tl!("move-to-last").into_owned(),
                tl!("move-before").into_owned(),
                tl!("move-after").into_owned(),
            ]);
        }
        self.chart_menu.set_options(options);
        self.chart_menu.set_selected(usize::MAX);
        self.need_show_chart_menu = true;
    }

    fn apply_move(&mut self, id: usize) {
        let Some(after) = self.edit_move_state.take() else { return };
        let has_header = self.has_header();
        let Some(editing) = self.editing_chart else { return };
        if self.charts.as_ref().and_then(|c| c.get(id)).map_or(true, |it| it.chart.is_none()) {
            // 点到占位卡不算移动目标
            self.edit_move_state = Some(after);
            return;
        }
        let to = if after { id + (id < editing) as usize } else { id - (id > editing) as usize };
        if let Some(charts) = &mut self.charts {
            if editing < charts.len() && to < charts.len() {
                let chart = charts.remove(editing);
                charts.insert(to, chart);
                assert!(to >= has_header as usize);
                self.movement = Some((editing - has_header as usize, to - has_header as usize));
                self.ring_pos = to as f32;
                self.ring_target = Some(to as f32);
            }
        }
    }

    fn toggle_multi_select(&mut self, id: usize) {
        let Some(sel) = &mut self.multi_select else { return };
        let Some(chart) = self.charts.as_ref().and_then(|c| c.get(id)).and_then(|it| it.chart.as_ref()) else {
            return;
        };
        let r = chart.to_bare_ref();
        let mut removed = false;
        sel.retain(|it| {
            if it == &r {
                removed = true;
                false
            } else {
                true
            }
        });
        if !removed {
            if self.selection_limit.is_some_and(|limit| sel.len() >= limit) {
                show_message("课题只能选择三首曲目，请先取消一首").warn();
                return;
            }
            if self.selection_limit.is_some() && r.find_local_path().ok().flatten().is_none() && chart.local_path.is_none() {
                show_message("请先下载此谱面，再加入课题").warn();
                return;
            }
            sel.push(r);
        }
    }

    /// 点击选中条 / 曲绘 / 播放键 / 居中项：进入谱面 / 多选 / 选曲绘 / 噪域开打 / 多人选谱
    fn activate(&mut self, id: usize, t: f32) -> Result<()> {
        let is_special = self.charts.as_ref().and_then(|c| c.get(id)).map_or(true, |it| it.chart.is_none());
        if is_special {
            self.editing_chart = None;
            self.edit_move_state = None;
            button_hit_large();
            self.clicked_special = true;
            return Ok(());
        }
        // 多人房间：选谱并进入
        let handled_by_mp = crate::mp::MP_SESSION.with(|it| {
            let mut guard = it.borrow_mut();
            let Some(session) = guard.as_mut() else { return false };
            if !session.in_room() {
                return false;
            }
            let Some(chart) = self.charts.as_ref().and_then(|c| c.get(id)).and_then(|it| it.chart.as_ref()) else {
                return false;
            };
            if let Some(cid) = chart.info.id {
                session.select_chart(cid);
            } else {
                session.select_local_chart(chart.local_path.clone().unwrap_or_default(), chart.info.name.clone());
            }
            true
        });
        if handled_by_mp {
            crate::mp::request_enter();
            button_hit_large();
            return Ok(());
        }
        if self.multi_select.is_some() {
            button_hit();
            self.toggle_multi_select(id);
            return Ok(());
        }
        if CHOOSE_COVER.load(Ordering::Relaxed) {
            button_hit();
            let chosen = self.charts.as_ref().and_then(|c| c.get(id)).and_then(|it| it.chart.as_ref()).map(|chart| {
                if let Some(cid) = chart.info.id {
                    Ok(cid)
                } else {
                    Err(chart.local_path.clone().unwrap())
                }
            });
            if let Some(chosen) = chosen {
                CHOSEN_COVER.with(|it| {
                    *it.borrow_mut() = Some(chosen);
                });
            }
            return Ok(());
        }
        button_hit();
        self.play_flash = 1.;
        // 课题模式下点曲绘/选中信息板不开打（加入课题走右侧 ✓，开始走播放卡）
        if self.course_mode {
            return Ok(());
        }
        if self.noise_zone_mode {
            return self.open_chart(id, t);
        }
        // 融合页：就地开打，不再切到单独的 song.rs 详情页
        self.play_requested = true;
        Ok(())
    }

    /// 打开谱面详情（SongScene）
    fn open_chart(&mut self, id: usize, t: f32) -> Result<()> {
        let Some(chart) = self.charts.as_ref().and_then(|c| c.get(id)).and_then(|it| it.chart.as_ref()).cloned() else {
            return Ok(());
        };
        // [躲避噪域] 直接从谱面库开打：跳过选歌页，用噪域模式进谱
        if self.noise_zone_mode {
            let Some(path) = chart.local_path.clone() else {
                show_message("请先下载此谱面").warn();
                return Ok(());
            };
            if self.launch_task.is_some() {
                return Ok(());
            }
            self.stop_preview();
            self.launch_task = crate::scene::SongScene::global_launch_preview(
                chart.info.id,
                &path,
                prpr::config::Mods::NOISE_ZONE,
                prpr::config::HpMode::Off,
                prpr::scene::GameMode::Normal,
                None,
                None,
                None,
                false,
                false,
                false,
                None,
                false,
                None,
            )?;
            return Ok(());
        }
        let download_path = chart.remote_local_path();
        let scene = SongScene::new(
            chart.clone(),
            if let Some(path) = &chart.local_path {
                Some(path.clone())
            } else {
                let path = download_path.clone().unwrap();
                if Path::new(&format!("{}/{path}", dir::charts()?)).exists() {
                    Some(path)
                } else {
                    None
                }
            },
            Arc::clone(&self.icons),
            self.rank_icons.clone(),
            chart
                .local_path
                .as_ref()
                .and_then(|path| get_data().charts.iter().find(|it| &it.local_path == path).map(|it| it.mods))
                .unwrap_or_default(),
            chart
                .local_path
                .as_ref()
                .and_then(|path| get_data().charts.iter().find(|it| &it.local_path == path).map(|it| it.hp))
                .unwrap_or_default(),
        );
        self.stop_preview();
        self.transit = Some(TransitState {
            id: id as _,
            rect: None,
            chart,
            start_time: t,
            next_scene: Some(NextScene::Overlay(Box::new(scene))),
            back: false,
            done: false,
            delete: false,
        });
        self.play_flash = 1.;
        Ok(())
    }

    pub fn update(&mut self, t: f32) -> Result<bool> {
        let dt = if self.last_t.is_nan() {
            1. / 60.
        } else {
            (t - self.last_t).clamp(0., 0.1)
        };
        self.last_t = t;
        self.play_flash = (self.play_flash - dt * 5.).max(0.);

        // [躲避噪域] 谱面载入完成后，把场景交给页面栈
        if let Some(task) = &mut self.launch_task {
            if let Some(res) = poll_future(task.as_mut()) {
                self.launch_task = None;
                match res {
                    Ok(scene) => {
                        self.pending_scene = Some(match scene {
                            NextScene::Replace(scene) => NextScene::Overlay(scene),
                            other => other,
                        })
                    }
                    Err(err) => show_error(err),
                }
            }
        }
        let refreshed = self.need_refresh && self.can_refresh;
        self.need_refresh = false;
        self.chart_menu.update(t);
        self.scroll.update(t);
        // 鼠标滚轮（Scroll 没挂矩阵不会自己吃掉，这里手动取走）
        let (_, wheel_y) = prpr::judge::take_wheel();

        // ===== 斜向列表动画 & 长按 =====
        let n = self.charts.as_ref().map_or(0, |c| c.len());
        if n > 0 {
            let hi = (n - 1) as f32;
            let rotating = self.drag.as_ref().is_some_and(|d| d.dragging);
            // 滚轮：一格挪一项（向上滚 = 前一项）
            if wheel_y != 0.
                && wheel_y.is_finite()
                && !rotating
                && self.drag.is_none()
                && self.transit.is_none()
                && self.multi_select.is_none()
                && !self.chart_menu.showing()
            {
                let base = self.ring_target.unwrap_or(self.ring_pos);
                let steps = wheel_y.abs().max(1.).round();
                let target = (base - wheel_y.signum() * steps).clamp(0., hi);
                if (target - base).abs() > 0.01 {
                    self.ring_target = Some(target);
                    self.ring_speed = 0.;
                }
            }
            if !rotating {
                if let Some(target) = self.ring_target {
                    let target = target.clamp(0., hi);
                    let d = target - self.ring_pos;
                    if d.abs() < 0.0015 || get_data().prefer_reduced_motion {
                        self.ring_pos = target;
                        self.ring_target = None;
                    } else {
                        self.ring_pos += d * (1. - (-15. * dt).exp());
                    }
                } else if self.ring_pos < 0. || self.ring_pos > hi {
                    self.ring_target = Some(self.ring_pos.clamp(0., hi));
                }
            }
            if self.multi_select.is_none() && self.transit.is_none() {
                let cur = self.current_index(n);
                let mut fire = None;
                let mut sp_fire = None;
                if let Some(drag) = &mut self.drag {
                    if !drag.dragging && !drag.long_fired {
                        match drag.press {
                            // 谱面信息的难度块：长按满 1 秒 → 进入 Message 的隐藏 SP 难度
                            PressTarget::Difficulty => {
                                if t - drag.press_time > 1.0 {
                                    drag.long_fired = true;
                                    let chart = self
                                        .charts
                                        .as_ref()
                                        .and_then(|c| c.get(cur))
                                        .and_then(|it| it.chart.as_ref());
                                    if let Some(chart) = chart {
                                        if chart.chart_type == ChartType::Phigros {
                                            if let Some(key) = chart.info.id.and_then(crate::phigros::lookup) {
                                                if key.diff != 4 && crate::phigros::has_sp(&key.id) {
                                                    sp_fire = Some(key.id.clone());
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            PressTarget::Item(_) | PressTarget::Enter => {
                                if t - drag.press_time > 0.55 {
                                    let idx = match drag.press {
                                        PressTarget::Item(i) => Some(i),
                                        // 长按「开始」按钮不算长按选歌；曲绘 / 信息板上长按才弹排序菜单
                                        PressTarget::Enter => if drag.press_on_play { None } else { Some(cur) },
                                        _ => None,
                                    };
                                    if let Some(idx) = idx {
                                        if self.charts.as_ref().and_then(|c| c.get(idx)).is_some_and(|it| it.chart.is_some()) {
                                            drag.long_fired = true;
                                            fire = Some(idx);
                                        }
                                    }
                                }
                            }
                            PressTarget::None => {}
                        }
                    }
                }
                if let Some(song_id) = sp_fire {
                    self.suppress_click = true;
                    self.sp_request = Some(song_id);
                }
                if let Some(idx) = fire {
                    self.suppress_click = true;
                    self.ring_target = Some(idx as f32);
                    self.scroll.y_scroller.halt();
                    self.open_chart_menu(idx);
                }
            }
        }

        // ===== 选中项预览试听：停下来（约 0.16s）后自动播放所选谱面的试听音频 =====
        let cur_preview = if self.transit.is_some() || self.multi_select.is_some() {
            None
        } else {
            self.selected_chart().map(|c| (Self::preview_key(c), c.clone()))
        };
        // 原版 Phigros：列表里每切到一个新谱面就播一遍 Choosechart.ogg（只播一次，不等预览试听）
        let sel_key = cur_preview.as_ref().map(|(k, _)| k.clone());
        if sel_key != self.last_select_key {
            let changed = self.last_select_key.is_some() && sel_key.is_some();
            self.last_select_key = sel_key;
            if changed {
                prpr::ui::chart_switch();
            }
        }
        let cur_key = cur_preview.as_ref().map(|(k, _)| k.clone());
        if cur_key != self.preview_key {
            if self.preview.is_some() || self.preview_task.is_some() {
                self.stop_preview();
            }
            match cur_preview {
                None => {
                    self.preview_pending_key = None;
                }
                Some((key, chart)) => {
                    if self.preview_pending_key.as_deref() != Some(key.as_str()) {
                        self.preview_pending_key = Some(key);
                        self.preview_pending_since = t;
                    } else if self.drag.is_none() && t - self.preview_pending_since >= 0.16 {
                        self.preview_pending_key = None;
                        // Phigros 栏：趁当前曲目开始试听，后台预取前后各两首的曲绘与音乐，
                        // 滑过去 / 点过去时已经是缓存命中，即点即出
                        if chart.chart_type == ChartType::Phigros {
                            self.prefetch_phigros_neighbors();
                        }
                        self.begin_preview(key, chart);
                    }
                }
            }
        }
        if let Some(task) = &mut self.preview_task {
            if let Some(res) = task.take() {
                self.preview_task = None;
                match res {
                    Ok(clip) => match create_music(clip) {
                        Ok(music) => {
                            self.preview = Some(music);
                        }
                        Err(err) => warn!(?err, "failed to play preview music"),
                    },
                    Err(err) => warn!(?err, "failed to load preview audio"),
                }
            }
        }

        if self.chart_menu.changed() {
            let has_header = self.has_header();
            if let Some(editing) = self.editing_chart {
                match self.chart_menu.selected() {
                    0 => {
                        if let Some(chart) = self.charts.as_ref().and_then(|c| c.get(editing)).and_then(|it| it.chart.as_ref()) {
                            self.multi_select = Some([chart.to_bare_ref()].into());
                        }
                        self.editing_chart = None;
                    }
                    1 => {
                        if let Some(charts) = &mut self.charts {
                            if editing < charts.len() {
                                self.movement = Some((editing - has_header as usize, 0));
                                let chart = charts.remove(editing);
                                charts.insert(has_header as usize, chart);
                                self.ring_pos = has_header as usize as f32;
                                self.ring_target = Some(has_header as usize as f32);
                            }
                        }
                        self.editing_chart = None;
                    }
                    2 => {
                        if let Some(charts) = &mut self.charts {
                            if editing < charts.len() {
                                let len = charts.len();
                                self.movement = Some((editing - has_header as usize, len - 1 - has_header as usize));
                                let chart = charts.remove(editing);
                                charts.push(chart);
                                self.ring_pos = (len - 1) as f32;
                                self.ring_target = Some((len - 1) as f32);
                            }
                        }
                        self.editing_chart = None;
                    }
                    3 | 4 => {
                        let after = self.chart_menu.selected() == 4;
                        self.edit_move_state = Some(after);
                        self.ring_target = Some(editing as f32);
                        show_message(tl!("choose-target"));
                    }
                    _ => {}
                }
            }
        }
        if let Some(transit) = &mut self.transit {
            transit.chart.illu.settle(t);
            if t > transit.start_time + transit_time().unwrap_or_default() {
                if transit.back {
                    if transit.delete {
                        let mut changed = false;
                        if let Some(item) = self.charts.as_ref().and_then(|c| c.get(transit.id as usize)) {
                            if let Some(chart) = &item.chart {
                                let data = get_data_mut();
                                let path = if let Some(path) = &chart.local_path {
                                    path.clone()
                                } else {
                                    chart.remote_local_path().unwrap_or_default()
                                };
                                // 内置谱面没有磁盘目录（`builtin:` 拼进路径在 Windows 会 os error 123），
                                // 删除时只丢记录、不碰文件系统
                                if !path.starts_with("builtin:") {
                                    std::fs::remove_dir_all(format!("{}/{path}", dir::charts()?))?;
                                }

                                if let Some(chart) = data.find_chart_by_path(path.as_str()) {
                                    data.charts.remove(chart);
                                }
                                changed = true;
                            }
                        }
                        if changed {
                            save_data()?;
                            NEED_UPDATE.store(true, Ordering::SeqCst);
                        }
                    } else {
                        self.back_fade_in = Some((transit.id, t));
                    }
                    self.transit = None;
                } else {
                    transit.done = true;
                }
            }
        }

        if let Some(charts) = &mut self.charts {
            for chart in charts {
                if let Some(chart) = &mut chart.chart {
                    chart.illu.settle(t);
                }
            }
        }

        // ===== 选中谱面的无压缩原图 + 由原图算的高斯模糊背景 =====
        // 只给当前选中的这一项解原图（列表里其它谱面仍只用缩略图，内存可控）；
        // 在线谱面没有本地原图，这里 sel_path 为 None，绘制时退回缩略图。
        let sel_path = if n > 0 {
            self.charts
                .as_ref()
                .and_then(|c| c.get(self.current_index(n)))
                .and_then(|it| it.chart.as_ref())
                .and_then(|c| c.local_path.clone())
        } else {
            None
        };
        if sel_path != self.hd_key {
            self.hd_key = sel_path.clone();
            self.hd_tex = None;
            self.hd_blur = None;
            self.hd_task = None;
            if let Some(path) = sel_path {
                // 先查跨页面缓存：重新进谱面库 / 切回同一首时直接复用已解好的原图 + 模糊背景，
                // 不用再解 2048×1080 原图、生成 mipmap、上传 8MB 大贴图（这些在主线程会造成进库卡一下）
                let hit = HD_CACHE.with(|cache| {
                    cache
                        .borrow()
                        .iter()
                        .rev()
                        .find(|it| it.0 == path)
                        .map(|it| (it.1.clone(), it.2.clone()))
                });
                if let Some((tex, blur)) = hit {
                    self.hd_tex = Some(tex);
                    self.hd_blur = Some(blur);
                } else {
                    self.hd_task = Some(Task::new(async move {
                        let mut fs = fs_from_path(&path)?;
                        let info = fs::load_info(fs.as_mut()).await?;
                        let bytes = fs.load_file(&info.illustration).await?;
                        let img = image::load_from_memory(&bytes)?;
                        let blurred = Images::blurred(&img);
                        Ok((img, blurred))
                    }));
                }
            }
        }
        if let Some(task) = &mut self.hd_task {
            if let Some(res) = task.take() {
                self.hd_task = None;
                match res {
                    Ok((img, blurred)) => {
                        // 原图纹理带 mipmap：画到比原图小的框里时缩小也不糊不闪
                        let tex = SafeTexture::from(img).with_mipmap();
                        let blur = SafeTexture::from(blurred);
                        self.hd_tex = Some(tex.clone());
                        self.hd_blur = Some(blur.clone());
                        if let Some(path) = self.hd_key.clone() {
                            HD_CACHE.with(|cache| {
                                let mut cache = cache.borrow_mut();
                                cache.retain(|it| it.0 != path);
                                cache.push((path.clone(), tex, blur));
                                while cache.len() > HD_CACHE_MAX {
                                    cache.remove(0);
                                }
                            });
                        }
                    }
                    Err(err) => warn!(?err, "failed to load hd illustration"),
                }
            }
        }

        Ok(refreshed)
    }

    pub fn selected_chart(&self) -> Option<&ChartItem> {
        let charts = self.charts.as_ref()?;
        let sel = self.current_index(charts.len());
        charts.get(sel).and_then(|it| it.chart.as_ref())
    }

    /// 当前选中谱面已经解好的 (模糊背景, 曲绘) 贴图：给加载页首帧占位用
    pub fn preload_art(&self) -> Option<(SafeTexture, SafeTexture)> {
        let bg = self.hd_blur.clone().or_else(|| {
            self.selected_chart()
                .and_then(|c| c.illu.blurred.lock().unwrap().clone())
        })?;
        let cover = self
            .hd_tex
            .clone()
            .or_else(|| self.selected_chart().map(|c| c.illu.texture.1.clone()))?;
        Some((bg, cover))
    }

    /// 整个谱面库页面的全屏背景层：当前选中谱面曲绘的高斯模糊（铺满全屏，CropCenter）；
    /// 曲绘还没加载 / 没有曲绘时退回白底（设计稿样图是透明底，透出的就是这层模糊曲绘）。
    pub fn render_fullscreen_bg(&mut self, ui: &mut Ui, full: Rect, _t: f32) {
        let bg = self.hd_blur.clone().or_else(|| {
            self.selected_chart()
                .and_then(|c| c.illu.blurred.lock().unwrap().clone())
        });
        if let Some(tex) = bg {
            ui.fill_rect(full, (*tex, full, ScaleType::CropCenter, WHITE));
        } else {
            ui.fill_rect(full, Color::new(1., 1., 1., 1.));
        }
    }

    pub fn render(&mut self, ui: &mut Ui, r: Rect, t: f32) {
        self.view_rect = r;
        let Some(n) = self.charts.as_ref().map(|c| c.len()) else {
            let ct = r.center();
            ui.loading(ct.x, ct.y, t, Color::new(0.1, 0.1, 0.12, 1.), ());
            return;
        };
        if n == 0 {
            let ct = r.center();
            ui.text(ttl!("list-empty"))
                .pos(ct.x, ct.y)
                .anchor(0.5, 0.5)
                .no_baseline()
                .color(Color::new(0.1, 0.1, 0.12, 1.))
                .draw();
            return;
        }
        let sel = self.current_index(n);
        let lay = SelLayout::new(r);
        if self.editing_chart == Some(sel) && self.need_show_chart_menu {
            self.need_show_chart_menu = false;
            self.chart_menu.set_auto_adjust(Some(ui.screen_rect().nonuniform_feather(-0.03, -0.05)));
            self.chart_menu.show(ui, t, lay.rect_lt(560., 720., 1200., 920.));
        }
        if let Some(transit) = &mut self.transit {
            if transit.id as usize == sel {
                transit.rect = Some(lay.rect_lt(COVER_BOX.0, COVER_BOX.1, COVER_BOX.2, COVER_BOX.3));
            }
        }
        let ring_pos = self.ring_pos;
        let multi_select = self.multi_select.as_deref();
        let play_flash = self.play_flash;
        let back_fade_in = &mut self.back_fade_in;
        let rank_icons = &self.rank_icons;
        let hd_tex = self.hd_tex.clone();
        let charts = self.charts.as_mut().unwrap();
        self.fader.reset();
        self.fader.for_sub(|f| {
            f.render(ui, t, |ui| {
                ui.scissor(r, |ui| {
                    with_songselect_ui(|tex| {
                        render_select_list(ui, lay, charts, sel, ring_pos, t, multi_select, back_fade_in, play_flash, rank_icons, tex, hd_tex.as_ref());
                    })
                });
            });
        });
        self.chart_menu.render(ui, t, 1.);
    }

    pub fn render_top(&mut self, ui: &mut Ui, t: f32) {
        if let Some(transit) = &self.transit {
            if let Some(fr) = transit.rect {
                let p = transit_time().map_or(1., |tt| ((t - transit.start_time) / tt).clamp(0., 1.));
                let p = (1. - p).powi(4);
                let p = if transit.back { p } else { 1. - p };
                let r = Rect::tween(&fr, &ui.screen_rect(), p);
                let path = r.rounded(0.02 * (1. - p));
                ui.fill_path(&path, (*transit.chart.illu.texture.1, r.feather(0.01 * (1. - p))));
                ui.fill_path(&path, semi_black(0.55));
            }
        }
    }

    pub fn next_scene(&mut self) -> Option<NextScene> {
        if let Some(scene) = self.pending_scene.take() {
            return Some(scene);
        }
        if let Some(transit) = &mut self.transit {
            if transit.done {
                return transit.next_scene.take();
            }
        }
        None
    }
}


#[allow(clippy::too_many_arguments)]
fn render_select_list(
    ui: &mut Ui,
    lay: SelLayout,
    charts: &mut [ChartDisplayItem],
    sel: usize,
    ring_pos: f32,
    t: f32,
    multi_select: Option<&[ChartRef]>,
    back_fade_in: &mut Option<(u32, f32)>,
    play_flash: f32,
    rank_icons: &[SafeTexture; 8],
    tex: &SongSelectUi,
    hd_tex: Option<&SafeTexture>,
) {
    use crate::page::coll::tl as page_tl;

    let r = lay.r;
    let n = charts.len();
    let sel_color = Color::from_rgba(30, 136, 229, 255);
    let dark = Color::new(0.05, 0.05, 0.06, 1.);
    let member_pos = |chart: &ChartItem| -> Option<usize> {
        let set = multi_select?;
        let r = chart.to_bare_ref();
        set.iter().position(|it| it == &r)
    };

    // 1) 列表底板（斜切大黑板）；透明度调低一些，让背景的模糊曲绘和穹顶透出来
    let panel = lay.rect_lt(PANEL_BOX.0, PANEL_BOX.1, PANEL_BOX.0 + PANEL_BOX.2, PANEL_BOX.1 + PANEL_BOX.3);
    draw_select_panel(ui, panel, 0.75);

    // 2) 普通行：歌名 + 难度数 + 最好成绩评级图标
    for i in 0..n {
        if i == sel {
            continue;
        }
        let (x, y) = row_pos(i, ring_pos);
        if y < -ROW_HALF_H * 2. || y > MOCK_H + ROW_HALF_H * 2. {
            continue;
        }
        let item = &charts[i];
        let (label, member) = match &item.chart {
            Some(chart) => (chart.info.name.clone(), member_pos(chart).is_some()),
            None => (page_tl!("label").into_owned(), false),
        };
        // 歌名（实测墨迹高 30 → em 34）；放不下时自动缩字号显示全名，不截断
        let row_sz = fit_text_size(ui, &label, lay.em(34.), 430. * lay.csx);
        ui.text(label)
            .pos(lay.lx(x), lay.ty(y))
            .anchor(0., 0.5)
            .no_baseline()
            .size(row_sz)
            .color(if member { sel_color } else { semi_white(0.96) })
            .draw();
        if let Some(chart) = &item.chart {
            // 难度数（实测墨迹高 42 → em 56）；列宽塞不下就自动缩字号（不截成省略号）
            let num = format_chart_level(&chart.info.level, chart.info.difficulty);
            let num_sz = fit_text_size(ui, &num, lay.em(56.), 90. * lay.csx);
            ui.text(&num)
                .pos(lay.lx(x + ROW_LEVEL_DX), lay.ty(y))
                .anchor(0.5, 0.5)
                .no_baseline()
                .size(num_sz)
                .color(semi_white(0.96))
                .draw();
            // 最好成绩评级图标（φ 用设计稿里那枚 78×77 的 φ；其它档位用原版 rank 图标）
            if let Some((score, _, fc)) = chart_record(chart) {
                if score > 0 {
                    let idx = prpr::judge::icon_index(score as u32, fc);
                    let ir = Rect::new(
                        lay.lx(x + ROW_ICON_DX - 39.),
                        lay.ty(y - 4. - 38.5),
                        78. * lay.csx,
                        77. * lay.csy,
                    );
                    if idx == 7 {
                        ui.fill_rect(ir, (*tex.row_phi, ir, ScaleType::Fit, WHITE));
                    } else {
                        ui.fill_rect(ir, (*rank_icons[idx.min(rank_icons.len() - 1)], ir, ScaleType::Fit, WHITE));
                    }
                }
            }
        }
    }

    // 3) 选中行：大信息板 + 白色难度块 + 歌名/作曲家/难度数/难度名
    let board = lay.rect_lt(SEL_BOARD.0, SEL_BOARD.1, SEL_BOARD.0 + SEL_BOARD.2, SEL_BOARD.1 + SEL_BOARD.3);
    draw_sel_board(ui, board);
    let diff_r = lay.rect_lt(SEL_DIFF.0, SEL_DIFF.1, SEL_DIFF.0 + SEL_DIFF.2, SEL_DIFF.1 + SEL_DIFF.3);
    draw_sel_diff(ui, diff_r);

    let centered_member = charts[sel].chart.as_ref().and_then(|c| member_pos(c));
    let (title, composer, symbol) = match &charts[sel].chart {
        Some(chart) => (chart.info.name.clone(), chart.info.composer.clone(), charts[sel].symbol),
        None => (page_tl!("label").into_owned(), String::new(), charts[sel].symbol),
    };
    // 歌名（实测墨迹高 52 → em 59，左 379 / 中线 581）；放不下时自动缩字号显示全名，不截断
    let title_sz = fit_text_size(ui, &title, lay.em(59.), 540. * lay.csx);
    ui.text(title)
        .pos(lay.lx(SEL_TITLE_POS.0), lay.ty(SEL_TITLE_POS.1))
        .anchor(0., 0.5)
        .size(title_sz)
        .color(if centered_member.is_some() { sel_color } else { WHITE })
        .draw();
    // 作曲家（实测墨迹高 28 → em 34，左 379 / 中线 642）
    if !composer.is_empty() {
        let composer_sz = fit_text_size(ui, &composer, lay.em(34.), 540. * lay.csx);
        ui.text(composer)
            .pos(lay.lx(SEL_COMPOSER_POS.0), lay.ty(SEL_COMPOSER_POS.1))
            .anchor(0., 0.5)
            .size(composer_sz)
            .color(semi_white(0.92))
            .draw();
    }
    if let Some(pos) = centered_member {
        ui.text((pos + 1).to_string())
            .pos(lay.lx(892.), lay.ty(SEL_TITLE_POS.1))
            .anchor(1., 0.5)
            .no_baseline()
            .size(lay.em(56.))
            .color(sel_color)
            .draw();
    }
    if let Some(symbol) = symbol {
        ui.text(symbol.to_string())
            .pos(lay.lx(872.), lay.ty(532.))
            .anchor(0.5, 0.5)
            .no_baseline()
            .size(lay.em(44.))
            .color(Color::from_rgba(255, 205, 60, 255))
            .draw();
    }
    if let Some(chart) = &charts[sel].chart {
        // 难度数（实测 "13" 墨迹 74×53 → em 72，中心 (1030,585.5)）；白块塞不下就自动缩字号
        let num = format_chart_level(&chart.info.level, chart.info.difficulty);
        let num_sz = fit_text_size(ui, &num, lay.em(72.), 180. * lay.csx);
        ui.text(&num)
            .pos(lay.lx(SEL_NUM_CENTER.0), lay.ty(SEL_NUM_CENTER.1))
            .anchor(0.5, 0.5)
            .no_baseline()
            .size(num_sz)
            .color(dark)
            .draw();
        // 难度名（实测 "IN" 墨迹 37×20 → em 27，中心 (1034.5,635)）：
        // EZ/HD/IN/AT 保持原设计深色；其它自定义等级名自动缩字号 + 彩虹色。
        let label = difficulty_label(&chart.info.level);
        if !label.is_empty() {
            if is_standard_level_label(label) {
                let sz = fit_text_size(ui, label, lay.em(27.), 150. * lay.csx);
                ui.text(label)
                    .pos(lay.lx(SEL_LABEL_CENTER.0), lay.ty(SEL_LABEL_CENTER.1))
                    .anchor(0.5, 0.5)
                    .no_baseline()
                    .size(sz)
                    .color(dark)
                    .draw();
            } else {
                draw_rainbow_text(
                    ui,
                    label,
                    lay.lx(SEL_LABEL_CENTER.0),
                    lay.ty(SEL_LABEL_CENTER.1),
                    (0.5, 0.5),
                    lay.em(27.),
                    150. * lay.csx,
                    true,
                );
            }
        }
    }

    // 4) 选中项曲绘：斜切平行四边形（裁切填充）；本地/内置谱面用无压缩原图（hd_tex），
    //    原图还没解出来 / 在线谱面没有本地原图时先退回缩略图。
    //    课题模式下这块曲绘照常显示（课题面板的 UNDO/黑板/难度条/播放卡叠在曲绘上面）。
    if let Some(chart) = &mut charts[sel].chart {
        chart.illu.notify();
        {
            let pts: Vec<(f32, f32)> = COVER_POLY.iter().map(|&(x, y)| (lay.lx(x), lay.ty(y))).collect();
            let path = poly_path_screen(&pts);
            let dest = lay.rect_lt(COVER_BOX.0, COVER_BOX.1, COVER_BOX.2, COVER_BOX.3);
            let a = chart.illu.alpha(t).max(0.);
            let cover = hd_tex.unwrap_or(&chart.illu.texture.1);
            ui.fill_path(&path, (**cover, dest, ScaleType::CropCenter, semi_white(a)));
        }
    }

    // 5) 播放键（右下角斜切白块；按下时略微缩小）——课题模式复用这枚原版播放键（点击走课题开始）
    {
        let fl = play_flash.clamp(0., 1.);
        let ps = 1. - 0.06 * fl;
        let (px0, py0, pw, ph) = PLAY_BOX;
        let pcx = lay.lx(px0 + pw * 0.5);
        let pcy = lay.ty(py0 + ph * 0.5);
        let pr = Rect::new(
            pcx - pw * 0.5 * ps * lay.csx,
            pcy - ph * 0.5 * ps * lay.csy,
            pw * ps * lay.csx,
            ph * ps * lay.csy,
        );
        ui.fill_rect(pr, (*tex.play, pr, ScaleType::Fit, WHITE));
    }

    // 6) 从详情/游玩返回时的淡入
    if let Some((that_id, start_time)) = *back_fade_in {
        if that_id == sel as u32 {
            let p = ((t - start_time) / BACK_FADE_IN_TIME).max(0.);
            if p > 1. || get_data().prefer_reduced_motion {
                *back_fade_in = None;
            } else {
                ui.fill_rect(r, semi_black(0.55 * (1. - p)));
            }
        }
    }
}

// ===== 课题模式一体面板（叠加在曲绘本身上；坐标取自设计稿 G:\Phigros 谱面库\工程.psd / 课题模式样图.png，2560×1440 参考坐标）=====
// 设计稿里右半的大白板只是曲绘占位（蓝色透明底上导出时填的白块），实机直接显示曲绘原图，不再盖白板。
// 右下播放卡在设计稿里就是谱面库原有的那枚播放键（PLAY_BOX 2243,1156,317×200），直接复用，不另画一张。
/// UNDO 灰块（#383838，被右侧黑板压住右下角）
const COURSE_UNDO: [(f32, f32); 4] = [(1190., 738.5), (1332.5, 738.5), (1289.5, 897.5), (1147., 897.5)];
/// 黑板（#000）
const COURSE_BOARD: [(f32, f32); 4] = [(1336.5, 727.), (2205.5, 724.5), (2159., 908.5), (1287.5, 908.5)];
/// 黑板底部三个灰色等级药丸（#383838）
const COURSE_PILLS: [[(f32, f32); 4]; 3] = [
    [(1514., 858.), (1590.5, 858.5), (1576.5, 909.), (1500., 908.5)],
    [(1805.5, 858.), (1882., 858.5), (1868., 909.), (1791.5, 908.5)],
    [(2096., 857.), (2172., 857.2), (2158., 908.), (2082., 907.8)],
];
/// 黑板上三个已选谱面的曲绘槽位：三等分等宽（各 285 宽、间隔 8），第一格不再比后面两格宽
pub(crate) const COURSE_SLOTS: [[(f32, f32); 4]; 3] = [
    [(1337., 727.), (1622., 726.5), (1572.5, 908.5), (1287.5, 908.5)],
    [(1630., 726.5), (1915., 726.), (1865.5, 908.5), (1580.5, 908.5)],
    [(1923., 726.), (2205.5, 724.5), (2159., 908.5), (1873.5, 908.5)],
];
/// 三个药丸的中心（参考坐标，对应设计稿里三个 "18" 墨迹中心）
pub(crate) const COURSE_PILL_CENTERS: [(f32, f32); 3] = [(1545.25, 883.5), (1836.75, 883.5), (2127., 882.5)];
/// 难度条最右端白色 ✓ 确认格
const COURSE_CHECK_CELL: [(f32, f32); 4] = [(1894., 1002.5), (2122., 1002.5), (2094., 1107.5), (1867., 1107.5)];

fn course_gray() -> Color {
    Color::new(56. / 255., 56. / 255., 56. / 255., 1.)
}

fn course_pts(lay: &SelLayout, pts: &[(f32, f32); 4]) -> [(f32, f32); 4] {
    pts.map(|(x, y)| (lay.lx(x), lay.ty(y)))
}

fn fill_course_quad(ui: &mut Ui, pts: &[(f32, f32); 4], color: Color) {
    ui.fill_path(&poly_path_screen(pts), color);
}

/// UNDO 灰块 + 白色回车箭头（"UNDO" 文字由 library.rs 画）
/// 箭头形状按 PSD 逐像素量测：尖 (1219,785)、上撇到 (1229,774)、下撇到 (1229,795.5)、
/// 上横线 1219→1243.65 @ y785.3、右半圆圆心 (1243.65,800.65) 半径 15.35、下横线 1243.65→1231 @ y816。
pub(crate) fn draw_course_undo(ui: &mut Ui, lay: &SelLayout) {
    fill_course_quad(ui, &course_pts(lay, &COURSE_UNDO), course_gray());
    let p = |x: f32, y: f32| (lay.lx(x), lay.ty(y));
    let hw = 1.6 * (lay.csx + lay.csy) * 0.5;
    let cx = 1243.65;
    let cy = 800.65;
    let rr = 15.35;
    // 上横线（左尖 → 弯头）
    draw_seg(ui, p(1219., 785.3), p(cx, 785.3), hw, WHITE);
    // 左尖上下两撇
    draw_seg(ui, p(1219., 785.3), p(1229., 774.3), hw, WHITE);
    draw_seg(ui, p(1219., 785.3), p(1229., 795.5), hw, WHITE);
    // 右半圆弯：圆心 (1243.65,800.65) 半径 15.35
    let mut prev = p(cx, 785.3);
    for i in 1..=16 {
        let ang = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * (i as f32) / 16.;
        let cur = p(cx + rr * ang.cos(), cy + rr * ang.sin());
        draw_seg(ui, prev, cur, hw, WHITE);
        prev = cur;
    }
    // 下横线（弯头 → 左）
    draw_seg(ui, p(cx, 816.), p(1231., 816.), hw, WHITE);
}

/// 黑板本体（#000，三个槽位为空时露出的就是这层黑；已选谱面的曲绘由 library.rs 铺进 COURSE_SLOTS）
pub(crate) fn draw_course_board(ui: &mut Ui, lay: &SelLayout) {
    fill_course_quad(ui, &course_pts(lay, &COURSE_BOARD), Color::new(0., 0., 0., 1.));
}

/// 三个槽位的曲绘（按斜切平行四边形裁切居中填充）
pub(crate) fn draw_course_slot_cover(ui: &mut Ui, lay: &SelLayout, idx: usize, tex: &SafeTexture) {
    let Some(quad) = COURSE_SLOTS.get(idx) else {
        return;
    };
    let pts = course_pts(lay, quad);
    let min_x = pts.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
    let max_x = pts.iter().map(|p| p.0).fold(f32::NEG_INFINITY, f32::max);
    let min_y = pts.iter().map(|p| p.1).fold(f32::INFINITY, f32::min);
    let max_y = pts.iter().map(|p| p.1).fold(f32::NEG_INFINITY, f32::max);
    let dest = Rect::new(min_x, min_y, (max_x - min_x).max(0.), (max_y - min_y).max(0.));
    ui.fill_path(&poly_path_screen(&pts), (**tex, dest, ScaleType::CropCenter, WHITE));
}

/// 三个灰色等级药丸（药丸里的等级数字由 library.rs 画，叠在曲绘上面）
pub(crate) fn draw_course_pills(ui: &mut Ui, lay: &SelLayout) {
    for pill in &COURSE_PILLS {
        fill_course_quad(ui, &course_pts(lay, pill), course_gray());
    }
}

/// 难度条最右端的白色 ✓ 确认格 + 深色勾
pub(crate) fn draw_course_check(ui: &mut Ui, lay: &SelLayout) {
    fill_course_quad(ui, &course_pts(lay, &COURSE_CHECK_CELL), WHITE);
    let p = |x: f32, y: f32| (lay.lx(x), lay.ty(y));
    let hw = 1.9 * (lay.csx + lay.csy) * 0.5;
    let c = Color::from_rgba(26, 26, 30, 255);
    // 勾：拐点 (1985.5,1072)，短段从左上来，长段向右上
    let corner = p(1985.5, 1072.);
    draw_seg(ui, p(1967., 1051.5), corner, hw, c);
    draw_seg(ui, corner, p(2021., 1037.), hw, c);
}

