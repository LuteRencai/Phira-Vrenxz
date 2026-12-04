//! 把 BEST 30 画成一张可分享的 PNG。
//!
//! 纯 CPU 渲染（fontdue 描字形 + 自己合成 RGBA + image 存盘），版式照 phi-plugin 的
//! B30 图来：顶部玩家信息 + 统计表，中间 3 列卡片（曲绘模糊底、等级块、评级字母、
//! 分数/准度/单曲 rks），30 条之后单独一段 OVER FLOW，最后是数据分析。

use crate::phiscore::{self, B30};
use anyhow::{anyhow, Result};
use fontdue::{Font, FontSettings};
use image::RgbaImage;
use std::path::PathBuf;

pub const W: usize = 1400;

#[derive(Clone, Copy)]
struct C(f32, f32, f32, f32);

const GOLD: C = C(1.00, 0.84, 0.35, 1.);
const FG: C = C(0.96, 0.96, 0.97, 1.);
const BG0: C = C(0.055, 0.058, 0.072, 1.);

fn gray(a: f32) -> C {
    C(1., 1., 1., a)
}

fn level_color(level: usize) -> C {
    match level {
        0 => C(0.31, 0.78, 0.35, 1.),
        1 => C(0.10, 0.55, 1.00, 1.),
        2 => C(1.00, 0.13, 0.16, 1.),
        _ => C(0.11, 0.11, 0.13, 1.),
    }
}

/// 分数档位：phi / V / S / A / B / C / F
fn rank_name(score: i32) -> &'static str {
    if score >= 1_000_000 {
        "phi"
    } else if score >= 960_000 {
        "V"
    } else if score >= 920_000 {
        "S"
    } else if score >= 880_000 {
        "A"
    } else if score >= 820_000 {
        "B"
    } else if score >= 700_000 {
        "C"
    } else {
        "F"
    }
}

struct Canvas {
    w: usize,
    h: usize,
    buf: Vec<u8>,
}

#[derive(Clone, Copy)]
enum Align {
    Left,
    Right,
    Center,
}

impl Canvas {
    fn new(w: usize, h: usize) -> Self {
        let mut buf = vec![0u8; w * h * 4];
        for y in 0..h {
            let t = y as f32 / h as f32;
            let c = C(
                BG0.0 + 0.030 * t,
                BG0.1 + 0.026 * t,
                BG0.2 + 0.040 * t,
                1.,
            );
            for x in 0..w {
                let i = (y * w + x) * 4;
                buf[i] = (c.0 * 255.) as u8;
                buf[i + 1] = (c.1 * 255.) as u8;
                buf[i + 2] = (c.2 * 255.) as u8;
                buf[i + 3] = 255;
            }
        }
        Self { w, h, buf }
    }

    #[inline]
    fn blend(&mut self, x: i64, y: i64, c: C, cover: f32) {
        if x < 0 || y < 0 || x >= self.w as i64 || y >= self.h as i64 {
            return;
        }
        let a = (c.3 * cover).clamp(0., 1.);
        if a <= 0. {
            return;
        }
        let i = (y as usize * self.w + x as usize) * 4;
        let ia = 1. - a;
        self.buf[i] = (self.buf[i] as f32 * ia + c.0 * 255. * a) as u8;
        self.buf[i + 1] = (self.buf[i + 1] as f32 * ia + c.1 * 255. * a) as u8;
        self.buf[i + 2] = (self.buf[i + 2] as f32 * ia + c.2 * 255. * a) as u8;
        self.buf[i + 3] = 255;
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: C) {
        let (x0, x1) = (x.round() as i64, (x + w).round() as i64);
        let (y0, y1) = (y.round() as i64, (y + h).round() as i64);
        for yy in y0..y1 {
            for xx in x0..x1 {
                self.blend(xx, yy, c, 1.);
            }
        }
    }

    fn hline(&mut self, x: f32, y: f32, w: f32, c: C) {
        self.rect(x, y, w, 1.5, c);
    }

