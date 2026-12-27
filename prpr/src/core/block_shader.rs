//! Rendering for official block-area ("noise field") zones.
//!
//! Visual masks use the native SubtractBlockBlender threshold window; this is
//! intentionally separate from the already verified input parity semantics.
//!
//! Masks retain the native effect RT dimensions, with compose pixels refined to
//! that grid instead of replicating each native 1/8-resolution pixel four times.
//! They are then dilated as in
//! `EdgeMask` / `GlowMask`. They are uploaded as an ordinary texture: no camera
//! changes or additional framebuffer/render passes are needed. The scene color
//! is copied from the existing chart pass (resolving its MSAA target first).
//! Material arithmetic and texture settings come from the exported GLSL/.mat.

use super::{BlockArea, BlockPhase, Resource, Vector};
use crate::config::Config;
use macroquad::prelude::*;
use miniquad::{TextureWrap, UniformType};
use once_cell::sync::Lazy;
use std::cell::RefCell;

#[path = "block_mask.rs"]
mod mask;
#[path = "block_simple.rs"]
mod simple;
#[path = "block_touch.rs"]
mod touch;

/// A resolved rectangle (axis-aligned in its own space).
#[derive(Clone, PartialEq)]
pub struct Zone {
    pub center: Vector,
    pub half: Vector,
    pub angle: f32,
    pub invert: bool,
    pub active: bool,
    /// Ready layer is selected in the last 0.5 seconds before enableTime.
    pub ready: bool,
    /// Initial DisabledBlockShow fades the sprite mask in over 0.5 seconds.
    pub opacity: f32,
}

/// Chart-space visibility cull: the zone's rotated AABB must intersect the
/// screen rectangle (chart space `[-1,1] x [-1/aspect,1/aspect]`). Rendering
/// mirrors y via the chart model, but an AABB is invariant under mirroring, so
/// this test is exact for "fully outside" while never dropping a visible zone.
/// Judgement never consults `Zone`, so culling cannot affect touch blocking.
pub(crate) fn zone_on_screen(zone: &Zone, aspect: f32) -> bool {
    zone_on_screen_lim(zone, aspect, 1.0)
}

/// [谱面揭晓] 带视野边界参数的屏幕外剔除。
/// `lim` 为可见世界坐标边界（全屏 NDC 为 1）；Reveal 全景缩放 scale<1 时视野
/// 同倍扩大（lim = 1/scale，如 REVEAL_ZOOM_OUT=2.5 时 lim=2.5），否则全景视野内
/// 但全屏 NDC 之外的 Zone 会在首层剔除被误丢弃，导致噪域边缘宽度缺失/随
/// Zone 动画频繁闪烁。Normal 等模式 lim=1，行为与 zone_on_screen 完全一致。
pub(crate) fn zone_on_screen_lim(zone: &Zone, aspect: f32, lim: f32) -> bool {
    if !aspect.is_finite() || aspect <= 0. {
        return true;
    }
    let (sin, cos) = zone.angle.sin_cos();
    let hx = zone.half.x * cos.abs() + zone.half.y * sin.abs();
    let hy = zone.half.x * sin.abs() + zone.half.y * cos.abs();
    let y_extent = lim / aspect;
    zone.center.x + hx >= -lim
        && zone.center.x - hx <= lim
        && zone.center.y + hy >= -y_extent
        && zone.center.y - hy <= y_extent
}

impl Zone {
    pub fn from_area(area: &BlockArea, time: f64, aspect: f32) -> Option<Self> {
        let phase = area.phase(time);
        if phase == BlockPhase::Hidden {
            return None;
        }
        let tr = area.transform(time, aspect);
        let half = tr.size.map(|v| v.abs() * 0.5);
        if half.x == 0. || half.y == 0. {
            return None;
        }
        let active = phase == BlockPhase::Active;
        let fades_in = !area.is_active(area.appear_time);
        let next_enable = area.next_enable(time);
        Some(Self {
            center: tr.center,
            half,
            angle: tr.rotation.to_radians(),
            invert: area.is_subtract,
            active,
            ready: !active && time < next_enable && time >= next_enable - 0.5,
            opacity: if !active && fades_in {
                ((time - area.appear_time) / 0.5).clamp(0., 1.) as f32
            } else {
                1.
            },
        })
    }
}

fn tex(bytes: &[u8], wrap: TextureWrap) -> Texture2D {
    // Exported PNG rows are top-down; Unity GLES samples these texture assets
    // with (0,0) at their bottom-left. Macroquad uploads image bytes unchanged.
    let source = image::load_from_memory(bytes).unwrap().to_rgba8();
    let source = image::imageops::flip_vertical(&source);
    let texture = Texture2D::from_rgba8(source.width() as u16, source.height() as u16, source.as_raw());
    texture.set_filter(FilterMode::Nearest);
    texture
        .raw_miniquad_texture_handle()
        .set_wrap(unsafe { get_internal_gl() }.quad_context, wrap);
    texture
}

