//! 自建章节「编辑 / 高级设置」浮层页（章节页选中自建章节后点「编辑章节」，
//! 或在章节谱面视图点击顶部章节名进入）。
//!
//! 可修改的内容（创建后也能反复调整）：
//! - 章节名称（原生输入框）；
//! - 章节简介（可选，显示在展开卡标题下方）；
//! - 章节封面（高级设置：随机抽成员曲绘 / 固定用某个成员谱面的曲绘）；
//! - 章节级 HP 血量限制（高级设置：Off / 1 / 20 / 50 / 100 / 200，只在本章节开局时生效，
//!   不改写任何谱面自己的数据）；
//! - 删除章节（两次点击确认）。
//!
//! 成员谱面列表只读展示：创建后不可增删、不可排序、不可进入编辑/MODS 修改（锁定）。
use super::{NextPage, Page, SharedState};
use crate::{
    charts_view::{draw_songselect_back, fit_text_size, poly_path_screen, SelLayout},
    get_data, get_data_mut, save_data,
};
use anyhow::Result;
use inputbox::InputBox;
use macroquad::prelude::*;
use prpr::ext::ScaleType;
use prpr::{
    config::HpMode,
    scene::{request_input, show_message, take_input},
    ui::{button_hit, Ui},
};
use std::borrow::Cow;

/// HP 高级设置的循环档位（和歌曲详情页的普通游玩 HP Mod 同档）
const HP_CYCLE: [HpMode; 6] = [
    HpMode::Off,
    HpMode::Hp1,
    HpMode::Hp20,
    HpMode::Hp50,
    HpMode::Hp100,
    HpMode::Hp200,
];

fn hp_label(m: HpMode) -> &'static str {
    match m {
        HpMode::Off => "HP 血量: 关",
        HpMode::Hp1 => "HP 血量: 1 (非Perfect-1)",
        HpMode::Hp20 => "HP 血量: 20 (非Perfect-1)",
        HpMode::Hp50 => "HP 血量: 50 (非Perfect-1)",
        HpMode::Hp100 => "HP 血量: 100 (Bad/Miss-1)",
        HpMode::Hp200 => "HP 血量: 200 (Bad/Miss-1)",
        HpMode::Custom => "HP 血量: 自定义",
    }
}

/// 谱面等级显示：和选谱页同一口径，优先读 level 串里的数字
fn level_number(level: &str, difficulty: f32) -> u32 {
    let s = level.trim();
    let parsed = s.to_ascii_lowercase().find("lv.").and_then(|i| {
        let rest = s[i + 3..].trim_start();
        let num: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let num = num.trim_end_matches('.');
        if num.is_empty() {
            None
        } else {
            num.parse::<f32>().ok().filter(|v| v.is_finite())
        }
    });
    let v = parsed.unwrap_or(difficulty);
    if v.is_finite() && v > 0. {
        v as u32
    } else {
        0
    }
}

/// 斜切白色按钮（和章节页 PLAY 按钮同一倾斜方向与斜率）
fn draw_para_btn(ui: &mut Ui, lay: &SelLayout, r: Rect, label: &str, bg: Color, fg: Color) {
    let dx = 0.267 * r.h;
    let pts = [
        (r.x + dx, r.y),
        (r.right(), r.y),
        (r.right() - dx, r.bottom()),
        (r.x, r.bottom()),
    ];
    ui.fill_path(&poly_path_screen(&pts), bg);
    let max_w = (r.w - dx * 2. - 16. * lay.csx).max(10.);
    let sz = fit_text_size(ui, label, lay.em(36.), max_w);
    ui.text(label)
        .pos(r.x + r.w * 0.5, r.y + r.h * 0.5)
        .anchor(0.5, 0.5)
        .no_baseline()
        .size(sz)
        .color(fg)
        .draw();
}

/// 行标签（左对齐，垂直居中）
fn draw_label(ui: &mut Ui, lay: &SelLayout, x: f32, y: f32, text: &str, size_px: f32, color: Color) {
    ui.text(text)
        .pos(lay.lx(x), lay.ty(y))
        .anchor(0., 0.5)
        .no_baseline()
        .size(lay.em(size_px))
        .color(color)
        .draw();
}