    fn text_width(font: &Font, s: &str, size: f32) -> f32 {
        s.chars()
            .filter(|ch| font.has_glyph(*ch))
            .map(|ch| font.metrics(ch, size).advance_width)
            .sum()
    }

    fn text(&mut self, font: &Font, s: &str, x: f32, baseline: f32, size: f32, c: C, align: Align) {
        let w = Self::text_width(font, s, size);
        let mut pen = match align {
            Align::Left => x,
            Align::Right => x - w,
            Align::Center => x - w / 2.,
        };
        for ch in s.chars() {
            if !font.has_glyph(ch) {
                continue;
            }
            let (m, bitmap) = font.rasterize(ch, size);
            let gx = pen + m.xmin as f32;
            let top = baseline - (m.ymin + m.height as i32) as f32;
            for row in 0..m.height {
                for col in 0..m.width {
                    let cover = bitmap[row * m.width + col] as f32 / 255.;
                    if cover > 0. {
                        self.blend(
                            (gx + col as f32).round() as i64,
                            (top + row as f32).round() as i64,
                            c,
                            cover,
                        );
                    }
                }
            }
            pen += m.advance_width;
        }
    }

    /// 直接贴一张带透明通道的图（等比，留边居中）
    fn blit(&mut self, img: &RgbaImage, x: f32, y: f32, w: f32, h: f32, alpha: f32) {
        let sw = img.width() as f32;
        let sh = img.height() as f32;
        if sw <= 0. || sh <= 0. {
            return;
        }
        let scale = (w / sw).min(h / sh);
        let dw = sw * scale;
        let dh = sh * scale;
        let ox = x + (w - dw) / 2.;
        let oy = y + (h - dh) / 2.;
        let x0 = ox.round() as i64;
        let y0 = oy.round() as i64;
        let x1 = (ox + dw).round() as i64;
        let y1 = (oy + dh).round() as i64;
        for py in y0..y1 {
            let sy = ((py as f32 - oy) / scale).clamp(0., sh - 1.);
            let sy0 = sy.floor() as u32;
            let sy1 = (sy0 + 1).min(sh as u32 - 1);
            let fy = sy - sy0 as f32;
            for px in x0..x1 {
                let sx = ((px as f32 - ox) / scale).clamp(0., sw - 1.);
                let sx0 = sx.floor() as u32;
                let sx1 = (sx0 + 1).min(sw as u32 - 1);
                let fx = sx - sx0 as f32;
                let p00 = img.get_pixel(sx0, sy0);
                let p10 = img.get_pixel(sx1, sy0);
                let p01 = img.get_pixel(sx0, sy1);
                let p11 = img.get_pixel(sx1, sy1);
                let mut acc = [0f32; 4];
                for k in 0..4 {
                    let a = p00[k] as f32 * (1. - fx) + p10[k] as f32 * fx;
                    let b = p01[k] as f32 * (1. - fx) + p11[k] as f32 * fx;
                    acc[k] = a * (1. - fy) + b * fy;
                }
                let a = acc[3] / 255. * alpha;
                if a <= 0. {
                    continue;
                }
                self.blend(px, py, C(acc[0] / 255., acc[1] / 255., acc[2] / 255., a), 1.);
            }
        }
    }