static DISPLACE_TEX: Lazy<Texture2D> = Lazy::new(|| tex(include_bytes!("../../../assets/textures/BlockNoise1.png"), TextureWrap::Mirror));
static SPARK_TEX: Lazy<Texture2D> = Lazy::new(|| tex(include_bytes!("../../../assets/textures/PointNoise.png"), TextureWrap::Repeat));
// This PNG is regenerated from original RGB565 with full 5/6-bit replication.
// The initial exporter only shifted bits, which darkened the hover dissolve.
static NOISE_TEX: Lazy<Texture2D> = Lazy::new(|| tex(include_bytes!("../../../assets/textures/FD_Noise_00000.png"), TextureWrap::Mirror));
static EMPTY_TEX: Lazy<Texture2D> = Lazy::new(|| Texture2D::from_rgba8(1, 1, &[0; 4]));

// TEMP 调试：PVR_BLOCK_DBG=1 时每 30 次调用打印一次噪域绘制状态。
static BLK_DBG: Lazy<bool> = Lazy::new(|| std::env::var_os("PVR_BLOCK_DBG").is_some());
static BLK_DBG_N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
fn blk_dbg(args: std::fmt::Arguments) {
    if *BLK_DBG && BLK_DBG_N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 30 == 0 {
        eprintln!("[blk] {args}");
    }
}

// Typed f32 values are essential: this macroquad fork rejects f64 for Float1.
// Keep these uniforms, rather than folding their values into GLSL, so that the
// native mediump arithmetic and GPU optimization stay identical to the export.
const FLOATS: &[(&str, f32)] = &[
    ("_EdgeOpacity", 0.8),
    ("_FillStrength", 0.667),
    ("_FillOpacity", 0.667),
    ("_GlowIntensity", 0.8),
    ("_SparkMapOpacity", 5.69),
    ("_SparkHueShiftAmount", 0.2),
    ("_SparkDisplaceIntensity", 2.39),
    ("_DisplaceBlendIntensity", 0.411),
    ("_DisplaceSpeed", 1.5),
    ("_DisplaceStrength", 0.15),
    ("_TouchPosShine", 0.),
    ("_TouchPosRadius", 0.5),
    ("_TouchPosSDFSmoothness", 0.47),
    ("_TouchPosSDFFalloff", 0.41),
    ("_BackgroundPixelScale", 6.),
    ("uDisabledFillOpacity", 0.4),
    ("uDisabledSparkOpacity", 3.5),
    ("uDisabledSparkIntensity", 2.29),
    ("uDisabledSpeed", 0.3),
    ("_ShineSpeed", 37.9),
    ("_ShineBrightness", 0.12),
    ("_TouchDisplaceSpeed", 2.9),
    ("_TouchDisplaceStrength", 0.08),
    ("_NoiseEvoSpeed", 0.03),
    ("_NoiseDirChangeSpeed", 60.),
    ("_NoiseDisplaceStrength", 1.),
    ("_NoiseRadius", 0.48),
    ("_NoiseSmoothness", 1.),
    ("_SDFCellSize", 0.11),
    ("_SDFSmoothness", 0.63),
    ("_SDFFalloff", 0.34),
    ("_SDFMoveSpeed", 9.3),
    ("_TouchBackgroundPixelScale", 8.),
];
const COLORS: &[(&str, [f32; 4])] = &[
    ("_EdgeColor", [1., 0.33018857, 0.33018857, 1.]),
    ("_FillColor", [0.7132075, 0.23549296, 0.23549296, 1.]),
    ("_GlowColor", [1., 0.17924517, 0.17924517, 1.]),
    ("_DisplaceDirection", [1., 1., 0., 0.]),
    ("uDisabledFillColor", [0.497, 0.13766898, 0.13766898, 1.]),
    ("_ShineColor", [1., 1., 1., 1.]),
    ("_TouchDisplaceDirection", [1., 1., 0., 0.]),
    ("_NoiseTint", [1., 0., 0., 1.]),
    ("_TouchGlowColor", [1., 0., 0., 1.]),
];

#[derive(Default)]
struct FrameTextures {
    uploaded_masks: Option<u64>,
    uploaded_aux: Option<u64>,
    masks: mask::Masks,
    effect: Option<Texture2D>,
    aux: Option<Texture2D>,
    scene: Option<Texture2D>,
    scene_pass: Option<miniquad::RenderPass>,
    touch: touch::TouchMask,
    clock: Option<f32>,
}

thread_local! {
    static FRAME: RefCell<FrameTextures> = RefCell::new(FrameTextures::default());
}