/// 输入框式字段（黑色斜切底板 + 左侧白色斜条 + 内容文字；文字超宽自动缩字号）
fn draw_field(ui: &mut Ui, lay: &SelLayout, r: Rect, text: &str, dim: bool, size_px: f32) {
    let dx = 0.267 * r.h;
    let pts = [
        (r.x + dx, r.y),
        (r.right(), r.y),
        (r.right() - dx, r.bottom()),
        (r.x, r.bottom()),
    ];
    ui.fill_path(&poly_path_screen(&pts), Color::new(0., 0., 0., 0.55));
    // 左侧白色斜杠（和底板同一斜率）
    let bw = 8. * lay.csx;
    let bar = [
        (r.x + dx, r.y),
        (r.x + dx + bw, r.y),
        (r.x + bw, r.bottom()),
        (r.x, r.bottom()),
    ];
    ui.fill_path(&poly_path_screen(&bar), WHITE);
    let max_w = (r.w - dx - 64. * lay.csx).max(10.);
    let sz = fit_text_size(ui, text, lay.em(size_px), max_w);
    ui.text(text)
        .pos(r.x + 44. * lay.csx, r.y + r.h * 0.5)
        .anchor(0., 0.5)
        .no_baseline()
        .size(sz)
        .color(if dim { Color::new(1., 1., 1., 0.45) } else { WHITE })
        .draw();
}

pub struct ChapterEditorPage {
    /// 在 `data.user_chapters` 里的下标（打开时固定；保存 / 删除后 Pop 回上一页）
    index: usize,
    /// 草案：只有点「保存」才会写回 data
    name: String,
    desc: String,
    cover: Option<String>,
    hp: HpMode,
    /// 成员谱面（只读锁定的拷贝，不提供任何修改入口）
    charts: Vec<String>,
    /// 删除确认：第一次点变「确认删除」，再点一次才真删
    confirm_delete: bool,
    list_scroll: f32,
    list_max_scroll: f32,
    list_drag: Option<Vec2>,
    next_page: Option<NextPage>,
    /// 整屏穹顶（和谱面库同一套：模糊背景上叠 TriGrid）
    backdrop: crate::splash_ui::Backdrop,
    full: Rect,
    back_rect: Rect,
    name_rect: Rect,
    desc_rect: Rect,
    cover_rect: Rect,
    hp_rect: Rect,
    list_rect: Rect,
    cancel_rect: Rect,
    delete_rect: Rect,
    save_rect: Rect,
}

impl ChapterEditorPage {
    pub fn new(index: usize) -> Self {
        let ch = get_data().user_chapters.get(index).cloned();
        let (name, desc, cover, hp, charts) = match ch {
            Some(ch) => (ch.name, ch.desc, ch.cover, ch.hp, ch.charts),
            None => (String::new(), String::new(), None, HpMode::Off, Vec::new()),
        };
        let zero = Rect::new(0., 0., 0., 0.);
        Self {
            index,
            name,
            desc,
            cover,
            hp,
            charts,
            confirm_delete: false,
            list_scroll: 0.,
            list_max_scroll: 0.,
            list_drag: None,
            next_page: None,
            backdrop: crate::splash_ui::Backdrop::new(),
            full: Rect::new(-1., -1., 2., 2.),
            back_rect: zero,
            name_rect: zero,
            desc_rect: zero,
            cover_rect: zero,
            hp_rect: zero,
            list_rect: zero,
            cancel_rect: zero,
            delete_rect: zero,
            save_rect: zero,
        }
    }

    /// 封面可选项：随机 + 每个本地还存在的成员谱面（指定某张成员曲绘）
    fn cover_options(&self) -> Vec<(Option<String>, String)> {
        let data = get_data();
        let mut out = vec![(None, "随机（从成员谱面里抽）".to_string())];
        for p in &self.charts {
            if let Some(c) = data.charts.iter().find(|it| &it.local_path == p) {
                out.push((Some(p.clone()), format!("指定：{}", c.info.name)));
            }
        }
        out
    }

