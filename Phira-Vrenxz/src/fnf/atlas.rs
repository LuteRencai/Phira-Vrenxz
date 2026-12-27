//! Sparrow 图集（FNF 的 `NOTE_assets.png` + `NOTE_assets.xml`、角色 `spritesheet.png` + `.xml`）
//! 解析与绘制。XML 用正则扫 `<SubTexture ... />` 的属性；绘制走 `Ui::fill_tex_quad`，支持旋转与水平翻转。

use anyhow::{anyhow, Context, Result};
use macroquad::prelude::*;
use prpr::ext::SafeTexture;
use prpr::ui::Ui;
use regex::Regex;
use std::{collections::HashMap, path::Path, sync::Arc};

#[derive(Clone, Copy, Debug, Default)]
pub struct Frame {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Sparrow 的 frameX/frameY（一般是负数，表示逻辑画布里的内缩量）
    pub offset_x: f32,
    pub offset_y: f32,
    pub frame_w: f32,
    pub frame_h: f32,
}

pub struct SparrowAtlas {
    pub tex: SafeTexture,
    pub frames: HashMap<String, Frame>,
    /// 按名字排序的帧名（保持帧序号顺序，如 `BF NOTE LEFT0001` ...）
    pub sorted: Vec<String>,
    lower: HashMap<String, String>,
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let re = Regex::new(&format!(r#"(?i)\b{}\s*=\s*"([^"]*)""#, regex::escape(name))).ok()?;
    re.captures(tag).map(|c| c[1].to_string())
}

fn num(tag: &str, name: &str) -> Option<f32> {
    attr(tag, name).and_then(|v| v.trim().parse::<f32>().ok())
}

impl SparrowAtlas {
    pub fn load(png: &Path, xml: &Path) -> Result<Self> {
        let bytes = std::fs::read(png).with_context(|| format!("读取图集图片失败: {}", png.display()))?;
        let img = image::load_from_memory(&bytes).with_context(|| format!("解码图集图片失败: {}", png.display()))?;
        let xml_text = std::fs::read_to_string(xml).with_context(|| format!("读取图集 xml 失败: {}", xml.display()))?;
        Self::from_parts(img, &xml_text)
    }

    pub fn from_parts(img: image::DynamicImage, xml_text: &str) -> Result<Self> {
        let tex: SafeTexture = img.into();
        let tag_re = Regex::new(r"<SubTexture\b[^>]*>").unwrap();
        let mut frames = HashMap::new();
        let mut lower = HashMap::new();
        for m in tag_re.find_iter(xml_text) {
            let tag = m.as_str();
            let Some(name) = attr(tag, "name") else { continue };
            let x = num(tag, "x").unwrap_or(0.);
            let y = num(tag, "y").unwrap_or(0.);
            let w = num(tag, "width").unwrap_or(0.);
            let h = num(tag, "height").unwrap_or(0.);
            let fw = num(tag, "frameWidth").unwrap_or(0.);
            let fh = num(tag, "frameHeight").unwrap_or(0.);
            let frame = Frame {
                x,
                y,
                w,
                h,
                offset_x: num(tag, "frameX").unwrap_or(0.),
                offset_y: num(tag, "frameY").unwrap_or(0.),
                frame_w: fw,
                frame_h: fh,
            };
            lower.entry(name.to_lowercase()).or_insert_with(|| name.clone());
            frames.insert(name, frame);
        }
        if frames.is_empty() {
            return Err(anyhow!("图集 xml 里没有任何 SubTexture"));
        }
        let mut sorted: Vec<String> = frames.keys().cloned().collect();
        sorted.sort();
        Ok(Self {
            tex,
            frames,
            sorted,
            lower,
        })
    }

    /// 精确查找，找不到再忽略大小写。
    pub fn frame(&self, name: &str) -> Option<&Frame> {
        self.frames
            .get(name)
            .or_else(|| self.lower.get(&name.to_lowercase()).and_then(|n| self.frames.get(n)))
    }

    /// 找出所有以 `prefix` 开头（忽略大小写）的帧名，按编号顺序。
    pub fn frames_with_prefix(&self, prefix: &str) -> Vec<String> {
        let p = prefix.to_lowercase();
        self.sorted.iter().filter(|n| n.to_lowercase().starts_with(&p)).cloned().collect()
    }
}

/// 可以绘制的一张图：图集里的一帧，或者一张整图 PNG。
#[derive(Clone)]
pub enum Sprite {
    Atlas(Arc<SparrowAtlas>, String),
    Png(SafeTexture),
}

impl Sprite {
    pub fn from_atlas(atlas: &Arc<SparrowAtlas>, frame: &str) -> Option<Sprite> {
        if let Some(real) = atlas.lower.get(&frame.to_lowercase()) {
            Some(Sprite::Atlas(Arc::clone(atlas), real.clone()))
        } else {
            None
        }
    }

    pub fn png(tex: SafeTexture) -> Self {
        Sprite::Png(tex)
    }

    /// 逻辑尺寸（像素，未缩放）
    pub fn size(&self) -> (f32, f32) {
        match self {
            Sprite::Atlas(a, name) => {
                let f = a.frame(name).copied().unwrap_or_default();
                if f.frame_w > 0. && f.frame_h > 0. {
                    (f.frame_w, f.frame_h)
                } else {
                    (f.w, f.h)
                }
            }
            Sprite::Png(t) => (t.width(), t.height()),
        }
    }

    /// 以 `center` 为中心、按 `scale` 缩放绘制；`rot` 为弧度（顺时针为正），`flip_x` 水平翻转。
    pub fn draw(&self, ui: &mut Ui, center: Vec2, scale: f32, rot: f32, flip_x: bool, color: Color) {
        match self {
            Sprite::Atlas(a, name) => {
                let Some(f) = a.frame(name).copied() else { return };
                if f.w <= 0. || f.h <= 0. {
                    return;
                }
                let (tw, th) = (a.tex.width().max(1.), a.tex.height().max(1.));
                let (lw, lh) = if f.frame_w > 0. && f.frame_h > 0. {
                    (f.frame_w, f.frame_h)
                } else {
                    (f.w, f.h)
                };
                // 逻辑画布左上角
                let left = center.x - lw * scale * 0.5;
                let top = center.y - lh * scale * 0.5;
                // 裁剪图在逻辑画布里的位置（frameX 一般是负数）
                let dx = left - f.offset_x * scale;
                let dy = top - f.offset_y * scale;
                let dw = f.w * scale;
                let dh = f.h * scale;
                let (u0, v0) = (f.x / tw, f.y / th);
                let (u1, v1) = ((f.x + f.w) / tw, (f.y + f.h) / th);
                // [左上, 右上, 左下, 右下]
                let mut quad = [
                    vec2(dx, dy),
                    vec2(dx + dw, dy),
                    vec2(dx, dy + dh),
                    vec2(dx + dw, dy + dh),
                ];
                let uv = if flip_x {
                    [(u1, v0), (u0, v0), (u1, v1), (u0, v1)]
                } else {
                    [(u0, v0), (u1, v0), (u0, v1), (u1, v1)]
                };
                if rot == 0. {
                    ui.fill_tex_quad(*a.tex, quad, uv, color);
                    return;
                }
                // 每个角绕 center 旋转
                let (s, c) = rot.sin_cos();
                for q in quad.iter_mut() {
                    let px = q.x - center.x;
                    let py = q.y - center.y;
                    *q = vec2(center.x + px * c - py * s, center.y + px * s + py * c);
                }
                ui.fill_tex_quad(*a.tex, quad, uv, color);
            }
            Sprite::Png(t) => {
                let (w, h) = (t.width(), t.height());
                let dw = w * scale;
                let dh = h * scale;
                let (s, c) = rot.sin_cos();
                let base = [
                    vec2(center.x - dw * 0.5, center.y - dh * 0.5),
                    vec2(center.x + dw * 0.5, center.y - dh * 0.5),
                    vec2(center.x - dw * 0.5, center.y + dh * 0.5),
                    vec2(center.x + dw * 0.5, center.y + dh * 0.5),
                ];
                let mut quad = base;
                if rot != 0. {
                    for q in quad.iter_mut() {
                        let px = q.x - center.x;
                        let py = q.y - center.y;
                        *q = vec2(center.x + px * c - py * s, center.y + px * s + py * c);
                    }
                }
                let uv = if flip_x {
                    [(1., 0.), (0., 0.), (1., 1.), (0., 1.)]
                } else {
                    [(0., 0.), (1., 0.), (0., 1.), (1., 1.)]
                };
                ui.fill_tex_quad(**t, quad, uv, color);
            }
        }
    }
}

/// 普通图片（不带动画）：读文件 → 贴图
pub fn load_texture(path: &Path) -> Result<SafeTexture> {
    let bytes = std::fs::read(path).with_context(|| format!("读取图片失败: {}", path.display()))?;
    let img = image::load_from_memory(&bytes).with_context(|| format!("解码图片失败: {}", path.display()))?;
    Ok(img.into())
}