fn load_block_material(disabled: bool, hover: bool) -> Result<Material, miniquad::ShaderError> {
    let mut uniforms = vec![
        ("uView".to_owned(), UniformType::Float3),
        ("uUnityTime".to_owned(), UniformType::Float4),
        ("_ScreenParams".to_owned(), UniformType::Float4),
        ("_EffectRT_TexelSize".to_owned(), UniformType::Float4),
        ("_SparkTint".to_owned(), UniformType::Float3),
        ("uDisabledSparkTint".to_owned(), UniformType::Float3),
        ("_TouchPosCount".to_owned(), UniformType::Int1),
        ("uLayer".to_owned(), UniformType::Int1),
    ];
    uniforms.extend(FLOATS.iter().map(|(name, _)| (name.to_string(), UniformType::Float1)));
    uniforms.extend(COLORS.iter().map(|(name, _)| (name.to_string(), UniformType::Float4)));
    for i in 0..10 {
        uniforms.push((format!("_TouchPos[{i}]"), UniformType::Float2));
    }
    let params = MaterialParams {
        pipeline_params: PipelineParams {
            color_blend: Some(miniquad::BlendState::new(
                miniquad::Equation::Add,
                miniquad::BlendFactor::One,
                if disabled {
                    miniquad::BlendFactor::One
                } else {
                    miniquad::BlendFactor::OneMinusValue(miniquad::BlendValue::SourceAlpha)
                },
            )),
            ..Default::default()
        },
        uniforms,
        textures: vec![
            "uDisplaceTex".to_owned(),
            "uSparkTex".to_owned(),
            "uMasks".to_owned(),
            "uScene".to_owned(),
            "uAuxMasks".to_owned(),
            "uNoiseTex".to_owned(),
        ],
    };
    // Specialize uniform-only branches. On mobile GPUs the native hover SDF
    // otherwise consumes registers/instructions even with zero fingers.
    let mut fragment = FRAGMENT.replace("uniform int uLayer;", if disabled { "const int uLayer = 0;" } else { "const int uLayer = 3;" });
    if !hover {
        fragment = fragment.replace("uniform \tint _TouchPosCount;", "const int _TouchPosCount = 0;");
        // Match the generated multi-line definition. Replacing the old one-line
        // spelling silently failed and kept the complete hover SDF alive on GPUs.
        let start = fragment.rfind("float hoverSample(vec2 uv) {").expect("hover shader definition");
        let end = start + fragment[start..].find('}').expect("hover shader body") + 1;
        fragment.replace_range(start..end, "float hoverSample(vec2 uv) { return 0.0; }");
    }
    load_material(VERTEX, &fragment, params).map(|material| {
        for (name, value) in FLOATS {
            material.set_uniform(name, *value);
        }
        for (name, value) in COLORS {
            material.set_uniform(name, *value);
        }
        material.set_uniform("_SparkTint", vec3(1., 0.28490567, 0.28490567));
        material.set_uniform("uDisabledSparkTint", vec3(0.31132078, 0.077830195, 0.077830195));
        material.set_uniform("_TouchPosCount", 0_i32);
        material.set_uniform("uLayer", if disabled { 0_i32 } else { 3_i32 });
        for i in 0..10 {
            material.set_uniform(&format!("_TouchPos[{i}]"), vec2(0., 0.));
        }
        material
    })
}

static MATERIAL: Lazy<Option<[Material; 3]>> = Lazy::new(|| {
    (|| {
        Ok([
            load_block_material(true, false)?,
            load_block_material(false, false)?,
            load_block_material(false, true)?,
        ])
    })()
    .map_err(|e: miniquad::ShaderError| {
        tracing::warn!("block-area shader failed: {e}");
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::fs::write(exe.with_file_name("block_shader_error.txt"), format!("{e}"));
        }
    })
    .ok()
});

pub(crate) fn prepare_block_effects() {
    // Link shaders and decode their textures during chart loading, before a
    // late first block would stall a live judgement frame.
    Lazy::force(&MATERIAL);
    Lazy::force(&DISPLACE_TEX);
    Lazy::force(&SPARK_TEX);
    Lazy::force(&NOISE_TEX);
    // Some GLES drivers defer shader compilation until the first draw. Use the
    // current loading pass, with empty masks which discard every fragment.
    // No framebuffer/camera switch or visible loading-screen output is needed.
    if let Some(materials) = MATERIAL.as_ref() {
        let empty = *EMPTY_TEX;
        for material in materials {
            material.set_texture("uDisplaceTex", *DISPLACE_TEX);
            material.set_texture("uSparkTex", *SPARK_TEX);
            material.set_texture("uNoiseTex", *NOISE_TEX);
            for sampler in ["uMasks", "uAuxMasks", "uScene"] {
                material.set_texture(sampler, empty);
            }
            material.set_uniform("uView", vec3(1., 1., 1.));
            material.set_uniform("uUnityTime", vec4(0., 0., 0., 0.));
            material.set_uniform("_ScreenParams", vec4(1., 1., 2., 2.));
            material.set_uniform("_EffectRT_TexelSize", vec4(1., 1., 1., 1.));
            material.set_uniform("_TouchPosCount", 0_i32);
            gl_use_material(*material);
            draw_rectangle(0., 0., 0.001, 0.001, WHITE);
        }
        gl_use_default_material();
        unsafe { get_internal_gl() }.flush();
    }
}

pub(crate) fn prepare_block_geometry(areas: &[BlockArea], width: usize, height: usize, aspect: f32) {
    FRAME.with(|frame| frame.borrow_mut().masks.prepare_geometry(width, height, aspect, areas));
}

pub(crate) fn clear_prepared_block_geometry() {
    FRAME.with(|frame| frame.borrow_mut().masks.clear_prepared_geometry());
}

/// Draw the visible zones for the current frame.
pub fn draw_zones(res: &mut Resource, aspect: f32, zones: &[Zone]) {
    draw_layer_at(res, aspect, zones, get_time() as f32, false, &[]);
}

pub fn draw_disabled_zones(res: &mut Resource, aspect: f32, zones: &[Zone]) {
    // Unity's _Time is constant for all passes in a frame. Chart invokes this
    // before notes even when the disabled layer happens to be empty.
    let time = get_time() as f32;
    FRAME.with(|frame| frame.borrow_mut().clock = Some(time));
    draw_layer_at(res, aspect, zones, time, true, &[]);
}