    fn cover_text(&self) -> String {
        let opts = self.cover_options();
        opts.iter()
            .find(|(v, _)| v.as_deref() == self.cover.as_deref())
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| opts[0].1.clone())
    }

    fn cycle_cover(&mut self) {
        let opts = self.cover_options();
        if opts.len() <= 1 {
            self.cover = None;
            return;
        }
        let next = match opts.iter().position(|(v, _)| v.as_deref() == self.cover.as_deref()) {
            Some(i) => (i + 1) % opts.len(),
            None => 0,
        };
        self.cover = opts[next].0.clone();
    }

    fn cycle_hp(&mut self) {
        let cur = HP_CYCLE.iter().position(|it| *it == self.hp).unwrap_or(0);
        self.hp = HP_CYCLE[(cur + 1) % HP_CYCLE.len()];
    }

    /// 保存：只写章节自身的名称 / 简介 / 封面 / 高级设置；成员谱面 charts 原样保留，不可修改
    fn save(&mut self) {
        let name = self.name.trim().to_string();
        if name.is_empty() {
            show_message("章节名称不能为空").error();
            return;
        }
        if let Err(err) = crate::censor::check_text(&name) {
            show_message(err.to_string()).error();
            return;
        }
        let desc = self.desc.trim().to_string();
        if !desc.is_empty() {
            if let Err(err) = crate::censor::check_text(&desc) {
                show_message(err.to_string()).error();
                return;
            }
        }
        let cover = self.cover.clone();
        let hp = self.hp;
        let exists = {
            let data = get_data_mut();
            if let Some(ch) = data.user_chapters.get_mut(self.index) {
                ch.name = name;
                ch.desc = desc;
                // 封面只允许指向章节内成员谱面；其它路径一律回退为随机
                ch.cover = cover.filter(|p| ch.charts.iter().any(|it| it == p));
                ch.hp = hp;
                true
            } else {
                false
            }
        };
        if exists {
            let _ = save_data();
            show_message("章节设置已保存").ok();
        } else {
            show_message("章节不存在，可能已被删除").warn();
        }
        self.next_page = Some(NextPage::Pop);
    }
}