    /// 整张图的背景：随机曲绘 → 低分辨率 → 多次盒式模糊（近似高斯）→ 压暗铺满
    fn background(&mut self, img: &RgbaImage) {
        const LW: usize = 96;
        let lh = ((LW as f64 * self.h as f64 / self.w as f64).round() as usize).max(1);
        let iw = img.width().max(1);
        let ih = img.height().max(1);
        let (sw, sh) = (iw as f32, ih as f32);
        let scale = (LW as f32 / sw).max(lh as f32 / sh);
        let ox = (sw * scale - LW as f32) / 2.;
        let oy = (sh * scale - lh as f32) / 2.;
        let mut low = vec![0f32; LW * lh * 3];
        for y in 0..lh {
            for x in 0..LW {
                let sx = ((((x as f32 + 0.5) + ox) / scale) as u32).min(iw - 1);
                let sy = ((((y as f32 + 0.5) + oy) / scale) as u32).min(ih - 1);
                let p = img.get_pixel(sx, sy);
                let i = (y * LW + x) * 3;
                for k in 0..3 {
                    low[i + k] = p[k] as f32 / 255.;
                }
            }
        }
        let mut tmp = vec![0f32; low.len()];
        for _ in 0..3 {
            blur_h(&low, &mut tmp, LW, lh, 9);
            blur_v(&tmp, &mut low, LW, lh, 9);
        }
        for y in 0..self.h {
            let fy = (y as f32 + 0.5) / self.h as f32 * (lh as f32 - 1.);
            let y0 = fy.floor() as usize;
            let y1 = (y0 + 1).min(lh - 1);
            let ty = fy - y0 as f32;
            let vy = y as f32 / self.h as f32;
            for x in 0..self.w {
                let fx = (x as f32 + 0.5) / self.w as f32 * (LW as f32 - 1.);
                let x0 = fx.floor() as usize;
                let x1 = (x0 + 1).min(LW - 1);
                let tx = fx - x0 as f32;
                let vx = (x as f32 / self.w as f32 - 0.5).abs() * 2.;
                let mut c = [0f32; 3];
                for k in 0..3 {
                    let a = low[(y0 * LW + x0) * 3 + k] * (1. - tx) + low[(y0 * LW + x1) * 3 + k] * tx;
                    let b = low[(y1 * LW + x0) * 3 + k] * (1. - tx) + low[(y1 * LW + x1) * 3 + k] * tx;
                    c[k] = a * (1. - ty) + b * ty;
                }
                // 压暗 + 渐晕，保证文字压得住
                let mid = 1. - (vy - 0.42).abs() * 0.9;
                let shade = 0.62 * (1. - 0.35 * vx * vx) * mid.clamp(0.45, 1.);
                let i = (y * self.w + x) * 4;
                let base = [BG0.0, BG0.1, BG0.2];
                for k in 0..3 {
                    let v = base[k] * (1. - shade) + c[k] * shade;
                    self.buf[i + k] = (v.clamp(0., 1.) * 255.) as u8;
                }
                self.buf[i + 3] = 255;
            }
        }
    }

    /// 曲绘铺满卡片（cover 裁切）+ 从上到下的压暗
    fn image_cover(&mut self, img: &RgbaImage, x: f32, y: f32, w: f32, h: f32, dark: f32) {
        let sw = img.width() as f32;
        let sh = img.height() as f32;
        if sw <= 0. || sh <= 0. {
            return;
        }
        let scale = (w / sw).max(h / sh);
        let off_x = (sw * scale - w) / 2.;
        let off_y = (sh * scale - h) / 2.;
        let x0 = x.round() as i64;
        let y0 = y.round() as i64;
        let x1 = (x + w).round() as i64;
        let y1 = (y + h).round() as i64;
        for py in y0..y1 {
            let v = (py - y0) as f32 + off_y;
            let sy = (v / scale).clamp(0., sh - 1.);
            let sy0 = sy.floor() as u32;
            let sy1 = (sy0 + 1).min(sh as u32 - 1);
            let fy = sy - sy0 as f32;
            let shade = 1. - dark;
            for px in x0..x1 {
                let u = (px - x0) as f32 + off_x;
                let sx = (u / scale).clamp(0., sw - 1.);
                let sx0 = sx.floor() as u32;
                let sx1 = (sx0 + 1).min(sw as u32 - 1);
                let fx = sx - sx0 as f32;
                let p00 = img.get_pixel(sx0, sy0);
                let p10 = img.get_pixel(sx1, sy0);
                let p01 = img.get_pixel(sx0, sy1);
                let p11 = img.get_pixel(sx1, sy1);
                let mut rgb = [0f32; 3];
                for k in 0..3 {
                    let a = p00[k] as f32 * (1. - fx) + p10[k] as f32 * fx;
                    let b = p01[k] as f32 * (1. - fx) + p11[k] as f32 * fx;
                    rgb[k] = (a * (1. - fy) + b * fy) * shade;
                }
                let i = (py as usize * self.w + px as usize) * 4;
                self.buf[i] = (self.buf[i] as f32 * 0.22 + rgb[0] * 0.78) as u8;
                self.buf[i + 1] = (self.buf[i + 1] as f32 * 0.22 + rgb[1] * 0.78) as u8;
                self.buf[i + 2] = (self.buf[i + 2] as f32 * 0.22 + rgb[2] * 0.78) as u8;
                self.buf[i + 3] = 255;
            }
        }
        // 底部压暗，保证曲名 / 分数可读
        let steps = 30;
        for i in 0..steps {
            let t = i as f32 / steps as f32;
            let yy = y + h * (0.40 + 0.60 * t);
            self.rect(x, yy, w, h * 0.60 / steps as f32 + 1., C(0., 0., 0., 0.03 + 0.26 * t));
        }
    }
}