/// Touch centers are chart coordinates; IDs preserve native slot lifetimes.
pub fn draw_zones_with_touches(res: &mut Resource, aspect: f32, zones: &[Zone], touches: &[(u64, Vector)], flip_x: bool) {
    if !res.config.noise_enabled {
        return;
    }
    if res.config.noise_flat_mode() {
        let (r, g, b) = res.config.noise_color_rgb();
        simple::draw(aspect, zones, false, Color::new(r, g, b, 1.), res.config.noise_opacity);
        return;
    }
    let projection = unsafe { get_internal_gl() }.quad_gl.get_projection_matrix();
    // [谱面揭晓] zone 几何已由调用方按 model_stack 累积缩放（scale_zones_for_render），
    // 而 touch 标记是谱面 NDC 坐标，须乘同一缩放系数，否则 Reveal 下触摸标记
    // 宽度仍是窗口全宽（投影矩阵此时为全窗口 res.camera，不含 Reveal 缩小）。
    let model_scale = res
        .model_stack
        .iter()
        .fold(1.0f32, |acc, m| acc * m.m11)
        .abs();
    let mut touches: Vec<_> = touches
        .iter()
        .map(|&(id, p)| {
            let p = projection
                * vec4(
                    (if flip_x { -p.x } else { p.x }) * model_scale,
                    -p.y * model_scale,
                    0.,
                    1.,
                );
            (id, vec2(p.x / p.w, p.y / p.w) * 0.5 + vec2(0.5, 0.5))
        })
        .collect();
    // Judgement collects touches from a HashMap. Keep SDF accumulation order
    // stable when another finger is added or removed.
    touches.sort_by_key(|(id, _)| *id);
    let time = FRAME.with(|frame| frame.borrow().clock).unwrap_or_else(|| get_time() as f32);
    draw_layer_at(res, aspect, zones, time, false, &touches);
}

pub(crate) fn reset_block_effects() {
    FRAME.with(|frame| {
        let mut frame = frame.borrow_mut();
        frame.touch.reset();
        frame.clock = None;
    });
}

// Shared with the native GPU probe, which supplies a fixed Unity _Time.y.
#[allow(dead_code)] // Also compiled directly by the hidden GPU regression example.
pub(crate) fn draw_zones_at(res: &mut Resource, aspect: f32, zones: &[Zone], time: f32) {
    draw_layer_at(res, aspect, zones, time, true, &[]);
    draw_layer_at(res, aspect, zones, time, false, &[]);
}

