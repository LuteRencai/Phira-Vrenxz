//! 小游戏：游戏列表页
//!
//! 主页「小游戏」进来是这一页，纵向一条条列玩法（行式列表，以后加游戏只需要往
//! `GAMES` 里补一项，不用改版式）：
//! - 节拍点击：方块贴到判定框的那一下点下去
//! - 躲避噪域：进谱面库挑一首，全部 Note 变成要躲的噪域
//!
//! 躲避噪域那行的图标不是手画的红块，而是噪域模式实机渲染出来的一块噪域
//! （`assets/ui_icons/noise_zone.png`，离屏渲一帧后按红通道抠成透明底）。

use super::{BeatTapPage, LibraryPage, NextPage, Page, SharedState};
use anyhow::Result;
use macroquad::prelude::*;
use prpr::{
    core::BOLD_FONT,
    ext::{semi_black, semi_white, RectExt, SafeTexture, ScaleType},
    scene::{show_error, show_message},
    ui::{ClipType, DRectButton, Scroll, Ui},
};
use std::{borrow::Cow, sync::Arc};
use tracing::warn;

/// 一行的图标
enum Icon {
    /// 判定框 + 落下来的方块（几何画）
    Beat,
    /// 噪域实机截图
    Noise,
}

struct Game {
    key: &'static str,
    title: &'static str,
    sub: &'static str,
    hint: &'static str,
    /// 没有图标就留空（比如纯网页玩法）
    icon: Option<Icon>,
}

/// 想加新游戏就往这里加一条，页面自动多一行
const GAMES: &[Game] = &[
    Game {
        key: "beat",
        title: "节拍点击",
        sub: "卡点判定 · 45 秒一局",
        hint: "开始",
        icon: Some(Icon::Beat),
    },
    Game {
        key: "noise",
        title: "躲避噪域",
        sub: "挑一首谱面 · 躲开落下的噪域",
        hint: "选谱面",
        icon: Some(Icon::Noise),
    },
    Game {
        key: "guess",
        title: "phiguess",
        sub: "猜 Phigros 曲绘 / 谱面 · 已获作者授权",
        hint: "浏览",
        icon: None,
    },
];

/// phiguess 的地址
const PHIGUESS_URL: &str = "https://phiguess.cn/";

const ROW_H: f32 = 0.155;
const ROW_GAP: f32 = 0.018;

pub struct MinigamePage {
    backdrop: crate::splash_ui::Backdrop,
    /// 打开谱面库要用主页那套图标
    icons: Arc<crate::icons::Icons>,
    scroll: Scroll,
    /// 每行（排序后下标, 屏幕矩形）
    rows: Vec<(usize, Rect)>,
    /// 排序：0 = 默认顺序，1 = 按名称
    sort: usize,
    sort_btn: DRectButton,
    /// 排序后实际展示的顺序（存 GAMES 下标）
    order: Vec<usize>,
    /// 噪域实机截图抠出来的图标
    noise_icon: Option<SafeTexture>,
    next: Option<NextPage>,
    back_r: Rect,
    /// 上次询问内置网页是否还开着的时刻（安卓要跨 JNI 问，别每帧问）
    last_web_poll: f64,
}

/// 斜切矩形（与主页菜单按钮同一套语言）
fn fill_para(ui: &mut Ui, r: Rect, sk: f32, color: Color) {
    use lyon::math::point;
    let mut b = lyon::path::Path::builder();
    b.begin(point(r.x + sk, r.y));
    b.line_to(point(r.right() + sk, r.y));
    b.line_to(point(r.right(), r.bottom()));
    b.line_to(point(r.x, r.bottom()));
    b.end(true);
    ui.fill_path(&b.build(), color);
}

fn stroke_para(ui: &mut Ui, r: Rect, sk: f32, width: f32, color: Color) {
    use lyon::math::point;
    let mut b = lyon::path::Path::builder();
    b.begin(point(r.x + sk, r.y));
    b.line_to(point(r.right() + sk, r.y));
    b.line_to(point(r.right(), r.bottom()));
    b.line_to(point(r.x, r.bottom()));
    b.end(true);
    ui.stroke_path(&b.build(), width, color);
}