/// 水平方向的滑动窗口均值（盒式模糊的一遍）
fn blur_h(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    let win = (r * 2 + 1) as f32;
    for y in 0..h {
        let row = y * w * 3;
        for k in 0..3 {
            let mut acc = 0f32;
            for i in 0..=r {
                acc += src[row + i.min(w - 1) * 3 + k];
            }
            for x in 0..w {
                dst[row + x * 3 + k] = acc / win;
                acc += src[row + (x + r + 1).min(w - 1) * 3 + k];
                acc -= src[row + x.saturating_sub(r) * 3 + k];
            }
        }
    }
}

/// 垂直方向同理
fn blur_v(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    let win = (r * 2 + 1) as f32;
    for x in 0..w {
        for k in 0..3 {
            let mut acc = 0f32;
            for i in 0..=r {
                acc += src[(i.min(h - 1) * w + x) * 3 + k];
            }
            for y in 0..h {
                dst[(y * w + x) * 3 + k] = acc / win;
                acc += src[((y + r + 1).min(h - 1) * w + x) * 3 + k];
                acc -= src[(y.saturating_sub(r) * w + x) * 3 + k];
            }
        }
    }
}

/// 用时间戳凑一个够随机的下标
fn rand_index(len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let seed = (d.as_secs() as usize) ^ ((d.subsec_nanos() as usize) << 7) ^ (len << 3);
    let mut x = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    x ^= x >> 33;
    x % len
}

fn fit(font: &Font, s: &str, size: f32, max_w: f32) -> String {    if Canvas::text_width(font, s, size) <= max_w {
        return s.to_string();
    }
    let mut out = String::new();
    for ch in s.chars() {
        let mut probe = out.clone();
        probe.push(ch);
        probe.push('…');
        if Canvas::text_width(font, &probe, size) > max_w {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

/// 读游戏自带资源：先按当前目录的 assets/，再按 exe 同级 assets/
fn read_asset(rel: &str) -> Option<Vec<u8>> {
    let mut cands = vec![format!("assets/{rel}"), format!("../assets/{rel}")];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            cands.push(dir.join("assets").join(rel).to_string_lossy().to_string());
            if let Some(parent) = dir.parent() {
                cands.push(parent.join("assets").join(rel).to_string_lossy().to_string());
            }
        }
    }
    cands.into_iter().find_map(|p| std::fs::read(p).ok())
}

fn load_rank_image(name: &str) -> Option<RgbaImage> {
    read_asset(&format!("rank/{name}.png"))
        .and_then(|b| image::load_from_memory(&b).ok())
        .map(|i| i.into_rgba8())
}

fn load_font_file(rel: &str) -> Option<Font> {
    let mut cands: Vec<String> = vec![format!("assets/fonts/{rel}"), format!("../assets/fonts/{rel}")];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            cands.push(dir.join("assets/fonts").join(rel).to_string_lossy().to_string());
            if let Some(parent) = dir.parent() {
                cands.push(parent.join("assets/fonts").join(rel).to_string_lossy().to_string());
            }
        }
    }
    cands.into_iter().find_map(|p| {
        std::fs::read(p)
            .ok()
            .and_then(|b| Font::from_bytes(b, FontSettings::default()).ok())
    })
}