pub(crate) fn draw_layer_at(res: &mut Resource, aspect: f32, zones: &[Zone], time: f32, disabled: bool, touches: &[(u64, Vec2)]) {
    if !res.config.noise_enabled {
        return;
    }
    if res.config.noise_flat_mode() {
        let (r, g, b) = res.config.noise_color_rgb();
        simple::draw(aspect, zones, disabled, Color::new(r, g, b, 1.), res.config.noise_opacity);
        return;
    }
    let needed = if disabled {
        zones.iter().any(|z| !z.active && z.opacity > 0.)
    } else {
        zones.iter().any(|z| z.active || z.ready) || !touches.is_empty() || FRAME.with(|frame| frame.borrow().touch.visible())
    };
    if !needed {
        blk_dbg(format_args!(
            "skip needed=false disabled={disabled} zones={} active={} ready={} touches={}",
            zones.len(),
            zones.iter().filter(|z| z.active).count(),
            zones.iter().filter(|z| z.ready).count(),
            touches.len()
        ));
        return;
    }
    let Some(m) = MATERIAL.as_ref() else {
        let (r, g, b) = res.config.noise_color_rgb();
        simple::draw(aspect, zones, disabled, Color::new(r, g, b, 1.), res.config.noise_opacity);
        return;
    };
    // ActiveBlock is postprocessing after sprites, notes and HUD; Disabled is
    // the Background layer before judge lines. Restore the existing pass state.
    let mut gl = unsafe { get_internal_gl() };
    let pass = gl.quad_gl.get_active_render_pass();
    let (width, height) = if let Some(pass) = pass {
        let texture = pass.texture(gl.quad_context);
        (texture.width as f32, texture.height as f32)
    } else {
        gl.quad_context.screen_size()
    };
    let viewport = gl.quad_gl.get_viewport().unwrap_or((0, 0, width as i32, height as i32));
    FRAME.with(|frame| {
        let mut frame = frame.borrow_mut();
        let (width, height) = (viewport.2.max(1) as usize, viewport.3.max(1) as usize);
        // [噪域性能] 噪域模式下遮罩每帧全量重建，用半分辨率网格兜住掉帧。
        frame.masks.coarse = res.config.noise_zone();
        frame.masks.render_displaced(width, height, aspect, zones, time);
        blk_dbg(format_args!(
            "disabled={disabled} viewport={viewport:?} scene={width}x{height} masks={}x{} zones={} active={} ready={} touchvis={}",
            frame.masks.width,
            frame.masks.height,
            zones.len(),
            zones.iter().filter(|z| z.active).count(),
            zones.iter().filter(|z| z.ready).count(),
            frame.touch.visible()
        ));
        if !disabled {
            frame.touch.update_fingers(touches, time);
        }
        // [移动端噪域白屏] iOS/Android 的 GLES 驱动对 hover 专用材质（运行时
        // _TouchPosCount>0 + 动态下标 uniform 数组循环 + mediump 数学）会把整屏
        // 冲成白色（iPad 录屏实证：谱面 50.0–50.65s 噪域激活期间手指按住屏幕时
        // 全屏发白；桌面强制同状态则不白）。hover 只是噪域上的手指光斑装饰，
        // 移动端直接走与桌面一致的常规材质（材质 1，_TouchPosCount 常量 0），
        // 噪域本体/遮罩/合成完全不受影响。
        let hover = !disabled && frame.touch.visible() && !cfg!(any(target_os = "ios", target_os = "android"));
        if !hover {
            // render_displaced 重建时已经统计过「有无内容」，不必每帧再整张扫两遍。
            if !frame.masks.has_content {
                return;
            }
        }
        gl.flush();
        let m = m[if disabled {
            0
        } else if hover {
            2
        } else {
            1
        }];
        if hover {
            let bw = frame.masks.width / 2;
            let bh = frame.masks.height / 2;
            for pixel in frame.masks.aux_rgba.chunks_exact_mut(4) {
                pixel[3] = 0;
            }
            let screen_aspect = width as f32 / height as f32;
            let (min, max) = frame.touch.bounds(screen_aspect).unwrap_or((Vec2::ZERO, Vec2::ZERO));
            let (x0, y0) = ((min.x * bw as f32).floor().max(0.) as usize, (min.y * bh as f32).floor().max(0.) as usize);
            let (x1, y1) = ((max.x * bw as f32).ceil().min(bw as f32) as usize, (max.y * bh as f32).ceil().min(bh as f32) as usize);
            for y in y0..y1 {
                for x in x0..x1 {
                    let value = frame
                        .touch
                        .sample(vec2((x as f32 + 0.5) / bw as f32, (y as f32 + 0.5) / bh as f32), width as f32 / height as f32);
                    for dy in 0..2 {
                        for dx in 0..2 {
                            let i = ((y * 2 + dy) * frame.masks.width + x * 2 + dx) * 4 + 3;
                            frame.masks.aux_rgba[i] = value;
                        }
                    }
                }
            }
        }
        let effect_dim = (frame.masks.width as u32, frame.masks.height as u32);
        let resized = frame
            .effect
            .is_none_or(|texture| (texture.width() as u32, texture.height() as u32) != effect_dim);
        if resized {
            // Ordinary sampled textures, never attached to a new framebuffer.
            // Allocate before deleting: GL may reuse a deleted name while the
            // miniquad sampler cache still remembers its old binding.
            let texture = Texture2D::from_rgba8(effect_dim.0 as u16, effect_dim.1 as u16, &frame.masks.rgba);
            texture.set_filter(FilterMode::Linear);
            if let Some(old) = frame.effect.replace(texture) {
                old.delete();
            }
        } else if frame.uploaded_masks != Some(frame.masks.revision) {
            frame
                .effect
                .unwrap()
                .raw_miniquad_texture_handle()
                .update(unsafe { get_internal_gl() }.quad_context, &frame.masks.rgba);
        }
        let aux = frame.aux;
        let resized_aux = aux.is_none_or(|t| (t.width() as u32, t.height() as u32) != effect_dim);
        if resized_aux {
            let texture = Texture2D::from_rgba8(effect_dim.0 as u16, effect_dim.1 as u16, &frame.masks.aux_rgba);
            texture.set_filter(FilterMode::Linear);
            if let Some(old) = frame.aux.replace(texture) {
                old.delete();
            }
        } else if hover || frame.uploaded_aux != Some(frame.masks.aux_revision) {
            frame
                .aux
                .unwrap()
                .raw_miniquad_texture_handle()
                .update(unsafe { get_internal_gl() }.quad_context, &frame.masks.aux_rgba);
        }
        frame.uploaded_masks = Some(frame.masks.revision);
        frame.uploaded_aux = Some(frame.masks.aux_revision);
        // Native SceneColor is 1/6 resolution. GLES3 can make the exact linear
        // downsample in the GPU's blitter, saving ~35/36 snapshot storage and
        // writes. GLES2 retains the old full-resolution sampling path.
        let can_blit = unsafe { get_internal_gl() }.quad_context.features().instancing
            && (pass.is_some() || {
                // A multisampled system backbuffer cannot be resized in a blit.
                // Game windows use one sample; keep probe/foreign-camera support.
                let mut samples = 0;
                unsafe {
                    miniquad::gl::glGetIntegerv(0x80A9, &mut samples);
                }
                samples <= 1
            });
        let dim = if can_blit {
            ((width / 6).max(1) as u32, (height / 6).max(1) as u32)
        } else {
            (width as u32, height as u32)
        };
        if !disabled && frame.scene.is_none_or(|texture| (texture.width() as u32, texture.height() as u32) != dim) {
            let texture = miniquad::Texture::new(
                unsafe { get_internal_gl() }.quad_context,
                miniquad::TextureAccess::Static,
                None,
                miniquad::TextureParams {
                    width: dim.0,
                    height: dim.1,
                    // Native SceneColor uses a linear /6 camera blit, followed
                    // by point-sampled texel centers in snapshotSample.
                    filter: miniquad::FilterMode::Linear,
                    ..Default::default()
                },
            );
            let next_pass = can_blit.then(|| miniquad::RenderPass::new(unsafe { get_internal_gl() }.quad_context, texture, None));
            let old = frame.scene.replace(Texture2D::from_miniquad_texture(texture));
            if let Some(pass) = std::mem::replace(&mut frame.scene_pass, next_pass) {
                // RenderPass::delete also owns/deletes its color texture.
                pass.delete(unsafe { get_internal_gl() }.quad_context);
            } else if let Some(old) = old {
                old.delete();
            }
        }
        let scene = frame.scene.unwrap_or(*EMPTY_TEX);
        if !disabled {
            copy_scene(res, pass, viewport, scene, frame.scene_pass);
        }
        m.set_texture("uDisplaceTex", *DISPLACE_TEX);
        m.set_texture("uSparkTex", *SPARK_TEX);
        m.set_texture("uMasks", frame.effect.unwrap());
        m.set_texture("uScene", scene);
        m.set_texture("uAuxMasks", frame.aux.unwrap());
        m.set_texture("uNoiseTex", *NOISE_TEX);
        m.set_uniform("uUnityTime", vec4(time / 20., time, time * 2., time * 3.));
        m.set_uniform("uView", vec3(width as f32, height as f32, aspect));
        m.set_uniform("_ScreenParams", vec4(width as f32, height as f32, 1. + 1. / width as f32, 1. + 1. / height as f32));
        m.set_uniform("_EffectRT_TexelSize", vec4(1. / effect_dim.0 as f32, 1. / effect_dim.1 as f32, effect_dim.0 as f32, effect_dim.1 as f32));
        m.set_uniform("_TouchPosCount", touches.len().min(10) as i32);
        for (i, (_, uv)) in touches.iter().take(10).enumerate() {
            m.set_uniform(&format!("_TouchPos[{i}]"), *uv * vec2(width as f32 / height as f32, 1.));
        }
        m.set_uniform("_TouchPosShine", (0.63 + 0.37 * ((time * 43.).sin() * 0.5 + 0.5)) * 2.);
        apply_noise_style(&m, &res.config, disabled);
        gl_use_material(m);
        // Keep one quad: subdividing it changes vertex interpolation at point
        // sample boundaries, moving a few spark/noise texels between frames.
        // Specialize the expensive hover path instead of changing native UVs.
        match zone_rects(zones, aspect, hover) {
            None => draw_rectangle(-1., -1. / aspect, 2., 2. / aspect, WHITE),
            Some(rects) => {
                // 与 draw_rectangle 同一 position 空间；UV 对 block shader 无意义。
                // 所有矩形合进同一次 geometry → 依旧只有一个 draw call。
                let mut verts = Vec::with_capacity(rects.len() * 4);
                let mut indices = Vec::with_capacity(rects.len() * 6);
                for (i, &(x0, y0, x1, y1)) in rects.iter().enumerate() {
                    let b = (i * 4) as u16;
                    verts.push(Vertex::new(x0, y0, 0., 0., 0., WHITE));
                    verts.push(Vertex::new(x1, y0, 0., 1., 0., WHITE));
                    verts.push(Vertex::new(x0, y1, 0., 0., 1., WHITE));
                    verts.push(Vertex::new(x1, y1, 0., 1., 1., WHITE));
                    indices.extend_from_slice(&[b, b + 1, b + 2, b + 1, b + 2, b + 3]);
                }
                gl.quad_gl.texture(None);
                gl.quad_gl.draw_mode(DrawMode::Triangles);
                gl.quad_gl.geometry(&verts, &indices);
            }
        }
        gl_use_default_material();
    });
}