fn fill_band(ui: &mut Ui, r: Rect, sk: f32, from: f32, to: f32, color: Color) {
    use lyon::math::point;
    let xa = r.x + r.w * from;
    let xb = r.x + r.w * to;
    let mut b = lyon::path::Path::builder();
    b.begin(point(xa + sk, r.y));
    b.line_to(point(xb + sk, r.y));
    b.line_to(point(xb, r.bottom()));
    b.line_to(point(xa, r.bottom()));
    b.end(true);
    ui.fill_path(&b.build(), color);
}

/// 判定框图标
fn draw_icon_beat(ui: &mut Ui, c: Vec2, rad: f32, color: Color) {
    let th = (rad * 0.07).max(0.0035);
    let arm = rad * 0.55;
    for (sx, sy) in [(1., 1.), (-1., 1.), (1., -1.), (-1., -1.)] {
        let px = c.x + rad * sx;
        let py = c.y + rad * sy;
        let hx = if sx > 0. { px - arm } else { px };
        ui.fill_path(
            &Rect::new(hx, py - th * 0.5, arm, th).rounded(th * 0.5),
            color,
        );
        let vy = if sy > 0. { py - arm } else { py };
        ui.fill_path(
            &Rect::new(px - th * 0.5, vy, th, arm).rounded(th * 0.5),
            color,
        );
    }
    let sz = rad * 0.34;
    ui.fill_path(
        &Rect::new(c.x - sz * 0.5, c.y + rad + rad * 0.3, sz, sz).rounded(sz * 0.28),
        WHITE,
    );
}

impl MinigamePage {
    pub fn new(icons: Arc<crate::icons::Icons>) -> Self {
        // 噪域图标：像素直接从可执行文件里带，不依赖外部文件
        let noise_icon = (|| -> Option<SafeTexture> {
            let bytes: &[u8] = include_bytes!("../../assets/ui_icons/noise_zone.png");
            let img = image::load_from_memory(bytes).ok()?.into_rgba8();
            let (w, h) = (img.width() as u16, img.height() as u16);
            Some(SafeTexture::from(Texture2D::from_rgba8(w, h, &img)))
        })();
        let mut this = Self {
            backdrop: crate::splash_ui::Backdrop::new(),
            icons,
            // Scroll 默认的 Scissor 是 (0,0,w,h)，会把左半边裁掉，这里关掉裁剪
            scroll: Scroll::new().use_clip(ClipType::None),
            rows: Vec::new(),
            sort: 0,
            sort_btn: DRectButton::new().with_delta(-0.004),
            order: (0..GAMES.len()).collect(),
            noise_icon,
            next: None,
            back_r: Rect::default(),
            last_web_poll: 0.,
        };
        this.apply_sort();
        this
    }

    fn apply_sort(&mut self) {
        self.order = (0..GAMES.len()).collect();
        if self.sort == 1 {
            self.order
                .sort_by(|&a, &b| GAMES[a].title.cmp(GAMES[b].title));
        }
    }

    /// 内置网页开着时：定期确认它还在（安卓可能被系统返回键关掉），并处理关闭请求
    fn poll_web(&mut self) {
        let now = macroquad::time::get_time() as f64;
        if now - self.last_web_poll >= 0.2 {
            self.last_web_poll = now;
            if crate::webview::is_open() {
                crate::webview::poll_close();
                if crate::webview::is_open() && is_key_pressed(KeyCode::Escape) {
                    crate::webview::close();
                }
            }
        }
        // 桌面端网页是独立窗口，游戏在后台没必要把 GPU 跑满
        #[cfg(target_os = "windows")]
        if crate::webview::is_open() {
            std::thread::sleep(std::time::Duration::from_millis(6));
        }
    }