fn load_font() -> Result<Font> {
    if let Some(f) = load_font_file("bold.ttf") {
        return Ok(f);
    }
    // 老版本把字体复制到 data/ 下，兜底
    for p in ["data/bold.ttf", "bold.ttf"] {
        if let Ok(bytes) = std::fs::read(p) {
            if let Ok(f) = Font::from_bytes(bytes, FontSettings::default()) {
                return Ok(f);
            }
        }
    }
    Err(anyhow!("加载字体失败（assets/fonts/bold.ttf 缺失）"))
}

fn date_text() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let local = secs + 8 * 3600;
    let days = local.div_euclid(86400);
    let rem = local.rem_euclid(86400);
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mth = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mth <= 2 { y + 1 } else { y };
    format!("{y:04}/{mth:02}/{d:02} {h:02}:{m:02}:{s:02}")
}

pub fn export(b30: &B30) -> Result<PathBuf> {
    let font = load_font()?;
    // 分数/定数用游戏里的 Phigros 字体，跟结算界面一致
    let num = load_font_file("phigros.ttf").unwrap_or_else(|| load_font().unwrap());
    let mut ranks: std::collections::HashMap<&'static str, RgbaImage> = Default::default();
    for name in ["phi", "V", "S", "A", "B", "C", "F", "FC"] {
        if let Some(img) = load_rank_image(name) {
            ranks.insert(name, img);
        }
    }

    let pad = 30f32;
    let gap = 16f32;
    let card_w = (W as f32 - pad * 2. - gap * 2.) / 3.;
    let card_h = 214f32;
    let header_h = 208f32;
    let grid_top = header_h + 18.;
    // Phira 的 Best 池只有 20 条，格子行数跟着实际条数走，别留一大片空黑
    let shown = b30.plays.len().min(33);
    let main_rows = shown.min(30).div_ceil(3).max(1);
    let has_overflow = shown > 30;
    let overflow_top = grid_top + main_rows as f32 * (card_h + gap) + 26.;
    let analysis_top = if has_overflow {
        overflow_top + 30. + card_h + 40.
    } else {
        grid_top + main_rows as f32 * (card_h + gap) + 40.
    };
    let total_h = (analysis_top + 500.) as usize;
    let mut cv = Canvas::new(W, total_h);

    // 背景：随机一张曲绘，模糊压暗当底
    let covers: Vec<&RgbaImage> = b30.plays.iter().filter_map(|p| p.ill.as_deref()).collect();
    if !covers.is_empty() {
        let pick = covers[rand_index(covers.len())];
        cv.background(pick);
    }

    cv.rect(0., 0., W as f32, 4., GOLD);

    // 页眉
    cv.text(&font, &b30.nickname, pad, 74., 46., FG, Align::Left);
    cv.text(&font, "PLAYER", pad, 100., 18., gray(0.38), Align::Left);
    cv.text(&num, &format!("{:.4}", b30.rks), pad, 176., 80., GOLD, Align::Left);
    cv.text(&font, "RANKING SCORE", pad + 3., 198., 18., gray(0.45), Align::Left);
    cv.text(&font, &date_text(), W as f32 - pad, 42., 22., gray(0.55), Align::Right);
    cv.text(
        &font,
        &format!("共 {} 条成绩 · {} 首入榜", b30.total, b30.plays.len()),
        W as f32 - pad,
        76.,
        20.,
        gray(0.40),
        Align::Right,
    );

    // 统计表
    let tx = W as f32 - pad - 280.;
    let ty = 104.;
    let cell_w = 66.;
    for i in 0..4 {
        let x = tx + i as f32 * cell_w;
        let lc = level_color(i);
        cv.rect(x, ty, 36., 22., lc);
        cv.text(
            &font,
            phiscore::level_name(i),
            x + 18.,
            ty + 17.,
            15.,
            C(1., 1., 1., 1.),
            Align::Center,
        );
        cv.text(
            &font,
            &format!("{}", b30.level_counts[i]),
            x + 44.,
            ty + 17.,
            17.,
            gray(0.8),
            Align::Left,
        );
    }
    let stats = [("通关", b30.clear), ("FC", b30.fc), ("PHI", b30.phi)];
    for (i, (name, v)) in stats.iter().enumerate() {
        let x = tx + i as f32 * cell_w;
        cv.text(&font, name, x, ty + 52., 15., gray(0.42), Align::Left);
        cv.text(&font, &format!("{v}"), x + 36., ty + 52., 17., gray(0.85), Align::Left);
    }
    cv.hline(pad, header_h - 8., W as f32 - pad * 2., gray(0.10));

    // 卡片
    for (n, play) in b30.plays.iter().enumerate().take(33) {
        let (col, row, base_y) = if n < 30 {
            (n % 3, n / 3, grid_top)
        } else {
            (n - 30, 0, overflow_top + 30.)
        };
        let x = pad + col as f32 * (card_w + gap);
        let y = base_y + row as f32 * (card_h + gap);
        draw_card(&mut cv, &font, &num, &ranks, n + 1, play, x, y, card_w, card_h);
    }

    if b30.plays.len() > 30 {
        let y = overflow_top - 10.;
        let mid = W as f32 / 2.;
        cv.text(&font, "OVER FLOW", mid, y + 8., 24., gray(0.6), Align::Center);
        let tw = Canvas::text_width(&font, "OVER FLOW", 24.) / 2. + 18.;
        cv.hline(pad, y, mid - tw - pad, gray(0.18));
        cv.hline(mid + tw, y, W as f32 - pad - (mid + tw), gray(0.18));
    }

    // 数据分析
    let hy = analysis_top;
    cv.text(&font, "B30 数据分析", pad, hy + 30., 34., FG, Align::Left);
    cv.hline(pad, hy + 46., W as f32 - pad * 2., gray(0.12));

    let panel_w = (W as f32 - pad * 2. - gap) / 2.;
    let panel_y = hy + 66.;
    let panel_h = 340.;
    cv.rect(pad, panel_y, panel_w, panel_h, C(1., 1., 1., 0.035));
    cv.text(&font, "CHART PROFILE", pad + 22., panel_y + 34., 16., gray(0.38), Align::Left);
    cv.text(&font, "谱面实力分析", pad + 22., panel_y + 70., 28., FG, Align::Left);
    cv.text(
        &font,
        "维度标签要联网查曲目档案，本版先给个空的框",
        pad + 22.,
        panel_y + 140.,
        20.,
        gray(0.42),
        Align::Left,
    );

    let px = pad + panel_w + gap;
    cv.rect(px, panel_y, panel_w, panel_h, C(1., 1., 1., 0.035));
    cv.text(&font, "RKS DISTRIBUTION", px + 22., panel_y + 34., 16., gray(0.38), Align::Left);
    cv.text(&font, "等效 RKS 直方图", px + 22., panel_y + 70., 28., FG, Align::Left);
    cv.text(
        &font,
        &format!("平均 RKS {:.4}", b30.rks),
        px + panel_w - 22.,
        panel_y + 70.,
        22.,
        gray(0.55),
        Align::Right,
    );
    let bars = 30.min(b30.plays.len());
    if bars > 0 {
        let bottom = panel_y + panel_h - 40.;
        let top = panel_y + 110.;
        let left = px + 30.;
        let right = px + panel_w - 22.;
        let bw = (right - left) / bars as f32;
        let maxr = b30
            .plays
            .iter()
            .take(bars)
            .map(|p| p.rating)
            .fold(0f32, f32::max)
            .max(1.);
        for i in 0..bars {
            let r = b30.plays[i].rating;
            let hh = (bottom - top) * (r / maxr);
            let x = left + i as f32 * bw;
            let c = if i < 3 { GOLD } else { C(0.30, 0.72, 1.00, 1.) };
            cv.rect(x + bw * 0.18, bottom - hh, bw * 0.64, hh, c);
        }
        cv.hline(left, bottom + 1., right - left, gray(0.20));
    }

    // 页脚
    let fy = analysis_top + 440.;
    cv.rect(0., fy - 46., W as f32, total_h as f32 - (fy - 46.), C(0., 0., 0., 0.34));
    cv.hline(pad, fy, W as f32 - pad * 2., gray(0.10));
    cv.text(&font, "Phira-Vrenxz 1.3.31PRO", pad, fy + 34., 22., gray(0.62), Align::Left);
    cv.text(
        &font,
        if b30.phira {
            "数据来自 Phira OpenAPI · 曲绘来自 Phira"
        } else {
            "数据来自 Phigros 云存档 · 曲绘来自 phi-plugin-ill"
        },
        W as f32 - pad,
        fy + 34.,
        20.,
        gray(0.50),
        Align::Right,
    );

    let img = RgbaImage::from_raw(W as u32, total_h as u32, cv.buf)
        .ok_or_else(|| anyhow!("画布尺寸不对"))?;
    let dir = PathBuf::from(crate::dir::root()?);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let prefix = if b30.phira { "phira_b30" } else { "phi_b30" };
    let path = dir.join(format!("{prefix}_{stamp}.png"));
    img.save(&path)?;
    Ok(path)
}