/// [噪域性能] 把合成 pass 从整屏收敛到 zone 实际覆盖的矩形集合。
///
/// 顶点着色器里**所有** UV（fieldUV / sceneUV / displaceUV / sparkUV / noiseUV …）
/// 要么直接由 `position` 线性推导，要么由 `gl_Position` 推导；片元里没有导数
/// （dFdx/fwidth），也不读 gl_FragCoord。因此在同一坐标系里只画子矩形，
/// 逐像素结果与整屏 quad 一致，但噪域 shader 每像素要采 6 张图 + 一堆噪声运算，
/// 片元数量直接决定 GPU 耗时（噪域 mode 里 zone 往往只占屏幕一小部分）。
///
/// 矩形之间**不允许重叠**（重叠区域会被混合两次而变亮），所以相交的矩形先合并；
/// 合并后总覆盖超过整屏 80% 时返回 `None`，仍然画整屏。
fn zone_rects(zones: &[Zone], aspect: f32, full: bool) -> Option<Vec<(f32, f32, f32, f32)>> {
    if full || zones.is_empty() || !aspect.is_finite() || aspect <= 0. {
        return None;
    }
    // zone 极多时（超密谱）矩形合并会变贵，而且这时覆盖本来就接近整屏，直接画整屏
    if zones.len() > 96 {
        return None;
    }
    // 外扩：EdgeMask/GlowMask 的 6 轮 3x3 膨胀（约 6 个掩码像素）+ CPU 掩码位移
    // （掩码尺寸的 7.2%）+ shader 内部再位移一次的余量，按 NDC 取 0.16。
    const PAD: f32 = 0.16;
    let (fx0, fy0, fx1, fy1) = (-1.0f32, -1.0 / aspect, 1.0, 1.0 / aspect);
    let mut rects: Vec<(f32, f32, f32, f32)> = Vec::with_capacity(zones.len());
    for z in zones {
        if z.opacity <= 0. {
            continue;
        }
        let (sin, cos) = z.angle.sin_cos();
        let hx = z.half.x * cos.abs() + z.half.y * sin.abs();
        let hy = z.half.x * sin.abs() + z.half.y * cos.abs();
        let r = (
            (z.center.x - hx - PAD).clamp(fx0, fx1),
            (z.center.y - hy - PAD).clamp(fy0, fy1),
            (z.center.x + hx + PAD).clamp(fx0, fx1),
            (z.center.y + hy + PAD).clamp(fy0, fy1),
        );
        if r.2 > r.0 && r.3 > r.1 {
            rects.push(r);
        }
    }
    if rects.is_empty() {
        return None;
    }
    // 合并相交矩形（zone 数量很小，O(n²) 足够），保证像素只被覆盖一次
    let mut merged = true;
    while merged {
        merged = false;
        'outer: for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                let a = rects[i];
                let b = rects[j];
                if a.0 <= b.2 && b.0 <= a.2 && a.1 <= b.3 && b.1 <= a.3 {
                    rects[i] = (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3));
                    rects.swap_remove(j);
                    merged = true;
                    break 'outer;
                }
            }
        }
    }
    let area: f32 = rects.iter().map(|r| (r.2 - r.0) * (r.3 - r.1)).sum();
    let full_area = (fx1 - fx0) * (fy1 - fy0);
    if area > full_area * 0.8 {
        return None;
    }
    Some(rects)
}