    fn open(&mut self, game_index: usize, s: &mut SharedState) {
        let Some(g) = GAMES.get(game_index) else {
            return;
        };
        match g.key {
            "beat" => self.next = Some(NextPage::Overlay(Box::new(BeatTapPage::new()))),
            // 躲避噪域：直接打开原来的谱面库，点哪首就用噪域模式开打
            "noise" => {
                match LibraryPage::new_noise_zone(Arc::clone(&self.icons), s.icons.clone()) {
                    Ok(page) => self.next = Some(NextPage::Overlay(Box::new(page))),
                    Err(err) => show_error(err),
                }
            }
            // phiguess：内置浏览器直接开网页，网页数据写在数据目录里，重启还在
            "guess" => {
                if let Err(err) = crate::webview::open(PHIGUESS_URL, "phiguess") {
                    warn!(?err, "open phiguess");
                    show_message(format!("打开网页失败：{err}")).warn();
                }
            }
            _ => {}
        }
    }

    fn list_rect(ui: &Ui) -> Rect {
        let top = -ui.top + 0.30;
        Rect::new(-0.66, top, 1.32, ui.top * 2. - 0.42)
    }

    fn sort_label(&self) -> &'static str {
        if self.sort == 0 {
            "排序 · 默认"
        } else {
            "排序 · 名称"
        }
    }
}