fn draw_card(
    cv: &mut Canvas,
    font: &Font,
    num: &Font,
    ranks: &std::collections::HashMap<&'static str, RgbaImage>,
    idx: usize,
    play: &phiscore::Play,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
) {
    let lc = level_color(play.level);
    cv.rect(x, y, w, h, C(0.03, 0.03, 0.036, 1.));
    match &play.ill {
        Some(img) => cv.image_cover(img, x, y, w, h, 0.52),
        None => {
            cv.rect(x, y, w, h, C(lc.0 * 0.18, lc.1 * 0.18, lc.2 * 0.18, 1.));
        }
    }
    // 等级色左边的竖条 + 极淡的描边
    cv.rect(x, y, 5., h, lc);
    cv.rect(x, y, w, 1.5, gray(0.10));

    cv.text(font, &format!("#{idx}"), x + 16., y + 26., 18., gray(0.55), Align::Left);

    let chip_w = 78.;
    cv.rect(x + 16., y + 36., chip_w, 24., lc);
    cv.text(
        font,
        &format!("{} {:.1}", phiscore::level_name(play.level), play.diff),
        x + 16. + chip_w / 2.,
        y + 54.,
        17.,
        C(1., 1., 1., 1.),
        Align::Center,
    );

    cv.text(
        num,
        &format!("{:.2}", play.rating),
        x + w - 16.,
        y + 58.,
        30.,
        if play.rating >= 14. { GOLD } else { gray(0.88) },
        Align::Right,
    );

    // 评级：直接用游戏自带的 assets/rank 贴图
    let rank = rank_name(play.score);
    if let Some(img) = ranks.get(rank) {
        let rh = 74.;
        cv.blit(img, x + 16., y + h - 34. - rh, rh * 121. / 128., rh, 0.95);
    } else {
        cv.text(font, rank, x + 20., y + h - 46., 62., GOLD, Align::Left);
    }

    let name_right = x + w - 152.;
    let name = fit(font, &play.song, 22., name_right - (x + 16.));
    cv.text(font, &name, x + 16., y + h - 16., 22., FG, Align::Left);

    let score_c = if play.score >= 1_000_000 {
        GOLD
    } else if play.fc {
        C(0.45, 0.80, 1.0, 1.)
    } else {
        FG
    };
    cv.text(
        font,
        &format!("{}", play.score),
        x + w - 16.,
        y + h - 42.,
        34.,
        score_c,
        Align::Right,
    );
    cv.text(
        font,
        &format!("{:.2}%", play.acc * 100.),
        x + w - 16.,
        y + h - 16.,
        20.,
        gray(0.70),
        Align::Right,
    );

    // FC 徽章（φ 满分手上有 φ 评级贴图，不再重复画）
    let bx = x + 16. + Canvas::text_width(font, &name, 22.) + 8.;
    if play.fc && play.score < 1_000_000 && bx + 40. < x + w - 110. {
        cv.rect(bx, y + h - 34., 32., 18., C(0.20, 0.52, 0.95, 1.));
        cv.text(font, "FC", bx + 16., y + h - 20., 13., C(1., 1., 1., 1.), Align::Center);
    }
}