impl Page for ChapterEditorPage {
    fn label(&self) -> Cow<'static, str> {
        // 整页自带返回块与标题栏，不显示框架默认的 Phira 大字标题（否则会和页内标题叠成两层）
        "".into()
    }

    fn back_button_rect(&self, _ui: &Ui) -> Option<Rect> {
        Some(self.back_rect)
    }

    fn next_page(&mut self) -> NextPage {
        self.next_page.take().unwrap_or(NextPage::None)
    }

    fn update(&mut self, _s: &mut SharedState) -> Result<()> {
        if let Some((id, text)) = take_input() {
            match id.as_str() {
                "chapter_edit_name" => {
                    let v = text.trim();
                    if !v.is_empty() {
                        self.name = v.to_string();
                    }
                }
                "chapter_edit_desc" => {
                    self.desc = text.trim().to_string();
                }
                _ => {}
            }
        }
        // 滚轮滚动成员谱面列表（只读展示）
        let (_, wheel_y) = prpr::judge::take_wheel();
        if wheel_y != 0. && wheel_y.is_finite() && self.list_max_scroll > 0. {
            self.list_scroll = (self.list_scroll - wheel_y.signum() * 72.).clamp(0., self.list_max_scroll);
        }
        Ok(())
    }

    fn touch(&mut self, touch: &Touch, _s: &mut SharedState) -> Result<bool> {
        if self.next_page.is_some() {
            return Ok(true);
        }
        let lay = SelLayout::new(self.full);
        match touch.phase {
            TouchPhase::Started => {
                // 左上返回块由 MainScene 接管（等同放弃修改并返回）
                if self.back_rect.contains(touch.position) {
                    return Ok(false);
                }
                if self.name_rect.contains(touch.position) {
                    button_hit();
                    self.confirm_delete = false;
                    request_input("chapter_edit_name", InputBox::new().default_text(&self.name).prompt("章节名称"));
                    return Ok(true);
                }
                if self.desc_rect.contains(touch.position) {
                    button_hit();
                    self.confirm_delete = false;
                    request_input("chapter_edit_desc", InputBox::new().default_text(&self.desc).prompt("章节简介（可留空）"));
                    return Ok(true);
                }
                if self.cover_rect.contains(touch.position) {
                    button_hit();
                    self.confirm_delete = false;
                    self.cycle_cover();
                    return Ok(true);
                }
                if self.hp_rect.contains(touch.position) {
                    button_hit();
                    self.confirm_delete = false;
                    self.cycle_hp();
                    return Ok(true);
                }
                if self.save_rect.contains(touch.position) {
                    button_hit();
                    self.save();
                    return Ok(true);
                }
                if self.cancel_rect.contains(touch.position) {
                    button_hit();
                    self.next_page = Some(NextPage::Pop);
                    return Ok(true);
                }
                if self.delete_rect.contains(touch.position) {
                    button_hit();
                    if !self.confirm_delete {
                        self.confirm_delete = true;
                        show_message("再点一次「确认删除」才会删除该章节").warn();
                    } else {
                        let removed = {
                            let data = get_data_mut();
                            if self.index < data.user_chapters.len() {
                                data.user_chapters.remove(self.index);
                                true
                            } else {
                                false
                            }
                        };
                        if removed {
                            let _ = save_data();
                            show_message("章节已删除").ok();
                        }
                        self.next_page = Some(NextPage::Pop);
                    }
                    return Ok(true);
                }
                if self.list_rect.contains(touch.position) {
                    self.list_drag = Some(touch.position);
                    return Ok(true);
                }
                Ok(true)
            }
            TouchPhase::Moved => {
                if let Some(last) = self.list_drag {
                    let dy = touch.position.y - last.y;
                    self.list_drag = Some(touch.position);
                    self.list_scroll = (self.list_scroll - dy / lay.csy.max(1e-4)).clamp(0., self.list_max_scroll);
                }
                Ok(true)
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                self.list_drag = None;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn render(&mut self, ui: &mut Ui, s: &mut SharedState) -> Result<()> {
        let full = ui.screen_rect();
        self.full = full;
        let lay = SelLayout::new(full);
        self.back_rect = lay.rect_lt(0., 6., 215., 161.);

        // 背景：整屏真高斯模糊叠层（主图 480 宽 + 半径 18 的模糊版）+ 柔和暗压 + 穹顶，不是纯色底
        if let Some(blur) = crate::splash_ui::key_art_blur_hd().or_else(crate::splash_ui::key_art_blur) {
            ui.fill_rect(full, (*blur, full, ScaleType::CropCenter, WHITE));
            ui.fill_rect(full, Color::new(0.02, 0.03, 0.06, 0.45));
        } else {
            ui.fill_rect(full, Color::new(0.06, 0.07, 0.09, 1.));
        }
        self.backdrop.draw_dome_full(ui, s.t, 0.55);
        draw_songselect_back(ui, self.back_rect);

        // 主面板：平行四边形黑板（比内容区更宽，全部控件都落在底板里）+ 左右白色斜边装饰
        const PANEL_QUAD: [(f32, f32); 4] = [(0.0518, 0.), (0.9988, 0.), (0.9435, 1.), (0.0024, 1.)];
        let panel = lay.rect_lt(280., 185., 2440., 1420.);
        let panel_pts = PANEL_QUAD.map(|(x, y)| (panel.x + x * panel.w, panel.y + y * panel.h));
        ui.fill_path(&poly_path_screen(&panel_pts), Color::new(0., 0., 0., 0.78));
        let slash_w = 10. * lay.csx;
        let (p0, p1, p2, p3) = (panel_pts[0], panel_pts[1], panel_pts[2], panel_pts[3]);
        let sl = [p0, (p0.0 + slash_w, p0.1), (p3.0 + slash_w, p3.1), p3];
        ui.fill_path(&poly_path_screen(&sl), Color::new(1., 1., 1., 0.92));
        let sr = [(p1.0 - slash_w, p1.1), p1, p2, (p2.0 - slash_w, p2.1)];
        ui.fill_path(&poly_path_screen(&sr), Color::new(1., 1., 1., 0.92));

        const LABEL_COL: Color = Color::new(0.92, 0.94, 1., 1.);
        const DIM: Color = Color::new(1., 1., 1., 0.55);

        // 1) 章节名称
        draw_label(ui, &lay, 430., 300., "章节名称", 38., LABEL_COL);
        self.name_rect = lay.rect_lt(780., 250., 2120., 350.);
        let name_show = if self.name.trim().is_empty() { "（未命名）".to_string() } else { self.name.clone() };
        draw_field(ui, &lay, self.name_rect, &name_show, self.name.trim().is_empty(), 36.);
        draw_label(ui, &lay, 2150., 300., "点击修改", 26., DIM);

        // 2) 章节简介
        draw_label(ui, &lay, 430., 450., "章节简介", 38., LABEL_COL);
        self.desc_rect = lay.rect_lt(780., 400., 2120., 500.);
        let desc_show = if self.desc.trim().is_empty() { "（无简介，点击输入）".to_string() } else { self.desc.clone() };
        draw_field(ui, &lay, self.desc_rect, &desc_show, self.desc.trim().is_empty(), 34.);

        // 3) 封面曲绘（高级设置）
        draw_label(ui, &lay, 430., 600., "封面曲绘", 38., LABEL_COL);
        self.cover_rect = lay.rect_lt(780., 550., 2120., 650.);
        let cover_text = self.cover_text();
        draw_field(ui, &lay, self.cover_rect, &cover_text, false, 34.);
        draw_label(ui, &lay, 2150., 600., "点击切换", 26., DIM);

        // 分隔线 + 「高级设置」小标题
        let line_r = lay.rect_lt(430., 700., 2250., 704.);
        ui.fill_rect(line_r, Color::new(1., 1., 1., 0.25));
        draw_label(ui, &lay, 430., 752., "高级设置", 44., WHITE);

        // 4) HP 血量限制
        draw_label(ui, &lay, 470., 855., "章节血量限制", 36., LABEL_COL);
        self.hp_rect = lay.rect_lt(780., 805., 1780., 905.);
        draw_field(ui, &lay, self.hp_rect, hp_label(self.hp), false, 34.);
        draw_label(ui, &lay, 1810., 855., "点击切换（仅本章节生效）", 26., DIM);

        // 5) 成员谱面（只读锁定）
        draw_label(ui, &lay, 430., 985., "成员谱面（已锁定，不可修改）", 36., LABEL_COL);
        let count_hint = format!("共 {} 首 · 只读，不可增删/排序/编辑", self.charts.len());
        ui.text(count_hint.as_str())
            .pos(lay.lx(2250.), lay.ty(985.))
            .anchor(1., 0.5)
            .no_baseline()
            .size(lay.em(26.))
            .color(DIM)
            .draw();
        let list_box = lay.rect_lt(430., 1020., 2250., 1290.);
        self.list_rect = list_box;
        ui.fill_rect(list_box, Color::new(0., 0., 0., 0.55));
        ui.fill_rect(Rect::new(list_box.x, list_box.y, 9. * lay.csx, list_box.h), WHITE);

        let rows: Vec<String> = {
            let data = get_data();
            self.charts
                .iter()
                .map(|p| match data.charts.iter().find(|c| &c.local_path == p) {
                    Some(c) => {
                        let lv = level_number(&c.info.level, c.info.difficulty);
                        let tag = c.info.level.split_whitespace().next().unwrap_or("");
                        if tag.is_empty() || lv == 0 {
                            format!("{}    {}", c.info.name, c.info.level)
                        } else {
                            format!("{}    {} Lv.{}", c.info.name, tag, lv)
                        }
                    }
                    None => format!("（本地已不存在）{p}"),
                })
                .collect()
        };
        const ROW_H: f32 = 52.;
        let inner_h = (list_box.h / lay.csy) - 16.;
        let content_h = rows.len() as f32 * ROW_H;
        self.list_max_scroll = (content_h - inner_h).max(0.);
        if self.list_scroll > self.list_max_scroll {
            self.list_scroll = self.list_max_scroll;
        }
        let clip = Rect::new(list_box.x + 28. * lay.csx, list_box.y + 6. * lay.csy, list_box.w - 40. * lay.csx, list_box.h - 12. * lay.csy);
        ui.scissor(clip, |ui| {
            let base_y = 1020. + 10. - self.list_scroll;
            for (idx, row) in rows.iter().enumerate() {
                let ry = base_y + idx as f32 * ROW_H + ROW_H * 0.5;
                if ry < 1014. - ROW_H || ry > 1296. + ROW_H {
                    continue;
                }
                let sz = fit_text_size(ui, row, lay.em(30.), 1700. * lay.csx);
                ui.text(row.as_str())
                    .pos(lay.lx(470.), lay.ty(ry))
                    .anchor(0., 0.5)
                    .no_baseline()
                    .size(sz)
                    .color(Color::new(0.92, 0.94, 1., 1.))
                    .draw();
            }
        });
        if self.list_max_scroll > 0. {
            // 右侧滚动条
            let track = lay.rect_lt(2226., 1026., 2230., 1284.);
            ui.fill_rect(track, Color::new(1., 1., 1., 0.18));
            let frac = (inner_h / content_h).clamp(0.1, 1.);
            let thumb_h = track.h * frac;
            let t = (self.list_scroll / self.list_max_scroll).clamp(0., 1.);
            let thumb = Rect::new(track.x, track.y + (track.h - thumb_h) * t, track.w, thumb_h);
            ui.fill_rect(thumb, Color::new(1., 1., 1., 0.75));
        }

        // 底部按钮：放弃 / 删除 / 保存（也在底板内）
        let dark_fg = Color::new(0.08, 0.08, 0.1, 1.);
        self.cancel_rect = lay.rect_lt(430., 1318., 830., 1408.);
        draw_para_btn(ui, &lay, self.cancel_rect, "放弃修改", Color::new(0.45, 0.47, 0.52, 1.), WHITE);

        self.delete_rect = lay.rect_lt(880., 1318., 1300., 1408.);
        if self.confirm_delete {
            draw_para_btn(ui, &lay, self.delete_rect, "确认删除（再点一次）", Color::new(0.82, 0.18, 0.18, 1.), WHITE);
        } else {
            draw_para_btn(ui, &lay, self.delete_rect, "删除章节", Color::new(0.32, 0.33, 0.37, 1.), WHITE);
        }

        self.save_rect = lay.rect_lt(1740., 1318., 2200., 1408.);
        draw_para_btn(ui, &lay, self.save_rect, "保存", WHITE, dark_fg);

        Ok(())
    }
}