impl Page for MinigamePage {
    fn label(&self) -> Cow<'static, str> {
        // 标题自己在页面里画，别让 MainScene 再叠一个同名标签
        "".into()
    }

    fn update(&mut self, s: &mut SharedState) -> Result<()> {
        self.scroll.update(s.t);
        self.poll_web();
        Ok(())
    }

    fn touch(&mut self, touch: &Touch, s: &mut SharedState) -> Result<bool> {
        let t = s.t;
        let bk = self.back_r;
        if touch.position.x >= bk.x
            && touch.position.x <= bk.right()
            && touch.position.y >= bk.y
            && touch.position.y <= bk.bottom()
        {
            return Ok(false);
        }
        if self.sort_btn.touch(touch, t) {
            self.sort = 1 - self.sort;
            self.apply_sort();
            return Ok(true);
        }
        let dragging = self.scroll.touch(touch, t);
        if touch.phase == TouchPhase::Ended && !dragging {
            for (gi, r) in self.rows.iter() {
                if r.contains(touch.position) {
                    self.open(*gi, s);
                    return Ok(true);
                }
            }
        }
        Ok(dragging)
    }

    fn render(&mut self, ui: &mut Ui, s: &mut SharedState) -> Result<()> {
        let t = s.t;
        self.back_r = ui.back_rect();
        let art = crate::splash_ui::key_art();
        self.backdrop
            .draw(ui, art.as_ref(), macroquad::time::get_time() as f32, 1.0);

        let top = -ui.top;
        let bottom = ui.top;
        ui.fill_rect(
            Rect::new(-1., top, 2., 2. * ui.top),
            Color::new(0.02, 0.025, 0.03, 0.66),
        );

        // 标题
        {
            let mut txt = ui
                .text("小游戏")
                .pos(-0.66, top + 0.12)
                .anchor(0., 0.5)
                .size(0.54)
                .color(WHITE)
                .no_baseline();
            let r = txt.measure();
            let plate = Rect::new(r.x - 0.016, r.y - 0.008, r.w + 0.032, r.h + 0.016);
            txt.ui.fill_path(&plate.rounded(0.01), semi_black(0.4));
            txt.draw_using(&BOLD_FONT);
        }
        ui.fill_rect(
            Rect::new(-0.66, top + 0.195, 0.36, 0.0016),
            semi_white(0.35),
        );
        ui.text(format!("MINIGAMES · {}", GAMES.len()))
            .pos(-0.28, top + 0.19)
            .anchor(0., 0.5)
            .size(0.24)
            .color(semi_white(0.35))
            .draw();

        // 排序按钮（右上角，避开右上角 FPS）
        let sr = Rect::new(0.66 - 0.20, top + 0.09, 0.20, 0.075);
        let sort_label = self.sort_label();
        self.sort_btn.build(ui, t, sr, |ui, _| {
            ui.fill_path(
                &sr.rounded(0.038),
                Color::new(0.06, 0.065, 0.08, 0.8),
            );
            ui.text(sort_label)
                .pos(sr.center().x, sr.center().y)
                .anchor(0.5, 0.5)
                .size(0.24)
                .color(semi_white(0.72))
                .draw();
        });

        // 列表
        let list = Self::list_rect(ui);
        let off = self.scroll.y_scroller.offset;
        let step = ROW_H + ROW_GAP;
        self.rows = self
            .order
            .iter()
            .enumerate()
            .map(|(i, &gi)| {
                (
                    gi,
                    Rect::new(
                        list.x,
                        list.y + i as f32 * step - off,
                        list.w,
                        ROW_H,
                    ),
                )
            })
            .filter(|(_, r)| r.bottom() >= list.y - 0.02 && r.y <= list.bottom() + 0.02)
            .collect();

        let content_h = self.order.len() as f32 * step + 0.02;
        self.scroll.size((list.w, list.h));
        let icons = &self.noise_icon;
        let noise_tex = icons.as_ref();
        self.scroll.render(ui, |ui| {
            for (i, &gi) in self.order.iter().enumerate() {
                let g = &GAMES[gi];
                let r = Rect::new(list.x, list.y + i as f32 * step - off, list.w, ROW_H);
                if r.bottom() < list.y - 0.02 || r.y > list.bottom() + 0.02 {
                    continue;
                }
                let sk = r.h * 0.24;
                fill_para(ui, r, sk, Color::new(0.035, 0.037, 0.046, 0.9));
                stroke_para(ui, r, sk, 0.0012, semi_white(0.16));
                fill_band(ui, r, sk, 0.968, 1.0, semi_white(0.85));

                // 序号
                ui.text(format!("{:02}", gi + 1))
                    .pos(r.x + 0.045, r.center().y)
                    .anchor(0., 0.5)
                    .size(0.30)
                    .color(semi_white(0.32))
                    .no_baseline()
                    .draw();

                // 图标
                let ic = Vec2::new(r.x + 0.20, r.center().y);
                match g.icon {
                    Some(Icon::Beat) => draw_icon_beat(ui, ic, 0.043, semi_white(0.88)),
                    Some(Icon::Noise) => {
                        if let Some(tex) = noise_tex {
                            let iw = 0.16;
                            let ih = iw * 126. / 274.;
                            let ir = Rect::new(ic.x - iw * 0.5, ic.y - ih * 0.5, iw, ih);
                            ui.fill_rect(ir, (**tex, ir, ScaleType::Fit, WHITE));
                        }
                    }
                    None => {}
                }

                // 标题 / 副标
                ui.text(g.title)
                    .pos(r.x + 0.31, r.center().y - 0.021)
                    .anchor(0., 0.5)
                    .size(0.50)
                    .color(WHITE)
                    .no_baseline()
                    .draw_using(&BOLD_FONT);
                ui.text(g.sub)
                    .pos(r.x + 0.31, r.center().y + 0.032)
                    .anchor(0., 0.5)
                    .size(0.29)
                    .color(semi_white(0.48))
                    .draw();

                // 右侧提示
                ui.text(format!("{} →", g.hint))
                    .pos(r.right() - 0.055, r.center().y)
                    .anchor(1., 0.5)
                    .size(0.30)
                    .color(semi_white(0.6))
                    .draw();
            }
            (list.w, content_h)
        });

        ui.text("躲避噪域判定等同 autoplay，成绩不计分")
            .pos(-0.66, bottom - 0.055)
            .anchor(0., 0.5)
            .size(0.26)
            .color(semi_white(0.4))
            .draw();

        Ok(())
    }

    fn next_page(&mut self) -> NextPage {
        self.next.take().unwrap_or_default()
    }
}

impl Drop for MinigamePage {
    fn drop(&mut self) {
        // 离开小游戏页时，内置网页也一起收掉
        crate::webview::close();
    }
}