fn apply_noise_style(m: &Material, config: &Config, disabled: bool) {    let (cr, cg, cb) = config.noise_color_rgb();
    // 100% 严格等于官方观感（边 0.8 / 雾 0.667 / 光 0.8 / 雾强度 0.667）。
    // 100% 以上只抬“亮度”不抬 alpha：alpha 一旦超过 1，预乘混合
    // One+OneMinusSrcAlpha 会把背景整个扣掉，噪域反而压成黑块。
    //   · 雾的颜色系数 0.7 一路抬到 1.0（约 143% 到顶），纯红也能真正变亮
    //   · 再往上把颜色往白混，300% 时混 40%
    let opacity = config.noise_opacity.clamp(0., 3.);
    let lift = opacity.min(1.43) / 1.0; // 1.0 -> 官方 0.7 系数，1.43 -> 1.0
    let fill_k = 0.7 * lift.min(1.43);
    let white = ((opacity - 1.43) / 1.57).clamp(0., 1.) * 0.4;
    let wr = cr + (1. - cr) * white;
    let wg = cg + (1. - cg) * white;
    let wb = cb + (1. - cb) * white;
    let edge = [wr, wg, wb, 0.8];
    let fill = [(cr * fill_k).min(1.), (cg * fill_k).min(1.), (cb * fill_k).min(1.), 0.667];
    let glow = [wr, wg, wb, 0.8];
    let tint = [wr, wg, wb, 0.8];
    // 未激活的 Disabled 层是纯叠加混合（One+One），抬透明度只会更亮，安全。
    m.set_uniform("uDisabledFillOpacity", (0.4 * opacity.min(2.5)).min(1.));
    m.set_uniform(
        "uDisabledFillColor",
        [0.497 + (1. - 0.497) * white, 0.13766898, 0.13766898, 1.],
    );
    let _ = disabled;
    match (config.noise_flat_mode(), config.noise_glitch, config.noise_demo) {
        (true, _, _) => {
            // pure color-block demo: shader branch is bypassed in draw_layer_at.
        }
        (_, true, _) => {
            // Glitch demo: keep the strong displacer (see below).
            m.set_uniform("_EdgeColor", edge);
            m.set_uniform("_FillColor", fill);
            m.set_uniform("_GlowColor", glow);
            m.set_uniform("_NoiseTint", tint);
            m.set_uniform("_EdgeOpacity", 0.8_f32);
            m.set_uniform("_FillStrength", 0.667_f32);
            m.set_uniform("_FillOpacity", 0.667_f32);
            m.set_uniform("_GlowIntensity", 0.8_f32);
            m.set_uniform("_DisplaceStrength", 0.5_f32);
            m.set_uniform("_NoiseDisplaceStrength", 3.2_f32);
            m.set_uniform("_NoiseEvoSpeed", 1.2_f32);
            m.set_uniform("_NoiseSmoothness", 1.0_f32);
            m.set_uniform("_NoiseRadius", 1.0_f32);
        }
        (_, _, 1) => {
            m.set_uniform("_EdgeColor", edge);
            m.set_uniform("_FillColor", fill);
            m.set_uniform("_GlowColor", glow);
            m.set_uniform("_NoiseTint", tint);
            m.set_uniform("_EdgeOpacity", 0.8_f32);
            m.set_uniform("_FillStrength", 0.667_f32);
            m.set_uniform("_FillOpacity", 0.667_f32);
            m.set_uniform("_GlowIntensity", 0.8_f32);
            m.set_uniform("_DisplaceStrength", 0.15_f32);
            m.set_uniform("_NoiseDisplaceStrength", 1.0_f32);
            m.set_uniform("_NoiseEvoSpeed", 0.03_f32);
            m.set_uniform("_NoiseSmoothness", 1.0_f32);
            // 与材质默认值一致：这一支过去因为 f64 尺寸不符从未真正生效，
            // 屏幕上一直看到的是 FLOATS 里的 0.48，这里保持原观感不变。
            m.set_uniform("_NoiseRadius", 0.48_f32);
        }
        _ => {}
    }
}

fn copy_scene(
    res: &Resource,
    pass: Option<miniquad::RenderPass>,
    viewport: (i32, i32, i32, i32),
    texture: Texture2D,
    snapshot_pass: Option<miniquad::RenderPass>,
) {
    use miniquad::gl::*;
    // These GLES3 constants are absent from this miniquad fork's desktop table.
    const READ_FRAMEBUFFER_BINDING: u32 = 0x8CAA;
    const ACTIVE_TEXTURE: u32 = 0x84E0;
    const TEXTURE_BINDING_2D: u32 = 0x8069;
    unsafe {
        if let Some(destination) = snapshot_pass {
            let mut read = 0;
            let mut draw = 0;
            glGetIntegerv(READ_FRAMEBUFFER_BINDING, &mut read);
            glGetIntegerv(GL_DRAW_FRAMEBUFFER_BINDING, &mut draw);
            let mut scissor = 0;
            glGetIntegerv(GL_SCISSOR_TEST, &mut scissor);
            glDisable(GL_SCISSOR_TEST);
            let source = if let Some(target) = res.chart_target.as_ref().filter(|target| Some(target.input().render_pass) == pass) {
                // Multisample resolve must keep the same size and use NEAREST;
                // then downsample the resolved output with LINEAR.
                target.blit();
                target.output().render_pass.gl_internal_id(get_internal_gl().quad_context)
            } else {
                pass.map(|p| p.gl_internal_id(get_internal_gl().quad_context)).unwrap_or(read as u32)
            };
            glBindFramebuffer(GL_READ_FRAMEBUFFER, source);
            glBindFramebuffer(GL_DRAW_FRAMEBUFFER, destination.gl_internal_id(get_internal_gl().quad_context));
            glBlitFramebuffer(
                viewport.0,
                viewport.1,
                viewport.0 + viewport.2,
                viewport.1 + viewport.3,
                0,
                0,
                texture.width() as i32,
                texture.height() as i32,
                GL_COLOR_BUFFER_BIT,
                GL_LINEAR,
            );
            glBindFramebuffer(GL_READ_FRAMEBUFFER, read as u32);
            glBindFramebuffer(GL_DRAW_FRAMEBUFFER, draw as u32);
            if scissor != 0 {
                glEnable(GL_SCISSOR_TEST);
            }
            return;
        }
        let restore = if let Some(target) = res.chart_target.as_ref().filter(|target| Some(target.input().render_pass) == pass) {
            let mut read = 0;
            let mut draw = 0;
            glGetIntegerv(READ_FRAMEBUFFER_BINDING, &mut read);
            glGetIntegerv(GL_DRAW_FRAMEBUFFER_BINDING, &mut draw);
            target.blit();
            glBindFramebuffer(GL_READ_FRAMEBUFFER, target.output().render_pass.gl_internal_id(get_internal_gl().quad_context));
            Some((read, draw))
        } else {
            // Miniquad end_render_pass restores its default framebuffer after
            // flush. Select the logical pass explicitly for this copy, using
            // GLES2-compatible FRAMEBUFFER APIs, then restore the GL binding.
            let mut binding = 0;
            glGetIntegerv(GL_FRAMEBUFFER_BINDING, &mut binding);
            if let Some(pass) = pass {
                glBindFramebuffer(GL_FRAMEBUFFER, pass.gl_internal_id(get_internal_gl().quad_context));
            }
            Some((binding, -1))
        };
        let mut active = 0;
        let mut bound = 0;
        glGetIntegerv(ACTIVE_TEXTURE, &mut active);
        glActiveTexture(GL_TEXTURE0);
        glGetIntegerv(TEXTURE_BINDING_2D, &mut bound);
        glBindTexture(GL_TEXTURE_2D, texture.raw_miniquad_texture_handle().gl_internal_id());
        // Storage is allocated on viewport changes above; do not reallocate
        // a full-resolution texture on every frame. This miniquad fork's GL
        // table lacks glCopyTexSubImage2D; glCopyTexImage2D redefines the
        // image from the read framebuffer with the same content.
        glCopyTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, viewport.0, viewport.1, viewport.2, viewport.3, 0);
        glBindTexture(GL_TEXTURE_2D, bound as u32);
        glActiveTexture(active as u32);
        if let Some((read, draw)) = restore {
            if draw < 0 {
                glBindFramebuffer(GL_FRAMEBUFFER, read as u32);
            } else {
                glBindFramebuffer(GL_READ_FRAMEBUFFER, read as u32);
                glBindFramebuffer(GL_DRAW_FRAMEBUFFER, draw as u32);
            }
        }
    }
}

const VERTEX: &str = include_str!("block_shader_full.vert");
const FRAGMENT: &str = include_str!("block_shader_full.frag");
